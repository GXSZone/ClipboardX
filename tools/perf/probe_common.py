#!/usr/bin/env python3
"""Shared offline seeding, first-frame validation, attempt logging, and counterexample checks
for ClipboardX cross-platform summon/hide performance probes.
"""

from __future__ import annotations

import argparse
import hashlib
import json
import os
import sqlite3
import sys
import time
import uuid
from dataclasses import dataclass
from typing import Iterable, Optional, Sequence, Tuple

try:
    import numpy as _np  # type: ignore[import-not-found]
except ImportError:
    _np = None

RGB = Tuple[int, int, int]

DEFAULT_MARKER_HEX = "#FF00AA"
DEFAULT_FORBIDDEN_HEX = "#FF2200"

ATTEMPTS_HEADER = (
    "attempt_id\tkind\tstatus\treason\tt_send_us\tmap_ms\tvalid_frame_ms\t"
    "input_ready_ms\tlost_toggle\texpected_marker\tobserved_marker\tpage_reads"
)


def parse_hex_rgb(hex_color: str) -> RGB:
    cleaned = hex_color.strip().lstrip("#")
    if len(cleaned) != 6:
        raise ValueError(f"expected 6-digit RGB hex color, got {hex_color!r}")
    return (int(cleaned[0:2], 16), int(cleaned[2:4], 16), int(cleaned[4:6], 16))


def rgb_to_hex(rgb: RGB) -> str:
    return f"#{rgb[0]:02X}{rgb[1]:02X}{rgb[2]:02X}"


def seed_isolated_history_db(
    db_path: str,
    count: int = 50,
    marker_hex: str = DEFAULT_MARKER_HEX,
    search_marker_hex: Optional[str] = None,
) -> int:
    """Populates an already-initialized isolated history.db with synthetic entries.

    The newest entry (row 0 in default sort order) is a color clip with `marker_hex` so
    the panel renders a deterministic visible color swatch without touching the OS clipboard.
    """
    if count < 1:
        raise ValueError("count must be >= 1")
    norm_hex = rgb_to_hex(parse_hex_rgb(marker_hex))
    search_hex = rgb_to_hex(parse_hex_rgb(search_marker_hex)) if search_marker_hex else None
    if search_hex and count < 2:
        raise ValueError("the search marker requires at least two corpus rows")
    now_ms = int(time.time() * 1000)

    conn = sqlite3.connect(db_path, timeout=10)
    try:
        conn.execute("PRAGMA journal_mode = WAL;")
        with conn:
            for idx in range(count):
                # Older synthetic text rows first; newest row (idx == count - 1) is the color anchor.
                ts = now_ms - (count - 1 - idx) * 1000
                is_anchor = idx == count - 1
                is_search_marker = search_hex is not None and idx == count - 2
                if is_anchor or is_search_marker:
                    text = search_hex if is_search_marker else norm_hex
                    subtype = "color"
                    meta_json = json.dumps({"color_hex": text}, separators=(",", ":"))
                    source_app = "ProbeAnchor"
                else:
                    text = f"probe synthetic clip {idx + 1:04d} alpha beta gamma delta"
                    subtype = "plain"
                    meta_json = "{}"
                    source_app = "ProbeCorpus"

                raw_bytes = text.encode("utf-8")
                search_text = "z-cold-probe" if is_search_marker else text
                content_hash = hashlib.sha256(
                    f"probe-seed:{idx}:{text}".encode("utf-8")
                ).hexdigest()
                sync_uuid = str(uuid.uuid5(uuid.NAMESPACE_URL, f"cbx-probe-{idx}-{norm_hex}"))
                hlc = f"{ts:016x}-0000-probe"

                cur = conn.execute(
                    """
                    INSERT OR IGNORE INTO clip_items (
                        content_hash, kind, detected_subtype, detected_lang,
                        preview_text, search_text, pinyin_index, ocr_text, alias,
                        thumb_ref, meta_json, source_app_name, source_app_id,
                        is_pinned, group_id, use_count, byte_size,
                        created_at, updated_at, pin_order, paste_count,
                        last_pasted_at, paste_apps_json, sync_uuid, derived_text,
                        lifecycle_state, deleted_at, hlc_clock
                    ) VALUES (
                        ?, 'text', ?, NULL,
                        ?, ?, '', '', '',
                        NULL, ?, ?, NULL,
                        0, NULL, 1, ?,
                        ?, ?, NULL, 0,
                        NULL, '{}', ?, NULL,
                        'active', NULL, ?
                    )
                    """,
                    (
                        content_hash,
                        subtype,
                        text,
                        search_text,
                        meta_json,
                        source_app,
                        len(raw_bytes),
                        ts,
                        ts,
                        sync_uuid,
                        hlc,
                    ),
                )
                item_id = cur.lastrowid
                if item_id:
                    conn.execute(
                        """
                        INSERT OR IGNORE INTO item_formats (
                            item_id, tier, os_kind, format_name,
                            inline_data, blob_hash, byte_size, sort_order
                        ) VALUES (?, 'canonical', NULL, 'text/plain', ?, NULL, ?, 0)
                        """,
                        (item_id, raw_bytes, len(raw_bytes)),
                    )
        row = conn.execute("SELECT COUNT(*) FROM clip_items WHERE lifecycle_state = 'active'").fetchone()
        return int(row[0]) if row else 0
    finally:
        conn.close()


