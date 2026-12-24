#!/usr/bin/env python3
"""Summon/hide latency and memory probe for an isolated ClipboardX instance on Linux X11.

Run inside the sandbox image with an X server (e.g. `Xvfb :99`) and a D-Bus session:

    dbus-run-session -- python3 tools/perf/linux/summon_probe.py \
        --exe target/release/clipboardx --out /tmp/cbx-perf [--mode capsule|autohide]

Measures (wall-clock microseconds, aligned with the app's `CLIPBOARDX_PERF_TRACE` file written
to <out>/trace.tsv):
- summon: XTest hotkey -> panel pixels change on the root window (no compositor under Xvfb,
  so the first changed read is the first presented frame);
- hide:   XTest hotkey -> panel pixels restored;
- memory: anonymous PSS, file PSS, VmSwap, AnonHugePages per sample, and the system
  `pswpout` delta (pages written to swap) across the run.
The X server must be dedicated to the probe: nothing else may own the hotkeys or the screen.
Start the container with `--init` so exited helper processes (xclip) are reaped.
"""
import argparse
import ctypes as C
import json
import os
import shutil
import subprocess
import time

x11 = C.CDLL("libX11.so.6")
xtst = C.CDLL("libXtst.so.6")
Window = C.c_ulong

TEST_HOTKEYS = {
    "toggle_hotkey": "Ctrl+Alt+Shift+F9",
    "compact_hotkey": "Ctrl+Alt+Shift+F10",
    "pause_hotkey": "Ctrl+Alt+Shift+F11",
    "queue_paste_hotkey": "Ctrl+Alt+Shift+F12",
}
TOGGLE_KEYSYMS = ["Control_L", "Alt_L", "Shift_L", "F9"]


class XImage(C.Structure):
    _fields_ = [("width", C.c_int), ("height", C.c_int), ("xoffset", C.c_int), ("format", C.c_int),
                ("data", C.POINTER(C.c_ubyte)), ("byte_order", C.c_int), ("bitmap_unit", C.c_int),
                ("bitmap_bit_order", C.c_int), ("bitmap_pad", C.c_int), ("depth", C.c_int),
                ("bytes_per_line", C.c_int), ("bits_per_pixel", C.c_int)]


class XWindowAttributes(C.Structure):
    _fields_ = [("x", C.c_int), ("y", C.c_int), ("width", C.c_int), ("height", C.c_int),
                ("border_width", C.c_int), ("depth", C.c_int), ("visual", C.c_void_p),
                ("root", Window), ("class_", C.c_int), ("bit_gravity", C.c_int),
                ("win_gravity", C.c_int), ("backing_store", C.c_int),
                ("backing_planes", C.c_ulong), ("backing_pixel", C.c_ulong),
                ("save_under", C.c_int), ("colormap", C.c_ulong), ("map_installed", C.c_int),
                ("map_state", C.c_int), ("all_event_masks", C.c_long),
                ("your_event_mask", C.c_long), ("do_not_propagate_mask", C.c_long),
                ("override_redirect", C.c_int), ("screen", C.c_void_p)]


x11.XOpenDisplay.restype = C.c_void_p
x11.XOpenDisplay.argtypes = [C.c_char_p]
x11.XDefaultRootWindow.restype = Window
x11.XDefaultRootWindow.argtypes = [C.c_void_p]
x11.XGetImage.restype = C.POINTER(XImage)
x11.XGetImage.argtypes = [C.c_void_p, Window, C.c_int, C.c_int, C.c_uint, C.c_uint, C.c_ulong, C.c_int]
x11.XFree.argtypes = [C.c_void_p]
x11.XQueryTree.argtypes = [C.c_void_p, Window, C.POINTER(Window), C.POINTER(Window),
                           C.POINTER(C.POINTER(Window)), C.POINTER(C.c_uint)]
