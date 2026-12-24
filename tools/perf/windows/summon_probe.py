"""Summon/hide latency and memory probe for an isolated ClipboardX instance on Windows.

Usage:
    python tools/perf/windows/summon_probe.py --exe <clipboardx.exe> --out <dir>
        [--mode capsule|autohide] [--cycles 20] [--idle 300]

What it measures (all wall-clock, microsecond resolution, aligned with the app's
`CLIPBOARDX_PERF_TRACE` stage file written to <out>/trace.tsv):
- summon: hotkey injected -> panel pixels change on screen. Desktop capture blocks on DWM\n          composition, so the resolution is one compositor frame (6.06 ms at 165 Hz);
- hide:   hotkey injected -> a probe key typed into the target window arrives there
          (input handed back) and -> panel pixels restored;
- memory: commit (Private Bytes), working set, private working set, page faults, and the
          system-wide `\\Memory\\Page Reads/sec` raw counter delta around each summon (per-process
          hard faults need admin ETW; the system counter is an upper bound).

Safety for the user's own running ClipboardX:
- the test instance gets its own --data-dir, its own config (Ctrl+Alt+Shift+F9..F12 hotkeys,
  launch_at_startup off) and its own single-instance key;
- the probe refuses to start while any other clipboardx.exe is running: injected copies and
  hotkeys would otherwise reach the user's own instance (pause hotkeys toggle, so their state
  cannot be verified safely);
- the clipboard text and the autostart / Win+V registry values are restored afterwards.
"""
import argparse
import ctypes as C
import ctypes.wintypes as W
import json
import os
import shutil
import sqlite3
import subprocess
import threading
import time
import winreg

import psutil
import win32pdh

u32 = C.WinDLL("user32", use_last_error=True)
k32 = C.WinDLL("kernel32", use_last_error=True)
g32 = C.WinDLL("gdi32")
dwm = C.WinDLL("dwmapi")

TEST_HOTKEYS = {
    "toggle_hotkey": "Ctrl+Alt+Shift+F9",
    "compact_hotkey": "Ctrl+Alt+Shift+F10",
    "pause_hotkey": "Ctrl+Alt+Shift+F11",
    "queue_paste_hotkey": "Ctrl+Alt+Shift+F12",
}
VK = {"ctrl": 0x11, "alt": 0x12, "shift": 0x10, "win": 0x5B,
      "f9": 0x78, "f10": 0x79, "f11": 0x7A, "f12": 0x7B}