def frame_mean_diff_bgra(a: bytes, b: bytes, stride_bytes: int = 16) -> float:
    if not a or not b or len(a) != len(b):
        return 255.0
    if _np is not None and stride_bytes >= 4 and stride_bytes % 4 == 0:
        n_pix = len(a) // 4
        step_pix = stride_bytes // 4
        arr_a = _np.frombuffer(a, dtype=_np.uint8, count=n_pix * 4).reshape(n_pix, 4)[::step_pix, :3]
        arr_b = _np.frombuffer(b, dtype=_np.uint8, count=n_pix * 4).reshape(n_pix, 4)[::step_pix, :3]
        if arr_a.size == 0:
            return 0.0
        return float(_np.abs(arr_a.astype(_np.int16) - arr_b.astype(_np.int16)).mean())
    total = 0
    samples = 0
    for i in range(0, len(a), stride_bytes):
        total += abs(a[i] - b[i]) + abs(a[i + 1] - b[i + 1]) + abs(a[i + 2] - b[i + 2])
        samples += 3
    return total / max(samples, 1)


@dataclass(frozen=True)
class FrameCheckResult:
    verdict: str  # "valid" | "no_change" | "blank_or_skeleton_frame" | "stale_or_wrong_frame" | "wrong_first_frame"
    bg_diff: float
    distinct_buckets: int
    expected_hits: int
    forbidden_hits: int
    observed_marker: str


def _pixel_matches_rgb(b: int, g: int, r: int, target: RGB, tol: int) -> bool:
    return abs(r - target[0]) <= tol and abs(g - target[1]) <= tol and abs(b - target[2]) <= tol


