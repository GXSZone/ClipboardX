#!/usr/bin/env python3
"""Summon/hide latency and memory probe for an isolated ClipboardX instance on Linux X11.

Run inside the sandbox image with a dedicated X server (e.g. `Xvfb :99`) and D-Bus session:

    dbus-run-session -- python3 tools/perf/linux/summon_probe.py \
        --exe target/release/clipboardx --out /tmp/cbx-perf [--mode capsule|autohide]
    python3 tools/perf/linux/summon_probe.py --self-test-counterexamples

Design invariants:
- Seeds the isolated SQLite database offline (no X11 clipboard writes).
- Zero silent retries and zero clock resets: lost toggles, timeouts, blank/skeleton screens,
  or missing/forbidden first-frame markers are logged as FAIL in `attempts.tsv` and exit non-zero.
- Samples per-process `smaps_rollup` and `/proc/<pid>/stat` major/minor page faults (`majflt`).
"""

from __future__ import annotations

import argparse
import ctypes as C
import json
import os
import shutil
import subprocess
import sys
import time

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

Window = C.c_ulong

TEST_HOTKEYS = {
    "toggle_hotkey": "Ctrl+Alt+Shift+F9",
    "compact_hotkey": "Ctrl+Alt+Shift+F10",
    "pause_hotkey": "Ctrl+Alt+Shift+F11",
    "queue_paste_hotkey": "Ctrl+Alt+Shift+F12",
}
TOGGLE_KEYSYMS = ["Control_L", "Alt_L", "Shift_L", "F9"]


class XImage(C.Structure):
    _fields_ = [
        ("width", C.c_int),
        ("height", C.c_int),
        ("xoffset", C.c_int),
        ("format", C.c_int),
        ("data", C.POINTER(C.c_ubyte)),
        ("byte_order", C.c_int),
        ("bitmap_unit", C.c_int),
        ("bitmap_bit_order", C.c_int),
        ("bitmap_pad", C.c_int),
        ("depth", C.c_int),
        ("bytes_per_line", C.c_int),
        ("bits_per_pixel", C.c_int),
    ]


class XWindowAttributes(C.Structure):
    _fields_ = [
        ("x", C.c_int),
        ("y", C.c_int),
        ("width", C.c_int),
        ("height", C.c_int),
        ("border_width", C.c_int),
        ("depth", C.c_int),
        ("visual", C.c_void_p),
        ("root", Window),
        ("class_", C.c_int),
        ("bit_gravity", C.c_int),
        ("win_gravity", C.c_int),
        ("backing_store", C.c_int),
        ("backing_planes", C.c_ulong),
        ("backing_pixel", C.c_ulong),
        ("save_under", C.c_int),
        ("colormap", C.c_ulong),
        ("map_installed", C.c_int),
        ("map_state", C.c_int),
        ("all_event_masks", C.c_long),
        ("your_event_mask", C.c_long),
        ("do_not_propagate_mask", C.c_long),
        ("override_redirect", C.c_int),
        ("screen", C.c_void_p),
    ]


def now_us() -> int:
    return time.perf_counter_ns() // 1000