REG_VALUES = [
    (winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run", "ClipboardX"),
    (winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run", "ClipboardX"),
    (winreg.HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced", "DisabledHotkeys"),
]


def now_us():
    return time.time_ns() // 1000


# ---------------- input ----------------
class KEYBDINPUT(C.Structure):
    _fields_ = [("wVk", W.WORD), ("wScan", W.WORD), ("dwFlags", W.DWORD), ("time", W.DWORD),
                ("dwExtraInfo", C.c_size_t)]


class INPUT(C.Structure):
    class _U(C.Union):
        _fields_ = [("ki", KEYBDINPUT), ("pad", C.c_byte * 32)]
    _anonymous_ = ("u",)
    _fields_ = [("type", W.DWORD), ("u", _U)]


def vk_of(token):
    t = token.strip().lower()
    return VK[t] if t in VK else ord(t.upper())


def send_chord(chord):
    codes = [vk_of(k) for k in chord.split("+")]
    seq = [(c, 0) for c in codes] + [(c, 2) for c in reversed(codes)]
    arr = (INPUT * len(seq))(*[INPUT(type=1, ki=KEYBDINPUT(wVk=c, dwFlags=f)) for c, f in seq])
    u32.SendInput(len(seq), arr, C.sizeof(INPUT))


# ---------------- clipboard ----------------
k32.GlobalAlloc.restype = W.HGLOBAL
k32.GlobalAlloc.argtypes = [W.UINT, C.c_size_t]
k32.GlobalLock.restype = C.c_void_p
k32.GlobalLock.argtypes = [W.HGLOBAL]
k32.GlobalUnlock.argtypes = [W.HGLOBAL]
u32.SetClipboardData.argtypes = [W.UINT, W.HANDLE]
u32.GetClipboardData.restype = W.HANDLE
u32.OpenClipboard.argtypes = [W.HWND]


def _open_clip():
    for _ in range(50):
        if u32.OpenClipboard(None):
            return True
        time.sleep(0.02)
    return False


def set_clip_text(s):
    data = (s + "\0").encode("utf-16-le")
    if not _open_clip():
        return
    try:
        u32.EmptyClipboard()
        h = k32.GlobalAlloc(0x0002, len(data))
        p = k32.GlobalLock(h)
        C.memmove(p, data, len(data))
        k32.GlobalUnlock(h)
        u32.SetClipboardData(13, h)
    finally:
        u32.CloseClipboard()


def get_clip_text():
    if not _open_clip():
        return None
    try:
        h = u32.GetClipboardData(13)
        if not h:
            return None
        p = k32.GlobalLock(h)
        try:
            return C.wstring_at(p)
        finally:
            k32.GlobalUnlock(h)
    finally:
        u32.CloseClipboard()


# ---------------- registry ----------------
def read_reg():
    out = {}
    for hive, key, name in REG_VALUES:
        try:
            with winreg.OpenKey(hive, key) as k:
                v, t = winreg.QueryValueEx(k, name)
                out[f"{key}\\{name}"] = (v.hex() if isinstance(v, bytes) else v, t)
        except FileNotFoundError:
            out[f"{key}\\{name}"] = None
    return out


def restore_reg(snapshot):
    for hive, key, name in REG_VALUES:
        want = snapshot[f"{key}\\{name}"]
        with winreg.CreateKeyEx(hive, key, 0, winreg.KEY_SET_VALUE | winreg.KEY_QUERY_VALUE) as k:
            if want is None:
                try:
                    winreg.DeleteValue(k, name)
                except FileNotFoundError:
                    pass
            else:
                v, t = want
                winreg.SetValueEx(k, name, 0, t, bytes.fromhex(v) if t == winreg.REG_BINARY else v)


# ---------------- screen / windows ----------------
EnumProc = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)


def visible_rects(pid, min_w=200, min_h=100):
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
    _fields_ = [("biSize", W.DWORD), ("biWidth", W.LONG), ("biHeight", W.LONG), ("biPlanes", W.WORD),
                ("biBitCount", W.WORD), ("biCompression", W.DWORD), ("biSizeImage", W.DWORD),
                ("biXPelsPerMeter", W.LONG), ("biYPelsPerMeter", W.LONG), ("biClrUsed", W.DWORD),
                ("biClrImportant", W.DWORD)]


class Grabber:
    """Captures a small region of the composed desktop (what the user actually sees)."""

    def __init__(self, x, y, w=48, h=48):
        self.x, self.y, self.w, self.h = x, y, w, h
        self.screen = u32.GetDC(None)
        self.mem = g32.CreateCompatibleDC(self.screen)
        self.bmp = g32.CreateCompatibleBitmap(self.screen, w, h)
        g32.SelectObject(self.mem, self.bmp)
        self.buf = (C.c_ubyte * (w * h * 4))()
        self.bi = BITMAPINFOHEADER(C.sizeof(BITMAPINFOHEADER), w, -h, 1, 32, 0, 0, 0, 0, 0, 0)

    def grab(self):
        g32.BitBlt(self.mem, 0, 0, self.w, self.h, self.screen, self.x, self.y, 0x00CC0020)
        g32.GetDIBits(self.mem, self.bmp, 0, self.h, self.buf, C.byref(self.bi), 0)
        return bytes(self.buf)

    def close(self):
        g32.DeleteObject(self.bmp)
        g32.DeleteDC(self.mem)
        u32.ReleaseDC(None, self.screen)


def frame_diff(a, b):
    step = 16
    total = 0
    n = 0
    for i in range(0, len(a), step):
        total += abs(a[i] - b[i])
        n += 1
    return total / max(n, 1)


# ---------------- target window that receives keys ----------------
class Target:
    """Full-virtual-screen window owning the foreground; records when probe keys arrive."""

    def __init__(self):
        import tkinter as tk
        self.arrivals = []
        self.ready = threading.Event()

        def run():
            self.root = tk.Tk()
            self.root.title("cbx-probe-target")
            vx, vy = u32.GetSystemMetrics(76), u32.GetSystemMetrics(77)
            vw, vh = u32.GetSystemMetrics(78), u32.GetSystemMetrics(79)
            self.root.geometry(f"{vw}x{vh}+{vx}+{vy}")
            self.root.configure(bg="#7f7f7f")
            self.root.bind("<Key>", lambda e: self.arrivals.append((now_us(), e.char)))
            self.root.update()
            self.hwnd = int(self.root.wm_frame(), 16)
            self.ready.set()
            self.root.mainloop()

        threading.Thread(target=run, daemon=True).start()
        self.ready.wait(10)

    def focus(self):
        send_chord("alt")
        u32.SetForegroundWindow(self.hwnd)
        time.sleep(0.15)
        return u32.GetForegroundWindow() == self.hwnd

    def is_foreground(self):
        return u32.GetForegroundWindow() == self.hwnd

    def close(self):
        try:
            self.root.after(0, self.root.quit)
        except Exception:
            pass


# ---------------- system hard-fault proxy ----------------
class PageReads:
    """System-wide hard page reads between `start()` and `stop()` (PDH rate x interval)."""

    def __init__(self):
        self.q = win32pdh.OpenQuery()
        self.c = win32pdh.AddCounter(self.q, r"\Memory\Page Reads/sec")
        self.t = 0.0

    def start(self):
        win32pdh.CollectQueryData(self.q)
        self.t = time.perf_counter()

    def stop(self):
        win32pdh.CollectQueryData(self.q)
        elapsed = time.perf_counter() - self.t
        _, rate = win32pdh.GetFormattedCounterValue(self.c, win32pdh.PDH_FMT_DOUBLE)
        return round(rate * elapsed)


# ---------------- probe ----------------
class Probe:
    def __init__(self, args):
        self.args = args
        self.out = os.path.abspath(args.out)
        self.run = os.path.join(self.out, "run")
        self.data = os.path.join(self.run, "data")
        os.makedirs(self.data, exist_ok=True)
        self.exe = os.path.join(self.run, "clipboardx.exe")
        shutil.copy2(args.exe, self.exe)
        cfg = dict(TEST_HOTKEYS)
        cfg["launch_at_startup"] = False
        cfg["blur_behavior"] = "dock_right_capsule" if args.mode == "capsule" else "auto_hide"
        with open(os.path.join(self.data, "config.toml"), "w", encoding="utf-8") as fh:
            for k, v in cfg.items():
                fh.write(f"{k} = {json.dumps(v)}\n")
        self.env = dict(os.environ, CLIPBOARDX_PERF_TRACE=os.path.join(self.out, "trace.tsv"))
        self.log_path = os.path.join(self.out, "events.tsv")
        self.log_fh = open(self.log_path, "w", encoding="utf-8")
        self.t0 = time.time()
        self.proc = None
        self.page_reads = PageReads()

    def log(self, *fields):
        line = "\t".join(str(f) for f in fields)
        print(line, flush=True)
        self.log_fh.write(line + "\n")
        self.log_fh.flush()

    def launch(self):
        self.proc = subprocess.Popen([self.exe, "--background", "--data-dir", self.data], env=self.env,
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.ps = psutil.Process(self.proc.pid)

    def sample(self, label):
        m = self.ps.memory_full_info()
        self.log("mem", round(time.time() - self.t0), label,
                 "commit_MiB=%.1f" % (m.private / 2**20), "ws_MiB=%.1f" % (m.wset / 2**20),
                 "private_ws_MiB=%.1f" % (m.uss / 2**20), "faults=%d" % m.num_page_faults)

    def panel_rect(self):
        rects = visible_rects(self.proc.pid)
        return max(rects, key=lambda r: (r[2] - r[0]) * (r[3] - r[1])) if rects else None

    def calibrate(self, target):
        target.focus()
        rect = None
        for attempt in range(3):
            send_chord(TEST_HOTKEYS["toggle_hotkey"])
            deadline = time.time() + 3
            while time.time() < deadline and rect is None:
                rect = self.panel_rect()
                time.sleep(0.01)
            self.log("calibrate", f"attempt{attempt + 1}", "shown" if rect else "not-shown")
            if rect:
                break
        if rect is None:
            return None
        time.sleep(0.8)
        # Sample a 5x5 grid inside the panel rect while shown, then hidden, and keep the cell that
        # changes most: transparent shadow margins and the capsule do not change between states.
        w, h = rect[2] - rect[0], rect[3] - rect[1]
        cells = [(rect[0] + w * (i + 1) // 6 - 24, rect[1] + h * (j + 1) // 6 - 24)
                 for i in range(5) for j in range(5)]
        grabbers = [Grabber(x, y) for x, y in cells]
        shown = [g.grab() for g in grabbers]
        send_chord(TEST_HOTKEYS["toggle_hotkey"])
        deadline = time.time() + 3
        while time.time() < deadline and self.is_shown():
            time.sleep(0.01)
        time.sleep(1.0)
        diffs = [frame_diff(a, g.grab()) for a, g in zip(shown, grabbers)]
        best = max(range(len(diffs)), key=lambda k: diffs[k])
        self.log("calibrate", "rect", rect, "best_cell", cells[best], f"diff={diffs[best]:.1f}")
        for k, g in enumerate(grabbers):
            if k != best:
                g.close()
        return grabbers[best] if diffs[best] > 6 else None

    def is_shown(self):
        return bool(visible_rects(self.proc.pid))

    def summon(self, label, target, grab):
        """Hotkey -> window mapped and -> panel pixels on screen; retries if the toggle is lost."""
        target.focus()
        time.sleep(0.2)
        before = grab.grab()
        self.page_reads.start()
        t_send = now_us()
        t_map = t_pix = None
        retries = 0
        send_chord(TEST_HOTKEYS["toggle_hotkey"])
        last_send = t_send
        while now_us() - t_send < 6_000_000 and (t_map is None or t_pix is None):
            if t_map is None and self.is_shown():
                t_map = now_us()
            if t_pix is None and frame_diff(before, grab.grab()) > 6:
                t_pix = now_us()
            if t_map is None and t_pix is None and now_us() - last_send > 1_500_000 and retries < 2:
                retries += 1
                last_send = now_us()
                send_chord(TEST_HOTKEYS["toggle_hotkey"])
        time.sleep(0.3)
        reads = self.page_reads.stop()
        ms = lambda t: round((t - last_send) / 1000, 1) if t else "timeout"
        self.log("summon", label, f"map_ms={ms(t_map)}", f"pixels_ms={ms(t_pix)}",
                 f"lost_toggles={retries}", f"page_reads={reads}")

    def hide(self, label, target, grab, background):
        """Hotkey -> foreground back on the target window, window unmapped, pixels restored."""
        if not self.is_shown():
            self.log("hide", label, "skipped-not-shown")
            return
        t_send = now_us()
        t_fg = t_unmap = t_pix = None
        send_chord(TEST_HOTKEYS["toggle_hotkey"])
        while now_us() - t_send < 3_000_000 and (t_fg is None or t_unmap is None or t_pix is None):
            if t_fg is None and target.is_foreground():
                t_fg = now_us()
            if t_unmap is None and not self.is_shown():
                t_unmap = now_us()
            if t_pix is None and frame_diff(background, grab.grab()) < 3:
                t_pix = now_us()
        ms = lambda t: round((t - t_send) / 1000, 1) if t else "timeout"
        self.log("hide", label, f"foreground_back_ms={ms(t_fg)}", f"unmap_ms={ms(t_unmap)}",
                 f"pixels_restored_ms={ms(t_pix)}")

    def stop(self):
        if self.proc:
            for p in [self.ps] + self.ps.children(recursive=True):
                try:
                    p.terminate()
                except psutil.Error:
                    pass
            try:
                self.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                self.proc.kill()


def user_rows(db):
    c = sqlite3.connect(f"file:{db}?mode=ro", uri=True, timeout=5)
    try:
        return c.execute("select count(*), max(id) from clip_items").fetchone()
    finally:
        c.close()


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--exe", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--mode", choices=["capsule", "autohide"], default="capsule")
    ap.add_argument("--cycles", type=int, default=20)
    ap.add_argument("--idle", type=int, default=300, help="seconds of idle before the last summon")
    ap.add_argument("--user-db", default=os.path.expandvars(r"%LOCALAPPDATA%\ClipboardX\history.db"))
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)

    others = [p.info["pid"] for p in psutil.process_iter(["pid", "name"])
              if (p.info["name"] or "").lower() == "clipboardx.exe"]
    if others:
        print(f"ABORT: other ClipboardX instances are running (pids {others}); quit them first")
        return
    reg_before = read_reg()
    saved_clip = get_clip_text()
    rows0 = user_rows(args.user_db) if os.path.exists(args.user_db) else None
    probe = Probe(args)
    probe.log("start", args.mode, "user_rows", rows0)
    target = None
    try:
        probe.launch()
        time.sleep(10)
        probe.sample("boot+10s")
        for i in range(1, 51):
            set_clip_text(f"probe text {i:03d} lorem ipsum dolor sit amet")
            time.sleep(0.2)
        time.sleep(5)
        probe.sample("after-populate")
        target = Target()
        grab = probe.calibrate(target)
        if grab is None:
            probe.log("ABORT", "panel never appeared")
            return
        target.focus()
        time.sleep(0.5)
        background = grab.grab()
        probe.sample("calibrated")
        for i in range(1, args.cycles + 1):
            probe.summon(f"cycle{i}", target, grab)
            probe.hide(f"cycle{i}", target, grab, background)
            time.sleep(1.5)
        probe.sample("after-cycles")
        time.sleep(30)
        probe.sample("hidden+30s")
        time.sleep(max(args.idle - 30, 0))
        probe.sample(f"idle+{args.idle}s")
        probe.summon(f"after-idle-{args.idle}s", target, grab)
        probe.sample("visible-after-idle")
        probe.hide(f"after-idle-{args.idle}s", target, grab, background)
        time.sleep(30)
        probe.sample("final-hidden+30s")
        grab.close()
    finally:
        probe.stop()
        if target:
            target.close()
        if saved_clip is not None:
            set_clip_text(saved_clip)
        if read_reg() != reg_before:
            restore_reg(reg_before)
            probe.log("registry_restored")
        probe.log("registry_ok", read_reg() == reg_before)
        if rows0:
            time.sleep(2)
            probe.log("user_rows_after", user_rows(args.user_db), "before", rows0)
        shutil.rmtree(probe.run, ignore_errors=True)
        probe.log("DONE")
        probe.log_fh.close()


if __name__ == "__main__":
    main()