def evaluate_frame_bgra(
    bg_buf: bytes,
    frame_buf: bytes,
    expected_rgb: Optional[RGB] = None,
    forbidden_rgb: Optional[RGB] = None,
    bg_diff_threshold: float = 6.0,
    rgb_tolerance: int = 24,
    min_marker_pixels: int = 6,
    min_distinct_buckets: int = 4,
    sample_step_pixels: int = 1,
) -> FrameCheckResult:
    """Validates a captured BGRA frame against background, blank/skeleton screens, and markers."""
    if not frame_buf or len(frame_buf) < 4:
        return FrameCheckResult("no_change", 0.0, 0, 0, 0, "empty")

    bg_diff = frame_mean_diff_bgra(bg_buf, frame_buf) if bg_buf and len(bg_buf) == len(frame_buf) else 255.0
    if bg_diff <= bg_diff_threshold:
        return FrameCheckResult("no_change", bg_diff, 0, 0, 0, "background")

    step_pix = max(sample_step_pixels, 1)
    expected_hits = 0
    forbidden_hits = 0
    if _np is not None:
        n_pix = len(frame_buf) // 4
        pix = _np.frombuffer(frame_buf, dtype=_np.uint8, count=n_pix * 4).reshape(n_pix, 4)[::step_pix]
        b_ch = pix[:, 0].astype(_np.int16)
        g_ch = pix[:, 1].astype(_np.int16)
        r_ch = pix[:, 2].astype(_np.int16)
        bucket_keys = ((r_ch >> 4) << 8) | ((g_ch >> 4) << 4) | (b_ch >> 4)
        distinct_buckets = int(_np.unique(bucket_keys).size)
        if expected_rgb is not None:
            m = (
                (_np.abs(r_ch - expected_rgb[0]) <= rgb_tolerance)
                & (_np.abs(g_ch - expected_rgb[1]) <= rgb_tolerance)
                & (_np.abs(b_ch - expected_rgb[2]) <= rgb_tolerance)
            )
            expected_hits = int(_np.count_nonzero(m))
        if forbidden_rgb is not None:
            m = (
                (_np.abs(r_ch - forbidden_rgb[0]) <= rgb_tolerance)
                & (_np.abs(g_ch - forbidden_rgb[1]) <= rgb_tolerance)
                & (_np.abs(b_ch - forbidden_rgb[2]) <= rgb_tolerance)
            )
            forbidden_hits = int(_np.count_nonzero(m))
    else:
        step = step_pix * 4
        buckets = set()
        # Scan pixels once to measure visual richness and locate deterministic color markers.
        for i in range(0, len(frame_buf) - 3, step):
            b = frame_buf[i]
            g = frame_buf[i + 1]
            r = frame_buf[i + 2]
            if len(buckets) < min_distinct_buckets + 4:
                buckets.add((r >> 4, g >> 4, b >> 4))
            if expected_rgb is not None and _pixel_matches_rgb(b, g, r, expected_rgb, rgb_tolerance):
                expected_hits += 1
            if forbidden_rgb is not None and _pixel_matches_rgb(b, g, r, forbidden_rgb, rgb_tolerance):
                forbidden_hits += 1
        distinct_buckets = len(buckets)

    if forbidden_rgb is not None and forbidden_hits >= min_marker_pixels:
        return FrameCheckResult(
            "stale_or_wrong_frame",
            bg_diff,
            distinct_buckets,
            expected_hits,
            forbidden_hits,
            f"forbidden:{rgb_to_hex(forbidden_rgb)}({forbidden_hits}px)",
        )

    if distinct_buckets < min_distinct_buckets:
        return FrameCheckResult(
            "blank_or_skeleton_frame",
            bg_diff,
            distinct_buckets,
            expected_hits,
            forbidden_hits,
            f"low_variance_buckets={distinct_buckets}",
        )

    if expected_rgb is not None and expected_hits < min_marker_pixels:
        return FrameCheckResult(
            "wrong_first_frame",
            bg_diff,
            distinct_buckets,
            expected_hits,
            forbidden_hits,
            f"missing_expected:{rgb_to_hex(expected_rgb)}({expected_hits}px)",
        )

    marker_desc = (
        f"matched:{rgb_to_hex(expected_rgb)}({expected_hits}px)"
        if expected_rgb is not None
        else f"rich_buckets={distinct_buckets}"
    )
    return FrameCheckResult(
        "valid",
        bg_diff,
        distinct_buckets,
        expected_hits,
        forbidden_hits,
        marker_desc,
    )


@dataclass
class AttemptRecord:
    attempt_id: str
    kind: str
    status: str  # "PASS" | "FAIL"
    reason: str
    t_send_us: int
    map_ms: str
    valid_frame_ms: str
    input_ready_ms: str
    lost_toggle: int
    expected_marker: str
    observed_marker: str
    page_reads: str

    def to_tsv(self) -> str:
        return "\t".join(
            [
                self.attempt_id,
                self.kind,
                self.status,
                self.reason,
                str(self.t_send_us),
                self.map_ms,
                self.valid_frame_ms,
                self.input_ready_ms,
                str(self.lost_toggle),
                self.expected_marker,
                self.observed_marker,
                self.page_reads,
            ]
        )


def format_opt_ms(t_send_us: int, t_hit_us: Optional[int]) -> str:
    if t_hit_us is None:
        return "timeout"
    return f"{(t_hit_us - t_send_us) / 1000.0:.1f}"


def evaluate_summon_attempt(
    attempt_id: str,
    t_send_us: int,
    t_map_us: Optional[int],
    t_valid_frame_us: Optional[int],
    last_frame_check: FrameCheckResult,
    expected_marker: str,
    page_reads: str = "na",
    input_ready_ms: str = "na",
) -> AttemptRecord:
    """Evaluates a single non-retried summon attempt strictly from its original `t_send_us`."""
    if t_map_us is None:
        return AttemptRecord(
            attempt_id=attempt_id,
            kind="summon",
            status="FAIL",
            reason="lost_toggle",
            t_send_us=t_send_us,
            map_ms="timeout",
            valid_frame_ms="timeout",
            input_ready_ms=input_ready_ms,
            lost_toggle=1,
            expected_marker=expected_marker,
            observed_marker=last_frame_check.observed_marker,
            page_reads=page_reads,
        )

    if t_valid_frame_us is None or last_frame_check.verdict != "valid":
        reason = (
            last_frame_check.verdict
            if last_frame_check.verdict != "valid"
            else "wrong_first_frame_timeout"
        )
        return AttemptRecord(
            attempt_id=attempt_id,
            kind="summon",
            status="FAIL",
            reason=reason,
            t_send_us=t_send_us,
            map_ms=format_opt_ms(t_send_us, t_map_us),
            valid_frame_ms=format_opt_ms(t_send_us, t_valid_frame_us),
            input_ready_ms=input_ready_ms,
            lost_toggle=0,
            expected_marker=expected_marker,
            observed_marker=last_frame_check.observed_marker,
            page_reads=page_reads,
        )

    return AttemptRecord(
        attempt_id=attempt_id,
        kind="summon",
        status="PASS",
        reason="ok",
        t_send_us=t_send_us,
        map_ms=format_opt_ms(t_send_us, t_map_us),
        valid_frame_ms=format_opt_ms(t_send_us, t_valid_frame_us),
        input_ready_ms=input_ready_ms,
        lost_toggle=0,
        expected_marker=expected_marker,
        observed_marker=last_frame_check.observed_marker,
        page_reads=page_reads,
    )


