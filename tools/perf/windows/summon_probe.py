"""Summon/hide latency and memory probe for an isolated ClipboardX instance on Windows.

Usage:
    python tools/perf/windows/summon_probe.py --exe <clipboardx.exe> --out <dir>
        [--mode capsule|autohide] [--cycles 20] [--idle 300] [--corpus-count 50]
    python tools/perf/windows/summon_probe.py --self-test-counterexamples

Design invariants:
- Zero touch on the user's real ClipboardX data directory (no default --user-db path).
- Zero OS clipboard or HKCU registry writes: the isolated database is seeded offline after
  `--smoke-test` initializes schema v4, with a deterministic color swatch anchor on row 0.
- Zero silent retries and zero clock resets: any lost toggle, timeout, blank/skeleton frame,
  or missing/forbidden first-frame marker records FAIL in `attempts.tsv` and exits non-zero.
- Hide measures actual input hand-back by injecting a probe key into the foreground target
  window and recording its arrival timestamp (`input_ready_ms`).
"""

from __future__ import annotations

import argparse
import ctypes as C
import ctypes.wintypes as W
import json
import os
import shutil
import struct
import subprocess
import sys
import threading
import time
import winreg

import psutil
import win32pdh

SCRIPT_DIR = os.path.dirname(os.path.abspath(__file__))
PERF_ROOT = os.path.dirname(SCRIPT_DIR)
if PERF_ROOT not in sys.path:
    sys.path.insert(0, PERF_ROOT)

from probe_common import (  # noqa: E402
    AttemptLog,
    AttemptRecord,
    DEFAULT_FORBIDDEN_HEX,
    DEFAULT_MARKER_HEX,
    FrameCheckResult,
    evaluate_frame_bgra,
    evaluate_summon_attempt,
    format_opt_ms,
    frame_mean_diff_bgra,
    parse_hex_rgb,
    run_counterexample_self_test,
    seed_isolated_history_db,
)

u32 = C.WinDLL("user32", use_last_error=True)
g32 = C.WinDLL("gdi32")
dwm = C.WinDLL("dwmapi")
u32.GetDC.argtypes = [W.HWND]
u32.GetDC.restype = W.HDC
u32.ReleaseDC.argtypes = [W.HWND, W.HDC]
u32.GetForegroundWindow.restype = W.HWND
u32.GetWindowThreadProcessId.argtypes = [W.HWND, C.POINTER(W.DWORD)]
g32.CreateCompatibleDC.argtypes = [W.HDC]
g32.CreateCompatibleDC.restype = W.HDC
g32.CreateCompatibleBitmap.argtypes = [W.HDC, C.c_int, C.c_int]
g32.CreateCompatibleBitmap.restype = W.HBITMAP
g32.SelectObject.argtypes = [W.HDC, W.HGDIOBJ]
g32.SelectObject.restype = W.HGDIOBJ
g32.DeleteObject.argtypes = [W.HGDIOBJ]
g32.DeleteDC.argtypes = [W.HDC]
g32.BitBlt.argtypes = [W.HDC, C.c_int, C.c_int, C.c_int, C.c_int, W.HDC, C.c_int, C.c_int, W.DWORD]
g32.GetDIBits.argtypes = [W.HDC, W.HBITMAP, W.UINT, W.UINT, C.c_void_p, C.c_void_p, W.UINT]
try:
    imm32 = C.WinDLL("imm32", use_last_error=True)
    imm32.ImmAssociateContext.argtypes = [W.HWND, W.HANDLE]
    imm32.ImmAssociateContext.restype = W.HANDLE
except (AttributeError, OSError):
    imm32 = None
try:
    shcore = C.WinDLL("shcore", use_last_error=True)
except OSError:
    shcore = None


def enable_per_monitor_dpi_awareness() -> str:
    """Enables Per-Monitor V2 DPI awareness before any Win32/Tk window or GDI call so
    `GetWindowRect`, `GetSystemMetrics`, and `BitBlt` operate in matching physical pixels.
    """
    try:
        fn = u32.SetProcessDpiAwarenessContext
        fn.argtypes = [C.c_void_p]
        fn.restype = W.BOOL
        # DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 == (HANDLE)-4
        if fn(C.c_void_p(-4 & ((1 << (C.sizeof(C.c_void_p) * 8)) - 1))):
            return "per_monitor_v2"
    except (AttributeError, OSError):
        pass
    if shcore is not None:
        try:
            # PROCESS_PER_MONITOR_DPI_AWARE == 2
            hr = shcore.SetProcessDpiAwareness(2)
            if hr in (0, -2147024891):  # S_OK or E_ACCESSDENIED (already set)
                return "per_monitor_v1"
        except (AttributeError, OSError):
            pass
    try:
        if u32.SetProcessDPIAware():
            return "system_dpi_aware"
    except (AttributeError, OSError):
        pass
    return "unaware"


DPI_AWARENESS_MODE = enable_per_monitor_dpi_awareness()


class MONITORINFOEXW(C.Structure):
    _fields_ = [
        ("cbSize", W.DWORD),
        ("rcMonitor", W.RECT),
        ("rcWork", W.RECT),
        ("dwFlags", W.DWORD),
        ("szDevice", W.WCHAR * 32),
    ]


