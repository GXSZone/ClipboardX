//! Pure-safe synchronization and lifecycle primitives (`UuidV7`, `HlcTimestamp`, `HlcClock`,
//! `ClipLifecycleState`, and `SyncOpKind`) underpinning conflict-free E2EE cross-device sync.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

static UUID_V7_STATE: AtomicU64 = AtomicU64::new(0);
static DEFAULT_NODE_FINGERPRINT: AtomicU64 = AtomicU64::new(0);

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in bytes {
        hash ^= u64::from(b);
        hash = hash.wrapping_mul(0x0100_0000_01B3);
    }
    hash
}

/// Process-stable 32-bit node identifier derived without disk I/O or unsafe code.
pub fn local_hlc_node_id() -> u32 {
    let cached = DEFAULT_NODE_FINGERPRINT.load(Ordering::Relaxed);
    if cached != 0 {
        return cached as u32;
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x517C_C1B7_2722_0A95);
    let pid = u64::from(std::process::id());
    let mixed = splitmix64(nanos ^ pid.rotate_left(17));
    let non_zero = (mixed as u32).max(1);
    let _ = DEFAULT_NODE_FINGERPRINT.compare_exchange(
        0,
        u64::from(non_zero),
        Ordering::Relaxed,
        Ordering::Relaxed,
    );
    DEFAULT_NODE_FINGERPRINT.load(Ordering::Relaxed) as u32
}

/// RFC 9562 time-ordered 128-bit `UUIDv7` identifier with sub-millisecond monotonic sequencing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct UuidV7([u8; 16]);

impl UuidV7 {
    /// Generates a new monotonic RFC 9562 `UUIDv7` anchored at `now_ms` (Unix epoch milliseconds).
    pub fn generate(now_ms: i64) -> Self {
        let clamped_ms = (now_ms.max(0) as u64) & 0x0000_FFFF_FFFF_FFFF;

        // Pack (48-bit last_ms << 16) | 12-bit seq in a single AtomicU64 for lock-free monotonicity.
        let (effective_ms, seq12, step_seed) = loop {
            let prev = UUID_V7_STATE.load(Ordering::Relaxed);
            let prev_ms = prev >> 16;
            let prev_seq = (prev & 0x0FFF) as u16;

            let (next_ms, next_seq) = if clamped_ms > prev_ms {
                (clamped_ms, 0u16)
            } else if prev_seq < 0x0FFF {
                (prev_ms, prev_seq + 1)
            } else {
                // Overflowed 4,096 IDs within a single millisecond: advance logical ms by 1.
                ((prev_ms + 1) & 0x0000_FFFF_FFFF_FFFF, 0u16)
            };

            let next_packed = (next_ms << 16) | u64::from(next_seq);
            if UUID_V7_STATE
                .compare_exchange_weak(prev, next_packed, Ordering::AcqRel, Ordering::Relaxed)
                .is_ok()
            {
                break (next_ms, next_seq, next_packed);
            }
        };

        let sys_nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0);
        let entropy = splitmix64(
            sys_nanos ^ step_seed.rotate_left(21) ^ u64::from(local_hlc_node_id()).rotate_left(37),
        );

