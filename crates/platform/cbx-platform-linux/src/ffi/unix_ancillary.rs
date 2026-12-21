//! Overflow-safe, transactional `SCM_RIGHTS` ancillary file-descriptor unpacking and
//! deterministic FIFO Wayland `data_offer` ring buffer.
//!
//! Guarantees that `MSG_CTRUNC` or malformed `cmsghdr` lengths close every partially transferred
//! file descriptor in the batch before returning an error (preventing silent FD leaks and
//! protocol frame/FD queue desynchronization across Wayland data-control and EIS sockets).

use std::collections::{HashMap, VecDeque};
use std::ffi::c_int;
use std::io;

pub(crate) const SOL_SOCKET_LEVEL: c_int = 1;
pub(crate) const SCM_RIGHTS_TYPE: c_int = 1;
pub(crate) const MSG_CTRUNC_FLAG: c_int = 0x8;

#[repr(C)]
#[derive(Clone, Copy)]
pub(crate) struct RawCMsgHdr {
    pub(crate) cmsg_len: usize,
    pub(crate) cmsg_level: c_int,
    pub(crate) cmsg_type: c_int,
}

/// Computes `CMSG_ALIGN(len)` using checked arithmetic so crafted `usize::MAX` headers cannot wrap.
pub(crate) const fn cmsg_align_checked(len: usize) -> Option<usize> {
    let align = std::mem::size_of::<usize>();
    match len.checked_add(align - 1) {
        Some(sum) => Some(sum & !(align - 1)),
        None => None,
    }
}

/// Parses `SCM_RIGHTS` file descriptors from `control_bytes[..msg_controllen]` transactionally.
///
/// If `MSG_CTRUNC` is set in `msg_flags` or any `cmsghdr` entry has an out-of-bounds/wrapping
/// `cmsg_len`, `close_on_abort` is invoked on **every** descriptor extracted from the control
/// buffer before returning `Err(InvalidData)`.
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "Consumed by Linux Wayland and EIS Unix socket transports"
    )
)]
pub(crate) fn unpack_scm_rights_transactional(
    control_bytes: &[u8],
    msg_flags: c_int,
    mut close_on_abort: impl FnMut(c_int),
) -> io::Result<Vec<c_int>> {
    let hdr_size = std::mem::size_of::<RawCMsgHdr>();
    let Some(data_off) = cmsg_align_checked(hdr_size) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "invalid CMsgHdr alignment",
        ));
    };

    let mut collected: Vec<c_int> = Vec::new();
    let mut malformed = false;
    let mut offset = 0usize;

    while let Some(hdr_end) = offset.checked_add(hdr_size) {
        if hdr_end > control_bytes.len() {
            if offset != control_bytes.len() {
                malformed = true;
            }
            break;
        }
        // SAFETY: `offset..hdr_end` is verified within `control_bytes` and read unaligned.
        let cmsg = unsafe {
            control_bytes
                .as_ptr()
                .add(offset)
                .cast::<RawCMsgHdr>()
                .read_unaligned()
        };
        if cmsg.cmsg_len < hdr_size {
            malformed = true;
            break;
        }
        let Some(msg_end) = offset.checked_add(cmsg.cmsg_len) else {
            malformed = true;
            break;
        };
        if msg_end > control_bytes.len() {
            malformed = true;
            break;
        }

        if cmsg.cmsg_level == SOL_SOCKET_LEVEL && cmsg.cmsg_type == SCM_RIGHTS_TYPE {
            let data_bytes = cmsg.cmsg_len.saturating_sub(data_off);
            let fd_size = std::mem::size_of::<c_int>();
            let fd_count = data_bytes / fd_size;
            for idx in 0..fd_count {
                let Some(rel) = data_off.checked_add(idx.saturating_mul(fd_size)) else {
                    malformed = true;
                    break;
                };
                let Some(fd_pos) = offset.checked_add(rel) else {
                    malformed = true;
                    break;
                };
                let Some(fd_end) = fd_pos.checked_add(fd_size) else {
                    malformed = true;
                    break;
                };
                if fd_end > msg_end {
                    malformed = true;
                    break;
                }
                // SAFETY: `fd_pos..fd_end` lies strictly within `control_bytes[offset..msg_end]`.
                let raw_fd = unsafe {
                    control_bytes
                        .as_ptr()
                        .add(fd_pos)
                        .cast::<c_int>()
                        .read_unaligned()
                };
                if raw_fd >= 0 {
                    collected.push(raw_fd);
                }
            }
            if malformed {
                break;
            }
        }

        let Some(step) = cmsg_align_checked(cmsg.cmsg_len) else {
            malformed = true;
            break;
        };
        if step == 0 {
            malformed = true;
            break;
        }
        match offset.checked_add(step) {
            Some(next) if next == control_bytes.len() => break,
            Some(next) if next > control_bytes.len() => {
                malformed = true;
                break;
            }
            Some(next) => offset = next,
            None => {
                malformed = true;
                break;
            }
        }
    }

    if (msg_flags & MSG_CTRUNC_FLAG) != 0 || malformed {
        for fd in collected {
            close_on_abort(fd);
        }
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "SCM_RIGHTS control message truncated or malformed",
        ));
    }

    Ok(collected)
}

