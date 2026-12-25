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
    return time.time_ns() // 1000


class KEYBDINPUT(C.Structure):
    _fields_ = [
        ("wVk", W.WORD),
        ("wScan", W.WORD),
        ("dwFlags", W.DWORD),
        ("time", W.DWORD),
        ("dwExtraInfo", C.c_size_t),
    ]


class INPUT(C.Structure):
    class _U(C.Union):
        _fields_ = [("ki", KEYBDINPUT), ("pad", C.c_byte * 32)]

    _anonymous_ = ("u",)
    _fields_ = [("type", W.DWORD), ("u", _U)]


def vk_of(token: str) -> int:
    t = token.strip().lower()
    return VK[t] if t in VK else ord(t.upper())


def send_chord(chord: str) -> None:
    codes = [vk_of(k) for k in chord.split("+")]
    seq = [(c, 0) for c in codes] + [(c, 2) for c in reversed(codes)]
    arr = (INPUT * len(seq))(*[INPUT(type=1, ki=KEYBDINPUT(wVk=c, dwFlags=f)) for c, f in seq])
    u32.SendInput(len(seq), arr, C.sizeof(INPUT))


def send_key(char: str) -> None:
    vk = ord(char.upper())
    arr = (INPUT * 2)(
        INPUT(type=1, ki=KEYBDINPUT(wVk=vk, dwFlags=0)),
        INPUT(type=1, ki=KEYBDINPUT(wVk=vk, dwFlags=2)),
    )
    u32.SendInput(2, arr, C.sizeof(INPUT))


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
        g32.SelectObject(self.mem, self.bmp)
        self.buf = (C.c_ubyte * (self.w * self.h * 4))()
        self.bi = BITMAPINFOHEADER(
            C.sizeof(BITMAPINFOHEADER), self.w, -self.h, 1, 32, 0, 0, 0, 0, 0, 0
        )

    def grab(self) -> bytes:
        g32.BitBlt(self.mem, 0, 0, self.w, self.h, self.screen, self.x, self.y, 0x00CC0020)
        g32.GetDIBits(self.mem, self.bmp, 0, self.h, self.buf, C.byref(self.bi), 0)
        return bytes(self.buf)

    def close(self) -> None:
        g32.DeleteObject(self.bmp)
        g32.DeleteDC(self.mem)
        u32.ReleaseDC(None, self.screen)


class Target:
    """Owned foreground window that records timestamps when probe keys arrive."""

    def __init__(self):
        import tkinter as tk

        self.arrivals: list[tuple[int, str]] = []
        self._lock = threading.Lock()
        self.ready = threading.Event()

        def on_key(ev):
            with self._lock:
                self.arrivals.append((now_us(), ev.char.lower()))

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
            self.ready.set()
            self.root.mainloop()

        threading.Thread(target=run, daemon=True).start()
        self.ready.wait(10)

    def focus(self) -> bool:
        send_chord("alt")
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
            db_path, count=self.args.corpus_count, marker_hex=self.expected_hex
        )

    def launch(self) -> None:
        self.proc = subprocess.Popen(
            [self.exe, "--background", "--data-dir", self.data],
            env=self.env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        self.ps = psutil.Process(self.proc.pid)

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
        (where row 0 and its deterministic color swatch render).
        """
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
        w = rect[2] - rect[0]
        h = min(rect[3] - rect[1], 320)
        grab = Grabber(rect[0], rect[1], w, h)
        shown = grab.grab()
        send_chord(TEST_HOTKEYS["toggle_hotkey"])
        deadline = time.time() + 3.0
        while time.time() < deadline and self.is_shown():
            time.sleep(0.01)
        time.sleep(0.8)
        bg = grab.grab()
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
        last_check = FrameCheckResult("no_change", 0.0, 0, 0, 0, "background")
        timeout_us = int(self.args.timeout_ms * 1000)

        send_chord(TEST_HOTKEYS["toggle_hotkey"])
        while now_us() - t_send < timeout_us and (t_map is None or t_valid is None):
            if t_map is None and self.is_shown():
                t_map = now_us()
            if t_valid is None:
                frame = grab.grab()
                check = evaluate_frame_bgra(
                    before,
                    frame,
                    expected_rgb=self.expected_rgb,
                    forbidden_rgb=self.forbidden_rgb,
                    sample_step_pixels=2,
                )
                last_check = check
                if check.verdict == "valid":
                    t_valid = now_us()

        time.sleep(0.2)
        reads = self.page_reads.stop()
        rec = evaluate_summon_attempt(
            attempt_id=label,
            t_send_us=t_send,
            t_map_us=t_map,
            t_valid_frame_us=t_valid,
            last_frame_check=last_check,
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
        probe_key_sent = False
        timeout_us = int(self.args.timeout_ms * 1000)

        send_chord(TEST_HOTKEYS["toggle_hotkey"])
        while now_us() - t_send < timeout_us and (
            t_fg is None or t_unmap is None or t_pix is None or t_key is None
        ):
            if t_fg is None and target.is_foreground():
                t_fg = now_us()
            if t_unmap is None and not self.is_shown():
                t_unmap = now_us()
            if t_pix is None and frame_mean_diff_bgra(background, grab.grab()) < 3.0:
                t_pix = now_us()
            if t_fg is not None and not probe_key_sent:
                send_key("x")
                probe_key_sent = True
            if probe_key_sent and t_key is None:
                t_key = target.latest_arrival("x", t_send)

        ok = t_fg is not None and t_unmap is not None and t_pix is not None and t_key is not None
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


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--self-test-counterexamples", action="store_true")
    ap.add_argument("--exe")
    ap.add_argument("--out")
    ap.add_argument("--mode", choices=["capsule", "autohide"], default="capsule")
    ap.add_argument("--cycles", type=int, default=20)
    ap.add_argument("--idle", type=int, default=300, help="seconds of idle before the last summon")
    ap.add_argument("--corpus-count", type=int, default=50)
    ap.add_argument("--timeout-ms", type=int, default=2500)
    ap.add_argument("--marker-hex", default=DEFAULT_MARKER_HEX)
    ap.add_argument("--forbidden-hex", default=DEFAULT_FORBIDDEN_HEX)
    args = ap.parse_args()

    if args.self_test_counterexamples:
        return run_counterexample_self_test()
    if not args.exe or not args.out:
        ap.error("--exe and --out are required unless --self-test-counterexamples is set")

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