class AttemptLog:
    """Writes every raw attempt to `attempts.tsv` without dropping failures or timeouts."""

    def __init__(self, path: str):
        self.path = path
        self.records: list[AttemptRecord] = []
        self._fh = open(path, "w", encoding="utf-8")
        self._fh.write(ATTEMPTS_HEADER + "\n")
        self._fh.flush()

    def record(self, rec: AttemptRecord) -> None:
        self.records.append(rec)
        self._fh.write(rec.to_tsv() + "\n")
        self._fh.flush()

    @property
    def failed_count(self) -> int:
        return sum(1 for r in self.records if r.status != "PASS")

    @property
    def passed_count(self) -> int:
        return sum(1 for r in self.records if r.status == "PASS")

    def close(self) -> None:
        self._fh.close()


def _make_solid_bgra(rgb: RGB, pixels: int = 64 * 64) -> bytes:
    return bytes([rgb[2], rgb[1], rgb[0], 0xFF] * pixels)


def _make_rich_panel_bgra(marker_rgb: Optional[RGB], w: int = 64, h: int = 64) -> bytes:
    buf = bytearray(w * h * 4)
    for y in range(h):
        for x in range(w):
            idx = (y * w + x) * 4
            if marker_rgb is not None and 4 <= x < 16 and 4 <= y < 16:
                r, g, b = marker_rgb
            elif y % 8 == 0:
                r, g, b = (45, 52, 64)
            elif (x + y) % 5 == 0:
                r, g, b = (220, 224, 232)
            elif x < 24:
                r, g, b = (30, 34, 42)
            else:
                r, g, b = (18, 22, 28)
            buf[idx] = b
            buf[idx + 1] = g
            buf[idx + 2] = r
            buf[idx + 3] = 0xFF
    return bytes(buf)


