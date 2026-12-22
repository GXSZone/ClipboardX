//! Low-level Unix pipe/socket I/O helpers for the native Wayland data-control client:
//! non-blocking pipe creation, SCM_RIGHTS fd passing, bounded MIME pipe reads and poll wrappers.
//!
//! Moved verbatim from the `linux_imp` block of `ffi/wayland_data_control.rs`; behavior is unchanged.

use std::ffi::{c_int, c_ulong, c_void};
use std::io::{self, Read};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::time::{Duration, Instant};

use cbx_platform_shared::trim_utf8_bytes_to_char_boundary;

pub(super) const SOL_SOCKET: c_int = 1;
pub(super) const SCM_RIGHTS: c_int = 1;
pub(super) const MSG_DONTWAIT: c_int = 0x40;
pub(super) const MSG_CMSG_CLOEXEC: c_int = 0x4000_0000;
pub(super) const MSG_NOSIGNAL: c_int = 0x4000;
pub(super) const O_CLOEXEC: c_int = 0x8_0000;
pub(super) const O_NONBLOCK: c_int = 0x800;
pub(super) const POLLIN: i16 = 0x0001;
pub(super) const POLLOUT: i16 = 0x0004;
pub(super) const POLLERR: i16 = 0x0008;
pub(super) const POLLHUP: i16 = 0x0010;
pub(super) const F_GETFL: c_int = 3;
pub(super) const F_SETFL: c_int = 4;
pub(super) const EINTR: i32 = 4;
pub(super) const EAGAIN: i32 = 11;

pub(super) const CONNECT_HANDSHAKE_TIMEOUT: Duration = Duration::from_millis(650);
pub(super) const MIME_READ_TIMEOUT: Duration = Duration::from_millis(650);
pub(super) const SOURCE_SEND_TIMEOUT: Duration = Duration::from_millis(500);
pub(super) const ASYNC_SOURCE_SEND_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const MAX_CONCURRENT_ASYNC_PIPE_WRITERS: usize = 16;
pub(super) const MAX_TRACKED_LIVE_SOURCE_IDS: usize = 4096;

#[repr(C)]
pub(super) struct IoVec {
    pub(super) iov_base: *mut c_void,
    pub(super) iov_len: usize,
}

#[repr(C)]
pub(super) struct MsgHdr {
    pub(super) msg_name: *mut c_void,
    pub(super) msg_namelen: u32,
    pub(super) msg_iov: *mut IoVec,
    pub(super) msg_iovlen: usize,
    pub(super) msg_control: *mut c_void,
    pub(super) msg_controllen: usize,
    pub(super) msg_flags: c_int,
}

#[repr(C)]
pub(super) struct CMsgHdr {
    pub(super) cmsg_len: usize,
    pub(super) cmsg_level: c_int,
    pub(super) cmsg_type: c_int,
}

#[repr(C)]
pub(super) struct PollFd {
    pub(super) fd: c_int,
    pub(super) events: i16,
    pub(super) revents: i16,
}

unsafe extern "C" {
    pub(super) fn sendmsg(sockfd: c_int, msg: *const MsgHdr, flags: c_int) -> isize;
    pub(super) fn recvmsg(sockfd: c_int, msg: *mut MsgHdr, flags: c_int) -> isize;
    pub(super) fn pipe2(fds: *mut c_int, flags: c_int) -> c_int;
    pub(super) fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    pub(super) fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
}

const fn cmsg_align(len: usize) -> usize {
    let align = std::mem::size_of::<usize>();
    (len + align - 1) & !(align - 1)
}

const fn cmsg_len(data_len: usize) -> usize {
    cmsg_align(std::mem::size_of::<CMsgHdr>()) + data_len
}

const fn cmsg_space(data_len: usize) -> usize {
    cmsg_align(std::mem::size_of::<CMsgHdr>()) + cmsg_align(data_len)
}

pub(super) fn create_nonblocking_pipe() -> io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1 as c_int; 2];
    // SAFETY: Creates a private `O_CLOEXEC | O_NONBLOCK` pipe pair.
    if unsafe { pipe2(fds.as_mut_ptr(), O_CLOEXEC | O_NONBLOCK) } != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: Both descriptors were just created by `pipe2` and are owned exclusively here.
    let read_fd = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    // SAFETY: Write descriptor was just created by `pipe2` and are owned exclusively here.
    let write_fd = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    Ok((read_fd, write_fd))
}