def describe_monitors() -> list[dict]:
    """Enumerates active monitors with their physical bounds and effective DPI scale."""
    monitors: list[dict] = []
    MonitorEnumProc = C.WINFUNCTYPE(W.BOOL, W.HMONITOR, W.HDC, C.POINTER(W.RECT), W.LPARAM)

    def cb(hmon, _hdc, _lprc, _lparam):
        info = MONITORINFOEXW()
        info.cbSize = C.sizeof(MONITORINFOEXW)
        if u32.GetMonitorInfoW(hmon, C.byref(info)):
            dpi_x, dpi_y = W.UINT(96), W.UINT(96)
            if shcore is not None:
                try:
                    # MDT_EFFECTIVE_DPI == 0
                    shcore.GetDpiForMonitor(hmon, 0, C.byref(dpi_x), C.byref(dpi_y))
                except (AttributeError, OSError):
                    pass
            r = info.rcMonitor
            monitors.append(
                {
                    "device": info.szDevice,
                    "primary": bool(info.dwFlags & 1),
                    "rect": [r.left, r.top, r.right, r.bottom],
                    "width": r.right - r.left,
                    "height": r.bottom - r.top,
                    "dpi_x": dpi_x.value,
                    "dpi_y": dpi_y.value,
                    "scale": round(dpi_x.value / 96.0, 4),
                }
            )
        return True

    u32.EnumDisplayMonitors(None, None, MonitorEnumProc(cb), 0)
    return monitors


def dpi_scale_for_rect(rect: tuple[int, int, int, int]) -> float:
    """Returns the effective DPI scale factor for the monitor containing `rect`."""
    cx = (rect[0] + rect[2]) // 2
    cy = (rect[1] + rect[3]) // 2
    for m in describe_monitors():
        l, t, r, b = m["rect"]
        if l <= cx < r and t <= cy < b:
            return float(m["scale"])
    if shcore is not None:
        try:
            dpi = u32.GetDpiForSystem()
            if dpi > 0:
                return float(dpi) / 96.0
        except (AttributeError, OSError):
            pass
    return 1.0


def save_bgra_bmp(path: str, bgra: bytes, width: int, height: int) -> None:
    """Writes a top-down 32-bit BGRA buffer to an uncompressed BMP file for pixel inspection."""
    expected_len = width * height * 4
    if width <= 0 or height <= 0 or len(bgra) != expected_len:
        return
    file_header = struct.pack("<2sIHHI", b"BM", 54 + expected_len, 0, 0, 54)
    dib_header = struct.pack(
        "<IiiHHIIiiII",
        40,
        width,
        -height,  # negative height encodes top-down pixel order matching GetDIBits
        1,
        32,
        0,
        expected_len,
        2835,
        2835,
        0,
        0,
    )
    os.makedirs(os.path.dirname(os.path.abspath(path)), exist_ok=True)
    with open(path, "wb") as fh:
        fh.write(file_header)
        fh.write(dib_header)
        fh.write(bgra)

TEST_HOTKEYS = {
    "toggle_hotkey": "Ctrl+Alt+Shift+F9",
    "compact_hotkey": "Ctrl+Alt+Shift+F10",
    "pause_hotkey": "Ctrl+Alt+Shift+F11",
    "queue_paste_hotkey": "Ctrl+Alt+Shift+F12",
}
VK = {
    "ctrl": 0x11,
    "alt": 0x12,
    "shift": 0x10,
    "win": 0x5B,
    "f9": 0x78,
    "f10": 0x79,
    "f11": 0x7A,
    "f12": 0x7B,
}
REG_VALUES = [
    (winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run", "ClipboardX"),
    (
        winreg.HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
        "ClipboardX",
    ),
    (
        winreg.HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
        "DisabledHotkeys",
    ),
]


def now_us() -> int:
    return time.perf_counter_ns() // 1000


class KEYBDINPUT(C.Structure):
    _fields_ = [
        ("wVk", W.WORD),
        ("wScan", W.WORD),
        ("dwFlags", W.DWORD),
        ("time", W.DWORD),
        ("dwExtraInfo", C.c_size_t),
    ]


class MOUSEINPUT(C.Structure):
    _fields_ = [
        ("dx", W.LONG),
        ("dy", W.LONG),
        ("mouseData", W.DWORD),
        ("dwFlags", W.DWORD),
        ("time", W.DWORD),
        ("dwExtraInfo", C.c_size_t),
    ]


class INPUT(C.Structure):
    class _U(C.Union):
        _fields_ = [("ki", KEYBDINPUT), ("mi", MOUSEINPUT), ("pad", C.c_byte * 32)]

    _anonymous_ = ("u",)
    _fields_ = [("type", W.DWORD), ("u", _U)]


def send_zero_mouse_move() -> None:
    inp = INPUT(type=0, mi=MOUSEINPUT(dx=0, dy=0, dwFlags=0x0001))
    u32.SendInput(1, C.byref(inp), C.sizeof(INPUT))


def vk_of(token: str) -> int:
    t = token.strip().lower()
    return VK[t] if t in VK else ord(t.upper())


def send_chord(chord: str) -> None:
    codes = [vk_of(k) for k in chord.split("+")]
    seq = [(c, 0) for c in codes] + [(c, 2) for c in reversed(codes)]
    arr = (INPUT * len(seq))(*[INPUT(type=1, ki=KEYBDINPUT(wVk=c, dwFlags=f)) for c, f in seq])
    u32.SendInput(len(seq), arr, C.sizeof(INPUT))


def send_key(char: str) -> bool:
    vk = ord(char.upper())
    arr = (INPUT * 2)(
        INPUT(type=1, ki=KEYBDINPUT(wVk=vk, dwFlags=0)),
        INPUT(type=1, ki=KEYBDINPUT(wVk=vk, dwFlags=2)),
    )
    return u32.SendInput(2, arr, C.sizeof(INPUT)) == 2


def foreground_pid() -> int:
    pid = W.DWORD()
    u32.GetWindowThreadProcessId(u32.GetForegroundWindow(), C.byref(pid))
    return pid.value


def read_reg() -> dict:
    out = {}
    for hive, key, name in REG_VALUES:
        try:
            with winreg.OpenKey(hive, key) as k:
                v, t = winreg.QueryValueEx(k, name)
                out[f"{key}\\{name}"] = (v.hex() if isinstance(v, bytes) else v, t)
        except FileNotFoundError:
            out[f"{key}\\{name}"] = None
    return out


EnumProc = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)