/// Closes a kernel-transferred raw file descriptor during ancillary rollback.
#[cfg(target_os = "linux")]
pub(crate) fn close_transferred_raw_fd(fd: c_int) {
    use std::os::fd::{FromRawFd, OwnedFd};
    if fd >= 0 {
        // SAFETY: `fd` was freshly received from kernel `SCM_RIGHTS` and not yet wrapped elsewhere.
        drop(unsafe { OwnedFd::from_raw_fd(fd) });
    }
}

/// Deterministic FIFO ring map bounding tracked Wayland `data_offer` objects so bursts evict the
/// true oldest offer rather than an arbitrary hash-table bucket (which could evict the newest
/// offer right before its `selection` event arrives).
#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "Consumed by Linux Wayland native selection watcher"
    )
)]
pub(crate) struct BoundedOfferRing<V> {
    capacity: usize,
    order: VecDeque<u32>,
    entries: HashMap<u32, V>,
}

#[cfg_attr(
    not(any(target_os = "linux", test)),
    expect(
        dead_code,
        reason = "Consumed by Linux Wayland native selection watcher"
    )
)]
impl<V> BoundedOfferRing<V> {
    pub(crate) fn with_capacity(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            order: VecDeque::with_capacity(cap),
            entries: HashMap::with_capacity(cap),
        }
    }

    pub(crate) fn insert_or_keep(&mut self, id: u32, default_val: V) -> Option<u32> {
        if self.entries.contains_key(&id) {
            return None;
        }
        let mut evicted = None;
        while self.entries.len() >= self.capacity {
            let Some(candidate) = self.order.pop_front() else {
                break;
            };
            if self.entries.remove(&candidate).is_some() {
                evicted = Some(candidate);
                break;
            }
        }
        self.order.push_back(id);
        self.entries.insert(id, default_val);
        evicted
    }

    pub(crate) fn get_mut(&mut self, id: &u32) -> Option<&mut V> {
        self.entries.get_mut(id)
    }

    pub(crate) fn remove(&mut self, id: &u32) -> Option<V> {
        let removed = self.entries.remove(id);
        if removed.is_some() && self.order.len() > self.capacity.saturating_mul(2) {
            self.order
                .retain(|queued| self.entries.contains_key(queued));
        }
        removed
    }

    pub(crate) fn drain_ids(&mut self) -> Vec<u32> {
        let mut out = Vec::with_capacity(self.entries.len());
        while let Some(id) = self.order.pop_front() {
            if self.entries.remove(&id).is_some() {
                out.push(id);
            }
        }
        for (id, _) in self.entries.drain() {
            out.push(id);
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn encode_cmsg_scm_rights(fds: &[c_int]) -> Vec<u8> {
        let hdr_size = std::mem::size_of::<RawCMsgHdr>();
        let data_off = cmsg_align_checked(hdr_size).unwrap_or(hdr_size);
        let payload_bytes = std::mem::size_of_val(fds);
        let cmsg_len = data_off + payload_bytes;
        let total_aligned = cmsg_align_checked(cmsg_len).unwrap_or(cmsg_len);

        let mut buf = vec![0u8; total_aligned];
        let hdr = RawCMsgHdr {
            cmsg_len,
            cmsg_level: SOL_SOCKET_LEVEL,
            cmsg_type: SCM_RIGHTS_TYPE,
        };
        // SAFETY: Copies `RawCMsgHdr` and `c_int` slice into bounded test byte vector `buf`.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (&raw const hdr).cast::<u8>(),
                buf.as_mut_ptr(),
                hdr_size,
            );
            if !fds.is_empty() {
                std::ptr::copy_nonoverlapping(
                    fds.as_ptr().cast::<u8>(),
                    buf.as_mut_ptr().add(data_off),
                    payload_bytes,
                );
            }
        }
        buf
    }

    #[test]
    fn counterexample_scm_rights_msg_ctrunc_and_overflow_close_all_partial_fds_without_leak() {
        let valid_buf = encode_cmsg_scm_rights(&[41, 42]);
        let mut closed_ok = Vec::new();
        let ok_fds =
            unpack_scm_rights_transactional(&valid_buf, 0, |fd| closed_ok.push(fd)).unwrap();
        assert_eq!(ok_fds, vec![41, 42]);
        assert!(closed_ok.is_empty());

        let mut closed_trunc = Vec::new();
        let trunc_res = unpack_scm_rights_transactional(&valid_buf, MSG_CTRUNC_FLAG, |fd| {
            closed_trunc.push(fd);
        });
        assert!(trunc_res.is_err());
        assert_eq!(closed_trunc, vec![41, 42]);

        let mut chained = encode_cmsg_scm_rights(&[77]);
        let bad_hdr = RawCMsgHdr {
            cmsg_len: usize::MAX,
            cmsg_level: SOL_SOCKET_LEVEL,
            cmsg_type: SCM_RIGHTS_TYPE,
        };
        let base_len = chained.len();
        chained.resize(base_len + std::mem::size_of::<RawCMsgHdr>(), 0);
        // SAFETY: Writes crafted overflow header at `base_len` inside `chained`.
        unsafe {
            std::ptr::copy_nonoverlapping(
                (&raw const bad_hdr).cast::<u8>(),
                chained.as_mut_ptr().add(base_len),
                std::mem::size_of::<RawCMsgHdr>(),
            );
        }
        let mut closed_overflow = Vec::new();
        let overflow_res =
            unpack_scm_rights_transactional(&chained, 0, |fd| closed_overflow.push(fd));
        assert!(overflow_res.is_err());
        assert_eq!(closed_overflow, vec![77]);
        assert_eq!(cmsg_align_checked(usize::MAX), None);
    }

    #[test]
    fn counterexample_bounded_offer_ring_evicts_strict_fifo_never_newest_offer() {
        let mut ring: BoundedOfferRing<Vec<&'static str>> = BoundedOfferRing::with_capacity(3);
        assert_eq!(ring.insert_or_keep(100, vec!["text/plain"]), None);
        assert_eq!(ring.insert_or_keep(200, vec!["text/html"]), None);
        assert_eq!(ring.insert_or_keep(300, vec!["image/png"]), None);

        assert_eq!(ring.remove(&200), Some(vec!["text/html"]));
        assert_eq!(ring.insert_or_keep(400, vec!["text/rtf"]), None);
        assert_eq!(ring.insert_or_keep(500, vec!["UTF8_STRING"]), Some(100));
        if let Some(mimes) = ring.get_mut(&500) {
            mimes.push("text/plain;charset=utf-8");
        }
        assert_eq!(ring.drain_ids(), vec![300, 400, 500]);
    }
}