        Self::from_parts(effective_ms, seq12, entropy)
    }

    /// Deterministically derives a valid RFC 9562 `UUIDv7` for migrating legacy rows that lacked `sync_uuid`.
    pub fn deterministic_from_legacy_row(
        created_at_ms: i64,
        legacy_id: i64,
        content_hash: &str,
    ) -> Self {
        let ts48 = (created_at_ms.max(0) as u64) & 0x0000_FFFF_FFFF_FFFF;
        let seed = fnv1a64(content_hash.as_bytes()) ^ (legacy_id as u64).rotate_left(19);
        let mixed = splitmix64(seed);
        let seq12 = ((mixed >> 52) as u16) & 0x0FFF;
        Self::from_parts(ts48, seq12, mixed)
    }

    const fn from_parts(ts48_ms: u64, seq12: u16, rand62: u64) -> Self {
        let mut b = [0u8; 16];
        b[0] = ((ts48_ms >> 40) & 0xFF) as u8;
        b[1] = ((ts48_ms >> 32) & 0xFF) as u8;
        b[2] = ((ts48_ms >> 24) & 0xFF) as u8;
        b[3] = ((ts48_ms >> 16) & 0xFF) as u8;
        b[4] = ((ts48_ms >> 8) & 0xFF) as u8;
        b[5] = (ts48_ms & 0xFF) as u8;

        // Version 7 (0b0111) + upper 4 bits of 12-bit monotonic sequence.
        b[6] = 0x70 | (((seq12 >> 8) as u8) & 0x0F);
        b[7] = (seq12 & 0xFF) as u8;

        // Variant RFC 4122/9562 (0b10) + 62 bits of entropy.
        b[8] = 0x80 | (((rand62 >> 56) as u8) & 0x3F);
        b[9] = ((rand62 >> 48) & 0xFF) as u8;
        b[10] = ((rand62 >> 40) & 0xFF) as u8;
        b[11] = ((rand62 >> 32) & 0xFF) as u8;
        b[12] = ((rand62 >> 24) & 0xFF) as u8;
        b[13] = ((rand62 >> 16) & 0xFF) as u8;
        b[14] = ((rand62 >> 8) & 0xFF) as u8;
        b[15] = (rand62 & 0xFF) as u8;
        Self(b)
    }

    pub const fn as_bytes(&self) -> &[u8; 16] {
        &self.0
    }

    /// Extracts the embedded 48-bit Unix millisecond timestamp.
    pub const fn timestamp_ms(&self) -> u64 {
        ((self.0[0] as u64) << 40)
            | ((self.0[1] as u64) << 32)
            | ((self.0[2] as u64) << 24)
            | ((self.0[3] as u64) << 16)
            | ((self.0[4] as u64) << 8)
            | (self.0[5] as u64)
    }

    /// Parses a canonical 36-character hyphenated UUIDv7 string (`8-4-4-4-12`).
    pub fn parse(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.len() != 36 {
            return None;
        }
        let bytes = s.as_bytes();
        if bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-' {
            return None;
        }
        let mut out = [0u8; 16];
        let hex_offsets = [0, 2, 4, 6, 9, 11, 14, 16, 19, 21, 24, 26, 28, 30, 32, 34];
        for (idx, &pos) in hex_offsets.iter().enumerate() {
            let hi = decode_hex_nibble(bytes[pos])?;
            let lo = decode_hex_nibble(bytes[pos + 1])?;
            out[idx] = (hi << 4) | lo;
        }
        // Verify version == 7 and RFC 9562 variant == 0b10.
        if (out[6] >> 4) != 0x07 || (out[8] >> 6) != 0b10 {
            return None;
        }
        Some(Self(out))
    }
}

const fn decode_hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

impl fmt::Display for UuidV7 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut buf = [0u8; 36];
        let hex_offsets = [0, 2, 4, 6, 9, 11, 14, 16, 19, 21, 24, 26, 28, 30, 32, 34];
        buf[8] = b'-';
        buf[13] = b'-';
        buf[18] = b'-';
        buf[23] = b'-';
        for (idx, &pos) in hex_offsets.iter().enumerate() {
            let byte = self.0[idx];
            buf[pos] = HEX[(byte >> 4) as usize];
            buf[pos + 1] = HEX[(byte & 0x0F) as usize];
        }
        let s = std::str::from_utf8(&buf).unwrap_or_default();
        f.write_str(s)
    }
}

/// Lexicographically ordered Hybrid Logical Clock timestamp (`"{wall_ms:012x}-{logical:04x}-{node:08x}"`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct HlcTimestamp {
    pub wall_ms: u64,
    pub logical: u16,
    pub node_id: u32,
}

impl HlcTimestamp {
    pub const ZERO: Self = Self {
        wall_ms: 0,
        logical: 0,
        node_id: 0,
    };