def visible_rects(pid: int, min_w: int = 200, min_h: int = 100) -> list[tuple[int, int, int, int]]:
    found = []

    def cb(hwnd, _):
        p = W.DWORD()
        u32.GetWindowThreadProcessId(hwnd, C.byref(p))
        if p.value == pid and u32.IsWindowVisible(hwnd):
            cloaked = W.DWORD()
            dwm.DwmGetWindowAttribute(hwnd, 14, C.byref(cloaked), 4)
            r = W.RECT()
            u32.GetWindowRect(hwnd, C.byref(r))
            if not cloaked.value and r.right - r.left > min_w and r.bottom - r.top > min_h:
                found.append((r.left, r.top, r.right, r.bottom))
        return True

    u32.EnumWindows(EnumProc(cb), 0)
    return found


class BITMAPINFOHEADER(C.Structure):
    _fields_ = [
        ("biSize", W.DWORD),
        ("biWidth", W.LONG),
        ("biHeight", W.LONG),
        ("biPlanes", W.WORD),
        ("biBitCount", W.WORD),
        ("biCompression", W.DWORD),
        ("biSizeImage", W.DWORD),
        ("biXPelsPerMeter", W.LONG),
        ("biYPelsPerMeter", W.LONG),
        ("biClrUsed", W.DWORD),
        ("biClrImportant", W.DWORD),
    ]


class Grabber:
    """Captures a rectangular region of the composed desktop as BGRA bytes."""

    def __init__(self, x: int, y: int, w: int, h: int):
        self.x, self.y, self.w, self.h = x, y, max(w, 1), max(h, 1)
        self.screen = u32.GetDC(None)
        self.mem = g32.CreateCompatibleDC(self.screen)
        self.bmp = g32.CreateCompatibleBitmap(self.screen, self.w, self.h)
        self.previous_bitmap = None
        self.buf = (C.c_ubyte * (self.w * self.h * 4))()
        self.bi = BITMAPINFOHEADER(
            C.sizeof(BITMAPINFOHEADER), self.w, -self.h, 1, 32, 0, 0, 0, 0, 0, 0
        )

    def grab(self) -> bytes:
        self.previous_bitmap = g32.SelectObject(self.mem, self.bmp)
        if not self.previous_bitmap:
            return b""
        copied = g32.BitBlt(self.mem, 0, 0, self.w, self.h, self.screen, self.x, self.y, 0x00CC0020)
        g32.SelectObject(self.mem, self.previous_bitmap)
        if not copied:
            return b""
        if g32.GetDIBits(self.mem, self.bmp, 0, self.h, self.buf, C.byref(self.bi), 0) != self.h:
            return b""
        return bytes(self.buf)

    def close(self) -> None:
        g32.DeleteObject(self.bmp)
        g32.DeleteDC(self.mem)
        u32.ReleaseDC(None, self.screen)

    def crop(self, frame: bytes, rect: tuple[int, int, int, int]) -> bytes:
        x, y, width, height = rect
        x -= self.x
        y -= self.y
        if not frame or x < 0 or y < 0 or x + width > self.w or y + height > self.h:
            return b""
        return b"".join(
            frame[4 * (row * self.w + x):4 * (row * self.w + x + width)]
            for row in range(y, y + height)
        )


class Target:
    """Owned foreground window that records timestamps when probe keys arrive."""

    def __init__(self):
        import tkinter as tk

        self.arrivals: list[tuple[int, str]] = []
        self._lock = threading.Lock()
        self.ready = threading.Event()

        def on_key(ev):
            token = (ev.char or ev.keysym or "").lower()
            with self._lock:
                self.arrivals.append((now_us(), token))

        def run():
            self.root = tk.Tk()
            self.root.title("cbx-probe-target")
            vx, vy = u32.GetSystemMetrics(76), u32.GetSystemMetrics(77)
            vw, vh = u32.GetSystemMetrics(78), u32.GetSystemMetrics(79)
            self.root.geometry(f"{vw}x{vh}+{vx}+{vy}")
            self.root.configure(bg="#7f7f7f")
            self.root.bind("<Key>", on_key)
            self.root.update()
            self.hwnd = int(self.root.wm_frame(), 16)
            if imm32 is not None:
                # Detach IME only from this synthetic probe window so active CJK IMEs do not
                # rewrite the synthetic ASCII handback probe key into VK_PROCESSKEY (229).
                imm32.ImmAssociateContext(self.hwnd, None)
                imm32.ImmAssociateContext(self.root.winfo_id(), None)
            self.ready.set()
            self.root.mainloop()

        threading.Thread(target=run, daemon=True).start()
        self.ready.wait(10)

    def focus(self) -> bool:
        send_zero_mouse_move()
        u32.SetForegroundWindow(self.hwnd)
        time.sleep(0.15)
        return u32.GetForegroundWindow() == self.hwnd

    def is_foreground(self) -> bool:
        return u32.GetForegroundWindow() == self.hwnd

    def clear_arrivals(self) -> None:
        with self._lock:
            self.arrivals.clear()

    def latest_arrival(self, ch: str, since_us: int) -> int | None:
        with self._lock:
            for ts, got in self.arrivals:
                if ts >= since_us and got == ch:
                    return ts
        return None

    def close(self) -> None:
        try:
            self.root.after(0, self.root.quit)
        except Exception:
            pass