class X:
    def __init__(self):
        self.x11 = C.CDLL("libX11.so.6")
        self.xtst = C.CDLL("libXtst.so.6")
        self.x11.XOpenDisplay.restype = C.c_void_p
        self.x11.XOpenDisplay.argtypes = [C.c_char_p]
        self.x11.XDefaultRootWindow.restype = Window
        self.x11.XDefaultRootWindow.argtypes = [C.c_void_p]
        self.x11.XGetImage.restype = C.POINTER(XImage)
        self.x11.XGetImage.argtypes = [
            C.c_void_p,
            Window,
            C.c_int,
            C.c_int,
            C.c_uint,
            C.c_uint,
            C.c_ulong,
            C.c_int,
        ]
        self.x11.XFree.argtypes = [C.c_void_p]
        self.x11.XQueryTree.argtypes = [
            C.c_void_p,
            Window,
            C.POINTER(Window),
            C.POINTER(Window),
            C.POINTER(C.POINTER(Window)),
            C.POINTER(C.c_uint),
        ]
        self.x11.XGetWindowAttributes.argtypes = [C.c_void_p, Window, C.POINTER(XWindowAttributes)]
        self.x11.XInternAtom.argtypes = [C.c_void_p, C.c_char_p, C.c_int]
        self.x11.XInternAtom.restype = C.c_ulong
        self.x11.XGetWindowProperty.argtypes = [
            C.c_void_p, Window, C.c_ulong, C.c_long, C.c_long, C.c_int, C.c_ulong,
            C.POINTER(C.c_ulong), C.POINTER(C.c_int), C.POINTER(C.c_ulong),
            C.POINTER(C.c_ulong), C.POINTER(C.c_void_p),
        ]
        self.x11.XTranslateCoordinates.argtypes = [
            C.c_void_p, Window, Window, C.c_int, C.c_int,
            C.POINTER(C.c_int), C.POINTER(C.c_int), C.POINTER(Window),
        ]
        self.x11.XStringToKeysym.restype = C.c_ulong
        self.x11.XStringToKeysym.argtypes = [C.c_char_p]
        self.x11.XKeysymToKeycode.restype = C.c_ubyte
        self.x11.XKeysymToKeycode.argtypes = [C.c_void_p, C.c_ulong]
        self.x11.XFlush.argtypes = [C.c_void_p]
        self.xtst.XTestFakeKeyEvent.argtypes = [C.c_void_p, C.c_uint, C.c_int, C.c_ulong]
        self._err = C.CFUNCTYPE(C.c_int, C.c_void_p, C.c_void_p)(lambda d, e: 0)
        self.x11.XSetErrorHandler(self._err)

        self.dpy = self.x11.XOpenDisplay(os.environ.get("DISPLAY", ":99").encode())
        if not self.dpy:
            raise SystemExit("cannot open X display")
        self.root = self.x11.XDefaultRootWindow(self.dpy)
        self.pid_atom = self.x11.XInternAtom(self.dpy, b"_NET_WM_PID", 0)
        self.client_list_atom = self.x11.XInternAtom(self.dpy, b"_NET_CLIENT_LIST", 0)
        self.toggle = [
            self.x11.XKeysymToKeycode(self.dpy, self.x11.XStringToKeysym(k.encode()))
            for k in TOGGLE_KEYSYMS
        ]

    def send_toggle(self) -> None:
        for kc in self.toggle:
            self.xtst.XTestFakeKeyEvent(self.dpy, kc, 1, 0)
        for kc in reversed(self.toggle):
            self.xtst.XTestFakeKeyEvent(self.dpy, kc, 0, 0)
        self.x11.XFlush(self.dpy)

    def grab(self, x: int, y: int, w: int, h: int) -> bytes:
        img = self.x11.XGetImage(self.dpy, self.root, x, y, w, h, 0xFFFFFFFF, 2)
        if not img:
            return b""
        n = img.contents.bytes_per_line * img.contents.height
        data = C.string_at(img.contents.data, n)
        self.x11.XFree(img.contents.data)
        self.x11.XFree(img)
        return data

    def property_values(self, window: int, atom: int, kind: int, limit: int) -> list[int]:
        actual_type, count, remaining = C.c_ulong(), C.c_ulong(), C.c_ulong()
        data_format, data = C.c_int(), C.c_void_p()
        status = self.x11.XGetWindowProperty(
            self.dpy, window, atom, 0, limit, 0, kind,
            C.byref(actual_type), C.byref(data_format), C.byref(count),
            C.byref(remaining), C.byref(data),
        )
        if not data:
            return []
        try:
            if status or actual_type.value != kind or data_format.value != 32:
                return []
            return C.cast(data, C.POINTER(C.c_ulong))[:count.value]
        finally:
            self.x11.XFree(data)

    def client_windows(self) -> list[int]:
        windows = self.property_values(self.root, self.client_list_atom, 33, 4096)
        if windows:
            return windows
        r, p, n = Window(), Window(), C.c_uint()
        kids = C.POINTER(Window)()
        if not self.x11.XQueryTree(self.dpy, self.root, C.byref(r), C.byref(p), C.byref(kids), C.byref(n)) or not kids:
            return []
        try:
            return kids[:n.value]
        finally:
            self.x11.XFree(kids)

    def viewable_rects(self, pid: int, min_w: int = 200, min_h: int = 100) -> list[tuple[int, int, int, int]]:
        out = []
        for window in self.client_windows():
            a = XWindowAttributes()
            if (
                self.x11.XGetWindowAttributes(self.dpy, window, C.byref(a))
                and a.map_state == 2
                and a.width > min_w
                and a.height > min_h
                and self.property_values(window, self.pid_atom, 6, 1) == [pid]
            ):
                x, y, child = C.c_int(), C.c_int(), Window()
                if self.x11.XTranslateCoordinates(self.dpy, window, self.root, 0, 0, C.byref(x), C.byref(y), C.byref(child)):
                    out.append((x.value, y.value, x.value + a.width, y.value + a.height))
        return out