    pub const fn new(wall_ms: u64, logical: u16, node_id: u32) -> Self {
        Self {
            wall_ms: wall_ms & 0x0000_FFFF_FFFF_FFFF,
            logical,
            node_id,
        }
    }

    pub fn initial_for_wall_ms(wall_ms: i64) -> Self {
        Self::new(wall_ms.max(0) as u64, 0, local_hlc_node_id())
    }

    /// Formats into a fixed-width 26-character lowercase hex string whose byte-wise SQLite `TEXT`
    /// ordering matches `(wall_ms, logical, node_id)` tuple ordering identically.
    pub fn encode_sortable(self) -> String {
        format!(
            "{:012x}-{:04x}-{:08x}",
            self.wall_ms & 0x0000_FFFF_FFFF_FFFF,
            self.logical,
            self.node_id
        )
    }

    /// Parses a fixed-width 26-character encoded HLC string back into an [`HlcTimestamp`].
    pub fn parse_sortable(raw: &str) -> Option<Self> {
        let s = raw.trim();
        if s.len() != 26 {
            return None;
        }
        let bytes = s.as_bytes();
        if bytes[12] != b'-' || bytes[17] != b'-' {
            return None;
        }
        let wall_ms = u64::from_str_radix(&s[0..12], 16).ok()?;
        let logical = u16::from_str_radix(&s[13..17], 16).ok()?;
        let node_id = u32::from_str_radix(&s[18..26], 16).ok()?;
        Some(Self {
            wall_ms,
            logical,
            node_id,
        })
    }
}

impl fmt::Display for HlcTimestamp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{:012x}-{:04x}-{:08x}",
            self.wall_ms & 0x0000_FFFF_FFFF_FFFF,
            self.logical,
            self.node_id
        )
    }
}

/// Lock-free monotonic Hybrid Logical Clock generator for local transactions and remote oplog merges.
#[derive(Debug)]
pub struct HlcClock {
    packed_state: AtomicU64,
    node_id: u32,
}

impl Default for HlcClock {
    fn default() -> Self {
        Self::new(local_hlc_node_id())
    }
}

impl HlcClock {
    pub const fn new(node_id: u32) -> Self {
        Self {
            packed_state: AtomicU64::new(0),
            node_id,
        }
    }

    pub const fn node_id(&self) -> u32 {
        self.node_id
    }

    /// Advances the clock for a local database mutation, guaranteeing strict monotonicity.
    pub fn tick_local(&self, physical_now_ms: i64) -> HlcTimestamp {
        let phys = (physical_now_ms.max(0) as u64) & 0x0000_FFFF_FFFF_FFFF;
        loop {
            let prev = self.packed_state.load(Ordering::Acquire);
            let prev_wall = prev >> 16;
            let prev_log = (prev & 0xFFFF) as u16;

            let (next_wall, next_log) = if phys > prev_wall {
                (phys, 0u16)
            } else if prev_log < u16::MAX {
                (prev_wall, prev_log + 1)
            } else {
                ((prev_wall + 1) & 0x0000_FFFF_FFFF_FFFF, 0u16)
            };

            let next_packed = (next_wall << 16) | u64::from(next_log);
            if self
                .packed_state
                .compare_exchange_weak(prev, next_packed, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return HlcTimestamp::new(next_wall, next_log, self.node_id);
            }
        }
    }