class PageReads:
    """System-wide hard page reads proxy between `start()` and `stop()`."""

    def __init__(self):
        self.q = win32pdh.OpenQuery()
        self.c = win32pdh.AddCounter(self.q, r"\Memory\Page Reads/sec")
        self.t = 0.0

    def start(self) -> None:
        win32pdh.CollectQueryData(self.q)
        self.t = time.perf_counter()

    def stop(self) -> int:
        win32pdh.CollectQueryData(self.q)
        elapsed = time.perf_counter() - self.t
        _, rate = win32pdh.GetFormattedCounterValue(self.c, win32pdh.PDH_FMT_DOUBLE)
        return round(rate * elapsed)


class Probe:
    def __init__(self, args):
        self.args = args
        self.out = os.path.abspath(args.out)
        self.run = os.path.join(self.out, "run")
        self.data = os.path.join(self.run, "data")
        os.makedirs(self.data, exist_ok=True)
        self.exe = os.path.join(self.run, "clipboardx.exe")
        shutil.copy2(args.exe, self.exe)

        self.expected_hex = args.marker_hex
        self.expected_rgb = parse_hex_rgb(args.marker_hex)
        self.forbidden_rgb = parse_hex_rgb(args.forbidden_hex) if args.forbidden_hex else None

        cfg = dict(TEST_HOTKEYS)
        cfg["launch_at_startup"] = False
        cfg["blur_behavior"] = "dock_right_capsule" if args.mode == "capsule" else "auto_hide"
        with open(os.path.join(self.data, "config.toml"), "w", encoding="utf-8") as fh:
            for k, v in cfg.items():
                fh.write(f"{k} = {json.dumps(v)}\n")

        self.env = dict(os.environ, CLIPBOARDX_PERF_TRACE=os.path.join(self.out, "trace.tsv"))
        self.log_path = os.path.join(self.out, "events.tsv")
        self.log_fh = open(self.log_path, "w", encoding="utf-8")
        self.attempts = AttemptLog(os.path.join(self.out, "attempts.tsv"))
        self.t0 = time.time()
        self.proc = None
        self.ps = None
        self.page_reads = PageReads()

    def log(self, *fields) -> None:
        line = "\t".join(str(f) for f in fields)
        print(line, flush=True)
        self.log_fh.write(line + "\n")
        self.log_fh.flush()

    def seed_offline_corpus(self) -> int:
        # Initialize schema v4 via the binary's own smoke bootstrap, then seed synthetic rows offline.
        res = subprocess.run(
            [self.exe, "--smoke-test", "--data-dir", self.data],
            env=self.env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )
        if res.returncode != 0:
            raise RuntimeError(f"schema bootstrap via --smoke-test failed with code {res.returncode}")
        db_path = os.path.join(self.data, "history.db")
        return seed_isolated_history_db(
            db_path, count=self.args.corpus_count, marker_hex=self.expected_hex,
            search_marker_hex=self.args.search_marker_hex if self.args.cold_start else None,
        )

    def launch(self, background: bool = True) -> None:
        flags = ["--background"] if background else []
        self.proc = subprocess.Popen(
            [self.exe, *flags, "--data-dir", self.data],
            env=self.env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.ps = psutil.Process(self.proc.pid)

    def cold_start(self, target: Target) -> bool:
        """Measures a visible launch and verifies input through the synthetic search result."""
        target.focus()
        desktop = Grabber(*(u32.GetSystemMetrics(metric) for metric in (76, 77, 78, 79)))
        grab = None
        try:
            backdrop = desktop.grab()
            if not backdrop:
                self.log("cold_start", "status=FAIL", "reason=desktop_capture_failed")
                return False
            t_launch = now_us()
            self.launch(background=False)
            self.log("cold_launch", f"launch_requested_us={t_launch}", f"launch_returned_us={now_us()}")
            deadline = t_launch + int(self.args.timeout_ms * 1000)
            t_map = None
            t_first_frame = None
            t_search_submit = None
            t_search_frame = None
            first_verdict = None
            rect = None
            search_rgb = parse_hex_rgb(self.args.search_marker_hex)
            while now_us() < deadline and self.proc.poll() is None:
                live_rect = self.panel_rect()
                if live_rect is None or foreground_pid() != self.proc.pid:
                    time.sleep(0.001)
                    continue
                if t_map is None:
                    t_map = now_us()
                if live_rect != rect:
                    if grab is not None:
                        grab.close()
                    rect = live_rect
                    scale = dpi_scale_for_rect(rect)
                    region = (rect[0], rect[1], rect[2] - rect[0], min(rect[3] - rect[1], int(360 * scale)))
                    grab = Grabber(*region)
                    before = desktop.crop(backdrop, region)
                started = now_us()
                frame = grab.grab()
                captured = now_us()
                expected = search_rgb if t_search_submit is not None else self.expected_rgb
                forbidden = self.expected_rgb if t_search_submit is not None else self.forbidden_rgb
                check = evaluate_frame_bgra(before, frame, expected, forbidden, sample_step_pixels=2)
                self.log("cold_frame", f"capture_start_us={started}", f"capture_end_us={captured}",
                         f"classified_us={now_us()}", f"verdict={check.verdict}")
                if not frame or not before or captured > deadline:
                    break
                if t_search_submit is None:
                    if first_verdict is None and check.verdict != "no_change":
                        first_verdict = check.verdict
                    if check.verdict == "valid" and foreground_pid() == self.proc.pid:
                        t_first_frame = captured
                        save_bgra_bmp(os.path.join(self.out, "cold_first_frame.bmp"), frame, grab.w, grab.h)
                        submitted = now_us()
                        if submitted > deadline or not send_key("z"):
                            break
                        t_search_submit = submitted
                elif check.verdict == "valid" and captured >= t_search_submit:
                    t_search_frame = captured
                    save_bgra_bmp(os.path.join(self.out, "cold_search_result.bmp"), frame, grab.w, grab.h)
                    break
            passed = first_verdict == "valid" and t_search_frame is not None
            self.log(
                "cold_start", f"status={'PASS' if passed else 'FAIL'}", f"first_verdict={first_verdict}",
                f"window_mapped_us={t_map}", f"valid_first_frame_us={t_first_frame}",
                f"search_submit_us={t_search_submit}", f"search_result_frame_us={t_search_frame}",
                f"t4_search_ms={format_opt_ms(t_search_submit or t_launch, t_search_frame)}",
                f"t6_launch_to_valid_and_input_ms={format_opt_ms(t_launch, t_search_frame)}",
            )
            return passed
        finally:
            if grab is not None:
                grab.close()
            desktop.close()

    def sample(self, label: str) -> None:
        m = self.ps.memory_full_info()
        self.log(
            "mem",
            round(time.time() - self.t0),
            label,
            f"commit_MiB={m.private / 2**20:.1f}",
            f"ws_MiB={m.wset / 2**20:.1f}",
            f"private_ws_MiB={m.uss / 2**20:.1f}",
            f"faults={m.num_page_faults}",
        )

    def panel_rect(self) -> tuple[int, int, int, int] | None:
        rects = visible_rects(self.proc.pid)
        return max(rects, key=lambda r: (r[2] - r[0]) * (r[3] - r[1])) if rects else None

    def is_shown(self) -> bool:
        return bool(visible_rects(self.proc.pid))

    def calibrate(self, target: Target) -> Grabber | None:
        """Single non-retried calibration summon capturing the upper half of the panel
        (where row 0 and its deterministic color swatch render) in physical pixels.
        """
        self.log(
            "dpi",
            f"awareness={DPI_AWARENESS_MODE}",
            f"monitors={json.dumps(describe_monitors(), separators=(',', ':'))}",
        )
        target.focus()
        time.sleep(0.2)
        send_chord(TEST_HOTKEYS["toggle_hotkey"])
        deadline = time.time() + 3.0
        rect = None
        while time.time() < deadline and rect is None:
            rect = self.panel_rect()
            time.sleep(0.01)
        self.log("calibrate", "single_attempt", "shown" if rect else "lost_toggle")
        if rect is None:
            return None
        time.sleep(0.6)
        scale = dpi_scale_for_rect(rect)
        w = rect[2] - rect[0]
        h = min(rect[3] - rect[1], max(320, int(round(360 * scale))))
        grab = Grabber(rect[0], rect[1], w, h)
        shown = grab.grab()
        send_chord(TEST_HOTKEYS["toggle_hotkey"])
        deadline = time.time() + 3.0
        while time.time() < deadline and self.is_shown():
            time.sleep(0.01)
        time.sleep(0.8)
        bg = grab.grab()
        save_bgra_bmp(os.path.join(self.out, "calibration_shown.bmp"), shown, w, h)
        save_bgra_bmp(os.path.join(self.out, "calibration_bg.bmp"), bg, w, h)
        check = evaluate_frame_bgra(
            bg,
            shown,
            expected_rgb=self.expected_rgb,
            forbidden_rgb=self.forbidden_rgb,
            sample_step_pixels=2,
        )
        self.log(
            "calibrate",
            "rect",
            rect,
            f"scale={scale:.2f}",
            f"capture_size={w}x{h}",
            f"verdict={check.verdict}",
            f"bg_diff={check.bg_diff:.1f}",
            f"observed={check.observed_marker}",
        )
        if check.verdict != "valid":
            grab.close()
            return None
        return grab

    def summon(self, label: str, target: Target, grab: Grabber) -> None:
        """Single non-retried hotkey summon measuring map time and validated first-frame time."""
        target.focus()
        time.sleep(0.2)
        before = grab.grab()
        self.page_reads.start()
        t_send = now_us()
        t_map = None
        t_valid = None
        first_drawn = None
        last_check = FrameCheckResult("no_change", 0.0, 0, 0, 0, "background")
        deadline_us = t_send + int(self.args.timeout_ms * 1000)

        send_chord(TEST_HOTKEYS["toggle_hotkey"])
        while now_us() < deadline_us and t_valid is None:
            rect = self.panel_rect()
            if rect is None or rect[:2] != (grab.x, grab.y):
                continue
            mapped_at = now_us()
            if mapped_at > deadline_us:
                break
            if t_map is None:
                t_map = mapped_at
            if foreground_pid() == self.proc.pid:
                t_capture_start = now_us()
                frame = grab.grab()
                t_frame = now_us()
                check = evaluate_frame_bgra(
                    before,
                    frame,
                    expected_rgb=self.expected_rgb,
                    forbidden_rgb=self.forbidden_rgb,
                    sample_step_pixels=2,
                )
                last_check = check
                self.log(
                    "frame", label, f"capture_start_us={t_capture_start}",
                    f"capture_end_us={t_frame}", f"classified_us={now_us()}",
                    f"verdict={check.verdict}",
                )
                if not frame:
                    first_drawn = first_drawn or FrameCheckResult("capture_failed", 0.0, 0, 0, 0, "empty")
                    break
                if check.verdict != "no_change" and first_drawn is None:
                    first_drawn = check
                if check.verdict == "valid" and t_frame <= deadline_us:
                    t_valid = t_frame

        time.sleep(0.2)
        reads = self.page_reads.stop()
        rec = evaluate_summon_attempt(
            attempt_id=label,
            t_send_us=t_send,
            t_map_us=t_map,
            t_valid_frame_us=t_valid,
            last_frame_check=first_drawn or last_check,
            expected_marker=self.expected_hex,
            page_reads=str(reads),
        )
        self.attempts.record(rec)
        self.log(
            "summon",
            label,
            f"status={rec.status}",
            f"reason={rec.reason}",
            f"map_ms={rec.map_ms}",
            f"valid_frame_ms={rec.valid_frame_ms}",
            f"lost_toggle={rec.lost_toggle}",
            f"observed={rec.observed_marker}",
            f"page_reads={reads}",
            f"window_mapped_us={t_map}",
            f"valid_frame_us={t_valid}",
        )

    def hide(self, label: str, target: Target, grab: Grabber, background: bytes) -> None:
        """Single non-retried hide measuring unmap, pixel restore, and probe-key arrival (T3)."""
        if not self.is_shown():
            rec = AttemptRecord(
                attempt_id=label,
                kind="hide",
                status="FAIL",
                reason="panel_not_shown",
                t_send_us=now_us(),
                map_ms="na",
                valid_frame_ms="na",
                input_ready_ms="na",
                lost_toggle=1,
                expected_marker="background",
                observed_marker="not_shown",
                page_reads="na",
            )
            self.attempts.record(rec)
            self.log("hide", label, "status=FAIL", "reason=panel_not_shown")
            return

        target.clear_arrivals()
        t_send = now_us()
        t_fg = None
        t_unmap = None
        t_pix = None
        t_key = None
        t_key_sent = None
        deadline_us = t_send + int(self.args.timeout_ms * 1000)

        send_chord(TEST_HOTKEYS["toggle_hotkey"])
        while now_us() < deadline_us and (
            t_fg is None or t_unmap is None or t_pix is None or t_key is None
        ):
            if t_fg is None and target.is_foreground():
                t_fg = now_us()
                t_key_sent = now_us()
                send_key("x")
            if t_key_sent is not None and t_key is None:
                received = target.latest_arrival("x", t_key_sent)
                if received is not None and received <= deadline_us:
                    t_key = received
            if t_unmap is None and not self.is_shown():
                t_unmap = now_us()
            if t_pix is None:
                frame = grab.grab()
                t_frame = now_us()
                if frame and t_frame <= deadline_us and frame_mean_diff_bgra(background, frame) < 3.0:
                    t_pix = t_frame

        ok = t_key is not None and t_unmap is not None and t_unmap <= deadline_us and t_pix is not None
        reason = "ok" if ok else "hide_or_handback_timeout"
        rec = AttemptRecord(
            attempt_id=label,
            kind="hide",
            status="PASS" if ok else "FAIL",
            reason=reason,
            t_send_us=t_send,
            map_ms=format_opt_ms(t_send, t_unmap),
            valid_frame_ms=format_opt_ms(t_send, t_pix),
            input_ready_ms=format_opt_ms(t_send, t_key),
            lost_toggle=0 if t_unmap is not None else 1,
            expected_marker="background+key_x",
            observed_marker=f"fg_ms={format_opt_ms(t_send, t_fg)}",
            page_reads="na",
        )
        self.attempts.record(rec)
        self.log(
            "hide",
            label,
            f"status={rec.status}",
            f"foreground_back_ms={format_opt_ms(t_send, t_fg)}",
            f"unmap_ms={rec.map_ms}",
            f"pixels_restored_ms={rec.valid_frame_ms}",
            f"input_ready_ms={rec.input_ready_ms}",
            f"foreground_us={t_fg}",
            f"probe_key_sent_us={t_key_sent}",
            f"target_received_us={t_key}",
            f"window_unmapped_us={t_unmap}",
            f"pixels_restored_us={t_pix}",
        )

    def stop(self) -> None:
        if self.proc and self.ps:
            for p in [self.ps] + self.ps.children(recursive=True):
                try:
                    p.terminate()
                except psutil.Error:
                    pass
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()

    def close_logs(self) -> None:
        self.attempts.close()
        self.log_fh.close()


def run_live_desktop_four_state_calibration(
    out_dir: str,
    marker_hex: str = DEFAULT_MARKER_HEX,
    forbidden_hex: str = DEFAULT_FORBIDDEN_HEX,
) -> int:
    """Runs live physical-pixel calibration on the real Windows desktop across four states:
    lost toggle (not shown), blank white frame, wrong/stale marker frame, and valid first frame.
    Saves raw BMP captures and DPI/coordinate metadata to `out_dir`.
    """
    import tkinter as tk

    os.makedirs(out_dir, exist_ok=True)
    monitors = describe_monitors()
    expected_rgb = parse_hex_rgb(marker_hex)
    forbidden_rgb = parse_hex_rgb(forbidden_hex) if forbidden_hex else None
    primary = next((m for m in monitors if m["primary"]), monitors[0] if monitors else None)
    if primary is None:
        print("ABORT: no monitors enumerated")
        return 1

    pl, pt, pr, pb = primary["rect"]
    scale = float(primary["scale"])
    win_w = int(round(360 * scale))
    win_h = int(round(240 * scale))
    win_x = pl + max(40, (pr - pl - win_w) // 2)
    win_y = pt + max(40, (pb - pt - win_h) // 2)

    bg_root = tk.Tk()
    bg_root.title("cbx-calibration-backdrop")
    bg_root.overrideredirect(True)
    bg_root.geometry(f"{win_w + 80}x{win_h + 80}+{win_x - 40}+{win_y - 40}")
    bg_root.configure(bg="#7f7f7f")
    bg_root.attributes("-topmost", True)
    bg_root.update()
    time.sleep(0.25)

    grab = Grabber(win_x, win_y, win_w, win_h)
    bg_buf = grab.grab()
    save_bgra_bmp(os.path.join(out_dir, "state0_background.bmp"), bg_buf, win_w, win_h)

    results: list[dict] = []

    # State 1: Lost toggle (no panel shown; first failure must remain FAIL).
    t_send = now_us()
    lost_buf = grab.grab()
    lost_check = evaluate_frame_bgra(
        bg_buf, lost_buf, expected_rgb=expected_rgb, forbidden_rgb=forbidden_rgb, sample_step_pixels=2
    )
    lost_rec = evaluate_summon_attempt(
        "live_ce1_lost_toggle", t_send, None, None, lost_check, marker_hex
    )
    results.append(
        {
            "case": "live_ce1_lost_toggle",
            "expected_status": "FAIL",
            "status": lost_rec.status,
            "reason": lost_rec.reason,
            "observed": lost_rec.observed_marker,
            "lost_toggle": lost_rec.lost_toggle,
        }
    )

    def render_and_measure(case_name: str, expected_status: str, mode: str) -> dict:
        panel = tk.Toplevel(bg_root)
        panel.overrideredirect(True)
        panel.geometry(f"{win_w}x{win_h}+{win_x}+{win_y}")
        panel.attributes("-topmost", True)
        canvas = tk.Canvas(panel, width=win_w, height=win_h, highlightthickness=0, bd=0)
        canvas.pack(fill="both", expand=True)
        if mode == "blank_white":
            canvas.configure(bg="#ffffff")
        else:
            canvas.configure(bg="#181b22")
            band_h = max(12, win_h // 6)
            for idx, col in enumerate(["#202532", "#2a3142", "#343d52", "#262d3c", "#1d222e"]):
                canvas.create_rectangle(
                    12, 10 + idx * band_h, win_w - 12, 10 + (idx + 1) * band_h - 4, fill=col, outline=""
                )
            swatch = {
                "wrong_marker": "#00CC44",
                "stale_forbidden": forbidden_hex or DEFAULT_FORBIDDEN_HEX,
                "valid_first_frame": marker_hex,
            }[mode]
            sw = max(24, int(round(28 * scale)))
            canvas.create_rectangle(28, 28, 28 + sw, 28 + sw, fill=swatch, outline="")
        panel.update_idletasks()
        panel.update()
        time.sleep(0.25)

        t0 = now_us()
        frame = grab.grab()
        save_bgra_bmp(os.path.join(out_dir, f"{case_name}.bmp"), frame, win_w, win_h)
        check = evaluate_frame_bgra(
            bg_buf, frame, expected_rgb=expected_rgb, forbidden_rgb=forbidden_rgb, sample_step_pixels=2
        )
        t_valid = now_us() if check.verdict == "valid" else None
        rec = evaluate_summon_attempt(case_name, t0, t0 + 1000, t_valid, check, marker_hex)
        panel.destroy()
        bg_root.update()
        time.sleep(0.15)
        return {
            "case": case_name,
            "expected_status": expected_status,
            "status": rec.status,
            "reason": rec.reason,
            "verdict": check.verdict,
            "bg_diff": round(check.bg_diff, 2),
            "expected_hits": check.expected_hits,
            "forbidden_hits": check.forbidden_hits,
            "observed": rec.observed_marker,
        }

    results.append(render_and_measure("live_ce2_blank_white", "FAIL", "blank_white"))
    results.append(render_and_measure("live_ce3_wrong_marker", "FAIL", "wrong_marker"))
    results.append(render_and_measure("live_ce4_stale_forbidden", "FAIL", "stale_forbidden"))
    results.append(render_and_measure("live_pos_valid_first_frame", "PASS", "valid_first_frame"))

    grab.close()
    bg_root.destroy()

    all_ok = all(r["status"] == r["expected_status"] for r in results)
    summary = {
        "dpi_awareness": DPI_AWARENESS_MODE,
        "monitors": monitors,
        "capture_rect_physical": [win_x, win_y, win_x + win_w, win_y + win_h],
        "capture_scale": scale,
        "marker_hex": marker_hex,
        "forbidden_hex": forbidden_hex,
        "all_expectations_met": all_ok,
        "cases": results,
    }
    report_path = os.path.join(out_dir, "four_state_calibration.json")
    with open(report_path, "w", encoding="utf-8") as fh:
        json.dump(summary, fh, indent=2)
    print(f"DPI_AWARENESS={DPI_AWARENESS_MODE} SCALE={scale} RECT={[win_x, win_y, win_x + win_w, win_y + win_h]}")
    for r in results:
        print(f"{r['case']}\texpected={r['expected_status']}\tgot={r['status']}\treason={r['reason']}\tobserved={r['observed']}")
    print(f"FOUR_STATE_CALIBRATION_VERDICT={'PASS' if all_ok else 'FAIL'}")
    return 0 if all_ok else 1


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--self-test-counterexamples", action="store_true")
    ap.add_argument("--calibrate-four-states", metavar="DIR")
    ap.add_argument("--exe")
    ap.add_argument("--out")
    ap.add_argument("--mode", choices=["capsule", "autohide"], default="capsule")
    ap.add_argument("--cycles", type=int, default=20)
    ap.add_argument("--idle", type=int, default=300, help="seconds of idle before the last summon")
    ap.add_argument("--corpus-count", type=int, default=50)
    ap.add_argument("--timeout-ms", type=int, default=2500)
    ap.add_argument("--marker-hex", default=DEFAULT_MARKER_HEX)
    ap.add_argument("--forbidden-hex", default=DEFAULT_FORBIDDEN_HEX)
    ap.add_argument("--cold-start", action="store_true", help="run one visible launch and validate its first search result")
    ap.add_argument("--search-marker-hex", default="#00CC66")
    args = ap.parse_args()

    if args.self_test_counterexamples:
        return run_counterexample_self_test()
    if args.calibrate_four_states:
        return run_live_desktop_four_state_calibration(
            args.calibrate_four_states,
            marker_hex=args.marker_hex,
            forbidden_hex=args.forbidden_hex,
        )
    if not args.exe or not args.out:
        ap.error("--exe and --out are required unless --self-test-counterexamples or --calibrate-four-states is set")
    if args.cold_start and (
        args.corpus_count < 2 or parse_hex_rgb(args.marker_hex) == parse_hex_rgb(args.search_marker_hex)
    ):
        ap.error("--cold-start requires at least two corpus rows and distinct first-frame and search markers")

    os.makedirs(args.out, exist_ok=True)
    others = [
        p.info["pid"]
        for p in psutil.process_iter(["pid", "name"])
        if (p.info["name"] or "").lower() == "clipboardx.exe"
    ]
    if others:
        print(f"ABORT: other ClipboardX instances are running (pids {others}); quit them first")
        return 2

    reg_before = read_reg()
    probe = Probe(args)
    target = None
    grab = None
    aborted = False
    try:
        seeded = probe.seed_offline_corpus()
        probe.log("start", args.mode, f"seeded_rows={seeded}", f"marker={args.marker_hex}")
        if args.cold_start:
            target = Target()
            return 0 if probe.cold_start(target) else 1
        probe.launch()
        time.sleep(6)
        probe.sample("boot+6s")

        target = Target()
        grab = probe.calibrate(target)
        if grab is None:
            probe.log("ABORT", "calibration_failed_or_invalid_first_frame")
            aborted = True
            return 1

        target.focus()
        time.sleep(0.4)
        background = grab.grab()
        probe.sample("calibrated")

        for i in range(1, args.cycles + 1):
            probe.summon(f"cycle{i}", target, grab)
            probe.hide(f"cycle{i}", target, grab, background)
            time.sleep(1.0)
        probe.sample("after-cycles")

        if args.idle > 0:
            time.sleep(min(30, args.idle))
            probe.sample("hidden+30s")
            if args.idle > 30:
                time.sleep(args.idle - 30)
                probe.sample(f"idle+{args.idle}s")
            probe.summon(f"after-idle-{args.idle}s", target, grab)
            probe.sample("visible-after-idle")
            probe.hide(f"after-idle-{args.idle}s", target, grab, background)
            time.sleep(10)
            probe.sample("final-hidden+10s")
    finally:
        if grab is not None:
            grab.close()
        probe.stop()
        if target is not None:
            target.close()
        reg_unchanged = read_reg() == reg_before
        probe.log("registry_unchanged", reg_unchanged)
        shutil.rmtree(probe.run, ignore_errors=True)
        probe.log(
            "SUMMARY",
            f"passed={probe.attempts.passed_count}",
            f"failed={probe.attempts.failed_count}",
            f"aborted={aborted}",
        )
        probe.close_logs()

    if aborted or probe.attempts.failed_count > 0 or not reg_unchanged:
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