x11.XGetWindowAttributes.argtypes = [C.c_void_p, Window, C.POINTER(XWindowAttributes)]
x11.XStringToKeysym.restype = C.c_ulong
x11.XStringToKeysym.argtypes = [C.c_char_p]
x11.XKeysymToKeycode.restype = C.c_ubyte
x11.XKeysymToKeycode.argtypes = [C.c_void_p, C.c_ulong]
x11.XFlush.argtypes = [C.c_void_p]
x11.XSync.argtypes = [C.c_void_p, C.c_int]
xtst.XTestFakeKeyEvent.argtypes = [C.c_void_p, C.c_uint, C.c_int, C.c_ulong]
_err = C.CFUNCTYPE(C.c_int, C.c_void_p, C.c_void_p)(lambda d, e: 0)
x11.XSetErrorHandler(_err)


def now_us():
    return time.time_ns() // 1000


class X:
    def __init__(self):
        self.dpy = x11.XOpenDisplay(os.environ.get("DISPLAY", ":99").encode())
        if not self.dpy:
            raise SystemExit("cannot open X display")
        self.root = x11.XDefaultRootWindow(self.dpy)
        self.toggle = [x11.XKeysymToKeycode(self.dpy, x11.XStringToKeysym(k.encode())) for k in TOGGLE_KEYSYMS]

    def send_toggle(self):
        for kc in self.toggle:
            xtst.XTestFakeKeyEvent(self.dpy, kc, 1, 0)
        for kc in reversed(self.toggle):
            xtst.XTestFakeKeyEvent(self.dpy, kc, 0, 0)
        x11.XFlush(self.dpy)

    def grab(self, x, y, w=48, h=48):
        img = x11.XGetImage(self.dpy, self.root, x, y, w, h, 0xFFFFFFFF, 2)
        if not img:
            return b""
        n = img.contents.bytes_per_line * img.contents.height
        data = C.string_at(img.contents.data, n)
        x11.XFree(img.contents.data)
        x11.XFree(img)
        return data

    def viewable_rects(self, min_w=200, min_h=100):
        r, p, n = Window(), Window(), C.c_uint()
        kids = C.POINTER(Window)()
        out = []
        if x11.XQueryTree(self.dpy, self.root, C.byref(r), C.byref(p), C.byref(kids), C.byref(n)):
            for i in range(n.value):
                a = XWindowAttributes()
                if x11.XGetWindowAttributes(self.dpy, kids[i], C.byref(a)) and a.map_state == 2 \
                        and a.width > min_w and a.height > min_h:
                    out.append((a.x, a.y, a.x + a.width, a.y + a.height))
            if kids:
                x11.XFree(kids)
        return out