    /// Merges a received remote HLC timestamp with local physical time, preserving causality.
    pub fn observe_remote(&self, remote: HlcTimestamp, physical_now_ms: i64) -> HlcTimestamp {
        let phys = (physical_now_ms.max(0) as u64) & 0x0000_FFFF_FFFF_FFFF;
        let rem_wall = remote.wall_ms & 0x0000_FFFF_FFFF_FFFF;
        loop {
            let prev = self.packed_state.load(Ordering::Acquire);
            let prev_wall = prev >> 16;
            let prev_log = (prev & 0xFFFF) as u16;

            let max_wall = phys.max(prev_wall).max(rem_wall);
            let (next_wall, next_log) = if max_wall == prev_wall && max_wall == rem_wall {
                let base = prev_log.max(remote.logical);
                if base < u16::MAX {
                    (max_wall, base + 1)
                } else {
                    ((max_wall + 1) & 0x0000_FFFF_FFFF_FFFF, 0)
                }
            } else if max_wall == prev_wall {
                if prev_log < u16::MAX {
                    (max_wall, prev_log + 1)
                } else {
                    ((max_wall + 1) & 0x0000_FFFF_FFFF_FFFF, 0)
                }
            } else if max_wall == rem_wall {
                if remote.logical < u16::MAX {
                    (max_wall, remote.logical + 1)
                } else {
                    ((max_wall + 1) & 0x0000_FFFF_FFFF_FFFF, 0)
                }
            } else {
                (max_wall, 0)
            };

            let next_packed = (next_wall << 16) | u64::from(next_log);
            if self
                .packed_state
                .compare_exchange_weak(prev, next_packed, Ordering::AcqRel, Ordering::Acquire)
                .is_ok()
            {
                return HlcTimestamp::new(next_wall, next_log, self.node_id);
            }
        }
    }
}

/// Lifecycle state of a logical clipboard history record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum ClipLifecycleState {
    #[default]
    Active,
    PendingEviction,
    Tombstone,
}

impl ClipLifecycleState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::PendingEviction => "pending_eviction",
            Self::Tombstone => "tombstone",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw {
            "pending_eviction" => Self::PendingEviction,
            "tombstone" => Self::Tombstone,
            _ => Self::Active,
        }
    }
}

/// Operation kind recorded atomically inside `sync_oplog` alongside local SQLite mutations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SyncOpKind {
    Upsert,
    Metadata,
    Tombstone,
}

impl SyncOpKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Upsert => "upsert",
            Self::Metadata => "metadata",
            Self::Tombstone => "tombstone",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuidv7_is_rfc9562_compliant_monotonic_and_roundtrips_cleanly() {
        let u1 = UuidV7::generate(1_765_000_000_123);
        let u2 = UuidV7::generate(1_765_000_000_123);
        let u3 = UuidV7::generate(1_765_000_000_124);

        assert!(u1 < u2, "same-ms UUIDv7 values must increase monotonically");
        assert!(u2 < u3, "later-ms UUIDv7 must sort after earlier-ms");
        assert!(u1.to_string() < u2.to_string());
        assert!(u2.to_string() < u3.to_string());

        let parsed = UuidV7::parse(&u1.to_string());
        assert_eq!(parsed, Some(u1));
        assert!(u1.timestamp_ms() >= 1_765_000_000_123);

        let det_a = UuidV7::deterministic_from_legacy_row(1_700_000_000_000, 42, "abc123");
        let det_b = UuidV7::deterministic_from_legacy_row(1_700_000_000_000, 42, "abc123");
        assert_eq!(det_a, det_b);
        assert_eq!(UuidV7::parse(&det_a.to_string()), Some(det_a));
    }

    #[test]
    fn hlc_clock_preserves_causality_and_lexicographic_order() {
        let clock = HlcClock::new(0x00AA_BBCC);
        let t1 = clock.tick_local(1_000);
        let t2 = clock.tick_local(1_000);
        let t3 = clock.tick_local(950); // Clock regression safe

        assert!(t1 < t2);
        assert!(t2 < t3);
        assert!(t1.encode_sortable() < t2.encode_sortable());
        assert!(t2.encode_sortable() < t3.encode_sortable());
        assert_eq!(
            HlcTimestamp::parse_sortable(&t3.encode_sortable()),
            Some(t3)
        );

        let future_remote = HlcTimestamp::new(5_000, 7, 0x0011_2233);
        let merged = clock.observe_remote(future_remote, 1_005);
        assert!(merged > future_remote);
        assert_eq!(merged.wall_ms, 5_000);
        assert_eq!(merged.logical, 8);
    }
}