def smaps(pid: int) -> dict[str, int]:
    out: dict[str, int] = {}
    try:
        with open(f"/proc/{pid}/smaps_rollup", encoding="utf-8") as fh:
            for line in fh:
                k, _, v = line.partition(":")
                if k in ("Pss", "Pss_Anon", "Pss_File", "AnonHugePages", "Swap"):
                    out[k] = int(v.split()[0])
    except OSError:
        pass
    return out


def proc_faults(pid: int) -> tuple[int, int]:
    """Returns per-process `(minflt, majflt)` from `/proc/<pid>/stat`."""
    try:
        with open(f"/proc/{pid}/stat", encoding="utf-8") as fh:
            raw = fh.read()
        after_comm = raw.rsplit(")", 1)[1].split()
        # Field 10 (minflt) and 12 (majflt) are indices 7 and 9 after `comm`.
        return int(after_comm[7]), int(after_comm[9])
    except (OSError, IndexError, ValueError):
        return 0, 0


def pswpout() -> int:
    try:
        with open("/proc/vmstat", encoding="utf-8") as fh:
            for line in fh:
                if line.startswith("pswpout "):
                    return int(line.split()[1])
    except OSError:
        pass
    return 0


class Probe:
    def __init__(self, args):
        self.args = args
        self.out = os.path.abspath(args.out)
        self.run = os.path.join(self.out, "run")
        self.data = os.path.join(self.run, "data")
        os.makedirs(self.data, exist_ok=True)
        self.exe = os.path.join(self.run, "clipboardx")
        shutil.copy2(args.exe, self.exe)

        self.expected_hex = args.marker_hex
        self.expected_rgb = parse_hex_rgb(args.marker_hex)
        self.forbidden_rgb = parse_hex_rgb(args.forbidden_hex) if args.forbidden_hex else None

        cfg = dict(
            TEST_HOTKEYS,
            launch_at_startup=False,
            blur_behavior="dock_right_capsule" if args.mode == "capsule" else "auto_hide",
        )
        with open(os.path.join(self.data, "config.toml"), "w", encoding="utf-8") as fh:
            for k, v in cfg.items():
                fh.write(f"{k} = {json.dumps(v)}\n")

        self.env = dict(
            os.environ,
            CLIPBOARDX_PERF_TRACE=os.path.join(self.out, "trace.tsv"),
            WAYLAND_DISPLAY="",
            XDG_SESSION_TYPE="x11",
        )
        self.fh = open(os.path.join(self.out, "events.tsv"), "w", encoding="utf-8")
        self.attempts = AttemptLog(os.path.join(self.out, "attempts.tsv"))
        self.t0 = time.time()
        self.x = X()
        self.proc = None

    def log(self, *f) -> None:
        line = "\t".join(str(v) for v in f)
        print(line, flush=True)
        self.fh.write(line + "\n")
        self.fh.flush()

    def seed_offline_corpus(self) -> int:
        res = subprocess.run(
            [self.exe, "--smoke-test", "--data-dir", self.data],
            env=self.env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
        )
        if res.returncode != 0:
            raise RuntimeError(f"schema bootstrap via --smoke-test failed with code {res.returncode}")
        return seed_isolated_history_db(
            os.path.join(self.data, "history.db"),
            count=self.args.corpus_count,
            marker_hex=self.expected_hex,
        )

    def launch(self) -> None:
        self.proc = subprocess.Popen(
            [self.exe, "--background", "--data-dir", self.data],
            env=self.env,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )

    def sample(self, label: str) -> None:
        m = smaps(self.proc.pid)
        minflt, majflt = proc_faults(self.proc.pid)
        self.log(
            "mem",
            round(time.time() - self.t0),
            label,
            *(f"{k}_kB={m.get(k, 0)}" for k in ("Pss", "Pss_Anon", "Pss_File", "Swap", "AnonHugePages")),
            f"minflt={minflt}",
            f"majflt={majflt}",
        )

    def wait_rect(self, timeout: float = 3.0) -> tuple[int, int, int, int] | None:
        deadline = time.time() + timeout
        while time.time() < deadline:
            rects = self.x.viewable_rects(self.proc.pid)
            if rects:
                return max(rects, key=lambda r: (r[2] - r[0]) * (r[3] - r[1]))
            time.sleep(0.005)
        return None

    def summon(self, label: str, region: tuple[int, int, int, int], background: bytes) -> None:
        _, maj0 = proc_faults(self.proc.pid)
        t_send = now_us()
        t_map = None
        t_valid = None
        first_drawn = None
        last_check = FrameCheckResult("no_change", 0.0, 0, 0, 0, "background")
        deadline_us = t_send + int(self.args.timeout_ms * 1000)

        self.x.send_toggle()
        while now_us() < deadline_us and t_valid is None:
            rects = self.x.viewable_rects(self.proc.pid)
            if any(rect[:2] == region[:2] for rect in rects):
                mapped_at = now_us()
                if mapped_at > deadline_us:
                    break
                if t_map is None:
                    t_map = mapped_at
                capture_started = now_us()
                frame = self.x.grab(*region)
                t_frame = now_us()
                check = evaluate_frame_bgra(
                    background,
                    frame,
                    expected_rgb=self.expected_rgb,
                    forbidden_rgb=self.forbidden_rgb,
                    sample_step_pixels=2,
                )
                last_check = check
                self.log(
                    "frame", label, f"capture_start_us={capture_started}",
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

        _, maj1 = proc_faults(self.proc.pid)
        rec = evaluate_summon_attempt(
            attempt_id=label,
            t_send_us=t_send,
            t_map_us=t_map,
            t_valid_frame_us=t_valid,
            last_frame_check=first_drawn or last_check,
            expected_marker=self.expected_hex,
            page_reads=str(max(0, maj1 - maj0)),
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
            f"majflt_delta={rec.page_reads}",
            f"window_mapped_us={t_map}",
            f"valid_frame_us={t_valid}",
        )

    def hide(self, label: str, region: tuple[int, int, int, int], background: bytes) -> None:
        t_send = now_us()
        t_unmap = None
        t_pix = None
        timeout_us = int(self.args.timeout_ms * 1000)

        self.x.send_toggle()
        while now_us() - t_send < timeout_us and (t_unmap is None or t_pix is None):
            if t_unmap is None and not self.x.viewable_rects(self.proc.pid):
                t_unmap = now_us()
            if t_pix is None:
                frame = self.x.grab(*region)
                captured_at = now_us()
                if frame and captured_at - t_send <= timeout_us and frame_mean_diff_bgra(background, frame) < 3.0:
                    t_pix = captured_at

        ok = t_unmap is not None and t_unmap - t_send <= timeout_us and t_pix is not None
        rec = AttemptRecord(
            attempt_id=label,
            kind="hide",
            status="PASS" if ok else "FAIL",
            reason="unmapped_only_target_receipt_unmeasured" if ok else "hide_timeout",
            t_send_us=t_send,
            map_ms=format_opt_ms(t_send, t_unmap),
            valid_frame_ms=format_opt_ms(t_send, t_pix),
            input_ready_ms="na",
            lost_toggle=0 if t_unmap is not None else 1,
            expected_marker="background",
            observed_marker="restored" if t_pix is not None else "timeout",
            page_reads="na",
        )
        self.attempts.record(rec)
        self.log(
            "hide",
            label,
            f"status={rec.status}",
            f"unmap_ms={rec.map_ms}",
            f"pixels_restored_ms={rec.valid_frame_ms}",
        )


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument("--self-test-counterexamples", action="store_true")
    ap.add_argument("--exe")
    ap.add_argument("--out")
    ap.add_argument("--mode", choices=["capsule", "autohide"], default="capsule")
    ap.add_argument("--cycles", type=int, default=20)
    ap.add_argument("--idle", type=int, default=300)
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
    p = Probe(args)
    swap0 = pswpout()
    aborted = False
    try:
        seeded = p.seed_offline_corpus()
        p.log("start", args.mode, f"seeded_rows={seeded}", f"marker={args.marker_hex}")
        p.launch()
        time.sleep(6)
        p.sample("boot+6s")

        # Single non-retried calibration summon.
        p.x.send_toggle()
        rect = p.wait_rect(timeout=3.0)
        if rect is None:
            p.log("ABORT", "calibration_lost_toggle")
            aborted = True
            return 1
        time.sleep(0.6)
        region = (rect[0], rect[1], rect[2] - rect[0], min(rect[3] - rect[1], 320))
        shown = p.x.grab(*region)
        p.x.send_toggle()
        time.sleep(1.0)
        background = p.x.grab(*region)
        check = evaluate_frame_bgra(
            background,
            shown,
            expected_rgb=p.expected_rgb,
            forbidden_rgb=p.forbidden_rgb,
            sample_step_pixels=2,
        )
        p.log("calibrate", "region", region, f"verdict={check.verdict}", f"observed={check.observed_marker}")
        if check.verdict != "valid":
            p.log("ABORT", f"calibration_invalid_first_frame:{check.verdict}")
            aborted = True
            return 1

        p.sample("calibrated")
        for i in range(1, args.cycles + 1):
            p.summon(f"cycle{i}", region, background)
            time.sleep(0.4)
            p.hide(f"cycle{i}", region, background)
            time.sleep(1.0)
        p.sample("after-cycles")

        if args.idle > 0:
            time.sleep(min(30, args.idle))
            p.sample("hidden+30s")
            if args.idle > 30:
                time.sleep(args.idle - 30)
                p.sample(f"idle+{args.idle}s")
            p.summon(f"after-idle-{args.idle}s", region, background)
            time.sleep(0.4)
            p.sample("visible-after-idle")
            p.hide(f"after-idle-{args.idle}s", region, background)
            time.sleep(10)
            p.sample("final-hidden+10s")
    finally:
        if p.proc:
            p.proc.terminate()
            try:
                p.proc.wait(timeout=10)
            except subprocess.TimeoutExpired:
                p.proc.kill()
        p.log("pswpout_delta_pages", pswpout() - swap0)
        p.log(
            "SUMMARY",
            f"passed={p.attempts.passed_count}",
            f"failed={p.attempts.failed_count}",
            f"aborted={aborted}",
        )
        shutil.rmtree(p.run, ignore_errors=True)
        p.attempts.close()
        p.fh.close()

    return 1 if (aborted or p.attempts.failed_count > 0) else 0


if __name__ == "__main__":
    sys.exit(main())