pub(super) fn send_bytes_with_optional_fd(
    sock_fd: RawFd,
    data: &[u8],
    fd_to_send: Option<RawFd>,
) -> io::Result<()> {
    let mut offset = 0usize;
    let mut pending_fd = fd_to_send;
    while offset < data.len() {
        let mut iov = IoVec {
            iov_base: data[offset..].as_ptr().cast_mut().cast::<c_void>(),
            iov_len: data.len() - offset,
        };
        let mut cmsg_buf = [0usize; 8];
        let mut hdr = MsgHdr {
            msg_name: std::ptr::null_mut(),
            msg_namelen: 0,
            msg_iov: &raw mut iov,
            msg_iovlen: 1,
            msg_control: std::ptr::null_mut(),
            msg_controllen: 0,
            msg_flags: 0,
        };
        if let Some(fd) = pending_fd {
            let space = cmsg_space(std::mem::size_of::<RawFd>());
            hdr.msg_control = cmsg_buf.as_mut_ptr().cast::<c_void>();
            hdr.msg_controllen = space;
            // SAFETY: `cmsg_buf` is usize-aligned and larger than `cmsg_space(sizeof(RawFd))`.
            unsafe {
                let cmsg_ptr = hdr.msg_control.cast::<CMsgHdr>();
                cmsg_ptr.write(CMsgHdr {
                    cmsg_len: cmsg_len(std::mem::size_of::<RawFd>()),
                    cmsg_level: SOL_SOCKET,
                    cmsg_type: SCM_RIGHTS,
                });
                let data_ptr = hdr
                    .msg_control
                    .cast::<u8>()
                    .add(cmsg_align(std::mem::size_of::<CMsgHdr>()))
                    .cast::<RawFd>();
                data_ptr.write_unaligned(fd);
            }
        }
        // SAFETY: `hdr` references valid stack buffers `iov` and `cmsg_buf`.
        let sent = unsafe { sendmsg(sock_fd, &raw const hdr, MSG_NOSIGNAL) };
        if sent < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(EINTR) {
                continue;
            }
            return Err(err);
        }
        if sent == 0 {
            return Err(io::Error::new(
                io::ErrorKind::WriteZero,
                "Wayland socket sendmsg wrote 0 bytes",
            ));
        }
        offset += sent as usize;
        pending_fd = None;
    }
    Ok(())
}

/// Reads a Wayland MIME payload pipe until the producer closes it (EOF) or `max_bytes` is
/// reached. Only those two conditions yield a complete payload; hitting `deadline` first
/// means the producer stalled mid-transfer, so `TimedOut` is returned instead of a silently
/// truncated prefix (which would corrupt text/HTML/images).
pub(in crate::ffi) fn read_mime_pipe_until_complete(
    file: &mut std::fs::File,
    deadline: Instant,
    max_bytes: usize,
    mime: &str,
) -> io::Result<Vec<u8>> {
    let mut out = Vec::new();
    let mut chunk = [0u8; 8192];
    let mut saw_eof = false;
    let mut reached_cap = false;
    while Instant::now() < deadline && out.len() < max_bytes {
        let rem_ms = i32::try_from(
            deadline
                .saturating_duration_since(Instant::now())
                .as_millis(),
        )
        .unwrap_or(100);
        let revents = poll_fd(file.as_raw_fd(), POLLIN, rem_ms.max(1))?;
        if revents == 0 {
            break;
        }
        match file.read(&mut chunk) {
            Ok(0) => {
                saw_eof = true;
                break;
            }
            Ok(n) => {
                let keep = n.min(max_bytes - out.len());
                out.extend_from_slice(&chunk[..keep]);
                if out.len() >= max_bytes {
                    reached_cap = true;
                    if mime.starts_with("text/") || mime == "UTF8_STRING" {
                        trim_utf8_bytes_to_char_boundary(&mut out);
                    }
                    break;
                }
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => continue,
            Err(e) => return Err(e),
        }
    }
    if !saw_eof && !reached_cap {
        return Err(io::Error::new(
            io::ErrorKind::TimedOut,
            "Wayland MIME pipe read timed out before EOF",
        ));
    }
    Ok(out)
}

pub(super) fn poll_fd(fd: RawFd, events: i16, timeout_ms: i32) -> io::Result<i16> {
    let mut pfd = PollFd {
        fd,
        events,
        revents: 0,
    };
    loop {
        // SAFETY: `pfd` is a valid stack `pollfd` with `nfds == 1`.
        let rc = unsafe { poll(&raw mut pfd, 1, timeout_ms) };
        if rc < 0 {
            let err = io::Error::last_os_error();
            if err.raw_os_error() == Some(EINTR) {
                continue;
            }
            return Err(err);
        }
        return Ok(if rc == 0 { 0 } else { pfd.revents });
    }
}