def frame_diff(a, b):
    if not a or not b or len(a) != len(b):
        return 255.0
    total = sum(abs(a[i] - b[i]) for i in range(0, len(a), 16))
    return total / max(len(a) // 16, 1)


def smaps(pid):
    out = {}
    try:
        with open(f"/proc/{pid}/smaps_rollup") as fh:
            for line in fh:
                k, _, v = line.partition(":")
                if k in ("Pss", "Pss_Anon", "Pss_File", "AnonHugePages", "Swap"):
                    out[k] = int(v.split()[0])
    except OSError:
        pass
    return out


def pswpout():
    with open("/proc/vmstat") as fh:
        for line in fh:
            if line.startswith("pswpout "):
                return int(line.split()[1])
    return 0


class Probe:
    def __init__(self, args):
        self.out = os.path.abspath(args.out)
        self.run = os.path.join(self.out, "run")
        self.data = os.path.join(self.run, "data")
        os.makedirs(self.data, exist_ok=True)
        self.exe = os.path.join(self.run, "clipboardx")
        shutil.copy2(args.exe, self.exe)
        cfg = dict(TEST_HOTKEYS, launch_at_startup=False,
                   blur_behavior="dock_right_capsule" if args.mode == "capsule" else "auto_hide")
        with open(os.path.join(self.data, "config.toml"), "w") as fh:
            for k, v in cfg.items():
                fh.write(f"{k} = {json.dumps(v)}\n")
        self.env = dict(os.environ, CLIPBOARDX_PERF_TRACE=os.path.join(self.out, "trace.tsv"),
                        CLIPBOARDX_SINGLE_PROCESS="1", WAYLAND_DISPLAY="", XDG_SESSION_TYPE="x11")
        self.fh = open(os.path.join(self.out, "events.tsv"), "w")
        self.t0 = time.time()
        self.x = X()
        self.proc = None

    def log(self, *f):
        line = "\t".join(str(v) for v in f)
        print(line, flush=True)
        self.fh.write(line + "\n")
        self.fh.flush()

    def launch(self):
        self.proc = subprocess.Popen([self.exe, "--background", "--data-dir", self.data], env=self.env,
                                     stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)

    def sample(self, label):
        m = smaps(self.proc.pid)
        self.log("mem", round(time.time() - self.t0), label,
                 *(f"{k}_kB={m.get(k, 0)}" for k in ("Pss", "Pss_Anon", "Pss_File", "Swap", "AnonHugePages")))

    def wait_rect(self, timeout=5.0):
        deadline = time.time() + timeout
        while time.time() < deadline:
            rects = self.x.viewable_rects()
            if rects:
                return max(rects, key=lambda r: (r[2] - r[0]) * (r[3] - r[1]))
            time.sleep(0.005)
        return None

    def summon(self, label, region, background):
        t = now_us()
        self.x.send_toggle()
        hit = None
        while now_us() - t < 3_000_000:
            if frame_diff(background, self.x.grab(*region)) > 6:
                hit = now_us()
                break
        self.log("summon", label, t, hit or "", (hit - t) / 1000 if hit else "timeout")

    def hide(self, label, region, background):
        t = now_us()
        self.x.send_toggle()
        hit = None
        while now_us() - t < 3_000_000:
            if frame_diff(background, self.x.grab(*region)) < 3:
                hit = now_us()
                break
        self.log("hide", label, t, (hit - t) / 1000 if hit else "timeout")


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--exe", required=True)
    ap.add_argument("--out", required=True)
    ap.add_argument("--mode", choices=["capsule", "autohide"], default="capsule")
    ap.add_argument("--cycles", type=int, default=20)
    ap.add_argument("--idle", type=int, default=300)
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)
    p = Probe(args)
    swap0 = pswpout()
    p.log("start", args.mode)
    try:
        p.launch()
        time.sleep(10)
        p.sample("boot+10s")
        for i in range(1, 51):
            subprocess.run(["xclip", "-selection", "clipboard"], input=f"probe text {i:03d} lorem ipsum".encode(),
                           check=False)
            time.sleep(0.2)
        time.sleep(5)
        p.sample("after-populate")
        p.x.send_toggle()
        rect = p.wait_rect()
        if rect is None:
            p.x.send_toggle()
            rect = p.wait_rect()
        if rect is None:
            p.log("ABORT", "panel never appeared")
            return
        time.sleep(0.8)
        p.x.send_toggle()
        time.sleep(1.5)
        region = ((rect[0] + rect[2]) // 2 - 24, rect[1] + 36, 48, 48)
        background = p.x.grab(*region)
        p.sample("calibrated")
        for i in range(1, args.cycles + 1):
            p.summon(f"cycle{i}", region, background)
            time.sleep(0.5)
            p.hide(f"cycle{i}", region, background)
            time.sleep(1.5)
        p.sample("after-cycles")
        time.sleep(30)
        p.sample("hidden+30s")
        time.sleep(max(args.idle - 30, 0))
        p.sample(f"idle+{args.idle}s")
        p.summon(f"after-idle-{args.idle}s", region, background)
        time.sleep(0.5)
        p.sample("visible-after-idle")
        p.hide(f"after-idle-{args.idle}s", region, background)
        time.sleep(30)
        p.sample("final-hidden+30s")
    finally:
        if p.proc:
            p.proc.terminate()
            try:
                p.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                p.proc.kill()
        p.log("pswpout_delta_pages", pswpout() - swap0)
        shutil.rmtree(p.run, ignore_errors=True)
        p.log("DONE")


if __name__ == "__main__":
    main()