def run_counterexample_self_test() -> int:
    """Runs mandatory B02 anti-false-pass counterexamples:
    1. One lost toggle -> must be marked FAIL(lost_toggle), never retried or reset.
    2. Blank white, skeleton placeholder, forbidden stale secret row, and missing-marker frames
       -> all must be marked FAIL.
    3. Valid rich panel with expected marker -> must be marked PASS.
    Returns 0 iff all assertions hold; returns 1 otherwise.
    """
    expected = parse_hex_rgb(DEFAULT_MARKER_HEX)
    forbidden = parse_hex_rgb(DEFAULT_FORBIDDEN_HEX)
    bg = _make_solid_bgra((0x7F, 0x7F, 0x7F))
    t0 = 1_000_000_000

    # Counterexample 1: lost toggle (never mapped, never rendered)
    ce_lost = evaluate_summon_attempt(
        attempt_id="ce_lost_toggle",
        t_send_us=t0,
        t_map_us=None,
        t_valid_frame_us=None,
        last_frame_check=FrameCheckResult("no_change", 0.0, 0, 0, 0, "background"),
        expected_marker=DEFAULT_MARKER_HEX,
    )
    print(f"CE1_LOST_TOGGLE\tstatus={ce_lost.status}\treason={ce_lost.reason}\tlost={ce_lost.lost_toggle}")

    # Counterexample 2a: pure white blank frame
    blank_res = evaluate_frame_bgra(bg, _make_solid_bgra((0xFF, 0xFF, 0xFF)), expected, forbidden)
    ce_blank = evaluate_summon_attempt("ce_blank_white", t0, t0 + 12_000, None, blank_res, DEFAULT_MARKER_HEX)
    print(f"CE2A_BLANK_WHITE\tstatus={ce_blank.status}\treason={ce_blank.reason}\tobserved={ce_blank.observed_marker}")

    # Counterexample 2b: two-tone low-variance skeleton frame
    skel = bytearray(_make_solid_bgra((0x24, 0x26, 0x2B)))
    for i in range(0, len(skel) // 4, 4):
        skel[i : i + 4] = bytes([0x38, 0x35, 0x32, 0xFF])
    skel_res = evaluate_frame_bgra(bg, bytes(skel), expected, forbidden)
    ce_skel = evaluate_summon_attempt("ce_skeleton", t0, t0 + 14_000, None, skel_res, DEFAULT_MARKER_HEX)
    print(f"CE2B_SKELETON\tstatus={ce_skel.status}\treason={ce_skel.reason}\tobserved={ce_skel.observed_marker}")

    # Counterexample 2c: stale/deleted secret row carrying forbidden marker
    stale_frame = _make_rich_panel_bgra(forbidden)
    stale_res = evaluate_frame_bgra(bg, stale_frame, expected, forbidden)
    ce_stale = evaluate_summon_attempt("ce_stale_secret", t0, t0 + 15_000, None, stale_res, DEFAULT_MARKER_HEX)
    print(f"CE2C_STALE_SECRET\tstatus={ce_stale.status}\treason={ce_stale.reason}\tobserved={ce_stale.observed_marker}")

    # Counterexample 2d: rich panel missing the expected top-row marker
    wrong_frame = _make_rich_panel_bgra((0x00, 0xCC, 0x66))
    wrong_res = evaluate_frame_bgra(bg, wrong_frame, expected, forbidden)
    ce_wrong = evaluate_summon_attempt("ce_wrong_row", t0, t0 + 16_000, None, wrong_res, DEFAULT_MARKER_HEX)
    print(f"CE2D_WRONG_ROW\tstatus={ce_wrong.status}\treason={ce_wrong.reason}\tobserved={ce_wrong.observed_marker}")

    # Positive control: rich panel containing the expected top-row marker
    good_frame = _make_rich_panel_bgra(expected)
    good_res = evaluate_frame_bgra(bg, good_frame, expected, forbidden)
    pos = evaluate_summon_attempt("pos_valid_frame", t0, t0 + 15_000, t0 + 42_000, good_res, DEFAULT_MARKER_HEX)
    print(f"POS_VALID_FRAME\tstatus={pos.status}\treason={pos.reason}\tvalid_ms={pos.valid_frame_ms}\tobserved={pos.observed_marker}")
    recovered = evaluate_summon_attempt("wrong_then_valid", t0, t0 + 16_000, t0 + 42_000, wrong_res, DEFAULT_MARKER_HEX)
    print(f"CE_WRONG_THEN_VALID\tstatus={recovered.status}\tvalid_ms={recovered.valid_frame_ms}")
    unmapped = evaluate_summon_attempt("unmapped_marker", t0, None, t0 + 42_000, good_res, DEFAULT_MARKER_HEX)
    print(f"CE_UNMAPPED_MARKER\tstatus={unmapped.status}\treason={unmapped.reason}")

    ok = (
        ce_lost.status == "FAIL"
        and ce_lost.reason == "lost_toggle"
        and ce_lost.lost_toggle == 1
        and ce_blank.status == "FAIL"
        and ce_blank.reason == "blank_or_skeleton_frame"
        and ce_skel.status == "FAIL"
        and ce_skel.reason == "blank_or_skeleton_frame"
        and ce_stale.status == "FAIL"
        and ce_stale.reason == "stale_or_wrong_frame"
        and ce_wrong.status == "FAIL"
        and ce_wrong.reason == "wrong_first_frame"
        and pos.status == "PASS"
        and pos.valid_frame_ms == "42.0"
        and recovered.status == "FAIL"
        and recovered.valid_frame_ms == "42.0"
        and unmapped.status == "FAIL"
    )
    print(f"SELF_TEST_VERDICT={'PASS' if ok else 'FAIL'}")
    return 0 if ok else 1


def _cli() -> int:
    ap = argparse.ArgumentParser(description="Shared ClipboardX performance probe utilities")
    ap.add_argument("--self-test-counterexamples", action="store_true")
    ap.add_argument("--seed-db", help="Path to an initialized isolated history.db to seed offline")
    ap.add_argument("--count", type=int, default=50)
    ap.add_argument("--marker-hex", default=DEFAULT_MARKER_HEX)
    args = ap.parse_args()

    if args.self_test_counterexamples:
        return run_counterexample_self_test()
    if args.seed_db:
        total = seed_isolated_history_db(args.seed_db, count=args.count, marker_hex=args.marker_hex)
        print(f"seeded_rows={total}\tmarker={args.marker_hex}")
        return 0
    ap.print_help()
    return 2


if __name__ == "__main__":
    sys.exit(_cli())
