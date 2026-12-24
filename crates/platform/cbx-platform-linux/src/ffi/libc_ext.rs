//! Linux C runtime, kernel filesystem, allocator release, and async-signal-safe `SIGTERM`
//! shutdown helpers.

#[cfg(target_os = "linux")]
use std::ffi::{CString, c_char, c_int, c_long, c_uint, c_void};
#[cfg(target_os = "linux")]
use std::io;
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::ptr::null_mut;
#[cfg(target_os = "linux")]
use std::sync::OnceLock;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
#[cfg(target_os = "linux")]
use std::thread;

#[cfg(target_os = "linux")]
#[repr(C)]
struct LinuxTimespec {
    tv_sec: c_long,
    tv_nsec: c_long,
}

#[cfg(target_os = "linux")]
const LINUX_CLOCK_MONOTONIC: c_int = 1;

/// Converts a POSIX `(tv_sec, tv_nsec)` pair into saturated monotonic microseconds.
pub(crate) const fn timespec_to_micros(tv_sec: i128, tv_nsec: i128) -> u64 {
    if tv_sec < 0 {
        return 0;
    }
    let nsec_us = if tv_nsec <= 0 { 0 } else { tv_nsec / 1_000 };
    let total = tv_sec.saturating_mul(1_000_000).saturating_add(nsec_us);
    if total >= u64::MAX as i128 {
        u64::MAX
    } else {
        total as u64
    }
}

/// Samples Linux `CLOCK_MONOTONIC` in microseconds as required by the `libei` / `EIS`
/// `ei_device.frame` timestamp specification.
#[cfg(target_os = "linux")]
pub(crate) fn monotonic_clock_micros() -> u64 {
    let mut ts = LinuxTimespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // SAFETY: `ts` is a valid stack `timespec` populated by `clock_gettime(CLOCK_MONOTONIC, ...)`.
    let rc = unsafe { clock_gettime(LINUX_CLOCK_MONOTONIC, &raw mut ts) };
    if rc != 0 {
        return 0;
    }
    timespec_to_micros(i128::from(ts.tv_sec), i128::from(ts.tv_nsec))
}

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn clock_gettime(clk_id: c_int, tp: *mut LinuxTimespec) -> c_int;
    fn signal(sig: c_int, handler: usize) -> usize;
    fn raise(sig: c_int) -> c_int;
    fn pipe2(fds: *mut c_int, flags: c_int) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
}

#[cfg(target_os = "linux")]
const LINUX_SIGTERM: c_int = 15;
#[cfg(target_os = "linux")]
const LINUX_SIG_DFL: usize = 0;
#[cfg(target_os = "linux")]
const LINUX_SIG_ERR: usize = usize::MAX;
#[cfg(target_os = "linux")]
const LINUX_F_GETFL: c_int = 3;
#[cfg(target_os = "linux")]
const LINUX_F_SETFL: c_int = 4;
#[cfg(target_os = "linux")]
const LINUX_O_CLOEXEC: c_int = 0x8_0000;
#[cfg(target_os = "linux")]
const LINUX_O_NONBLOCK: c_int = 0x800;
#[cfg(target_os = "linux")]
const LINUX_EINTR: i32 = 4;

#[cfg(target_os = "linux")]
static SIGTERM_RECEIVED: AtomicBool = AtomicBool::new(false);
#[cfg(target_os = "linux")]
static SIGTERM_WAKE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

#[cfg(target_os = "linux")]
extern "C" fn sigterm_signal_handler(_sig: c_int) {
    SIGTERM_RECEIVED.store(true, Ordering::Release);
    let fd = SIGTERM_WAKE_WRITE_FD.load(Ordering::Acquire);
    if fd >= 0 {
        let byte: u8 = 1;
        // SAFETY: `write(2)` on a pre-opened pipe descriptor with a 1-byte stack value is
        // POSIX async-signal-safe and wakes the shutdown flush daemon with zero lock or heap use.
        unsafe {
            let _ = write(fd, (&byte as *const u8).cast::<c_void>(), 1);
        }
    }
}

/// Installs an async-signal-safe `SIGTERM` handler once per process.
///
/// The signal handler exclusively sets an [`AtomicBool`] and writes 1 wake byte to a private
/// `FD_CLOEXEC` pipe; a lightweight daemon thread wakes up, invokes `on_sigterm` lock-free, and
/// then restores `SIG_DFL` and re-raises `SIGTERM`.
#[cfg(target_os = "linux")]
pub(crate) fn install_sigterm_flush_watcher(on_sigterm: fn()) {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        let mut fds = [-1 as c_int; 2];
        // SAFETY: `pipe2` atomically marks both descriptors `O_CLOEXEC` so no child process
        // can inherit them even across concurrent `fork`/`exec`.
        if unsafe { pipe2(fds.as_mut_ptr(), LINUX_O_CLOEXEC) } != 0 {
            return;
        }
        let read_fd = fds[0];
        let write_fd = fds[1];
        // SAFETY: Sets `O_NONBLOCK` on `write_fd` so `sigterm_signal_handler` can never block
        // inside async signal context while keeping `read_fd` blocking at 0% CPU.
        unsafe {
            let flags = fcntl(write_fd, LINUX_F_GETFL, 0);
            if flags >= 0 {
                let _ = fcntl(write_fd, LINUX_F_SETFL, flags | LINUX_O_NONBLOCK);
            }
        }
        SIGTERM_WAKE_WRITE_FD.store(write_fd, Ordering::Release);

        let handler_addr = sigterm_signal_handler as *const () as usize;
        // SAFETY: Registers an async-signal-safe `extern "C"` handler for `SIGTERM`.
        let prev = unsafe { signal(LINUX_SIGTERM, handler_addr) };
        if prev == LINUX_SIG_ERR {
            SIGTERM_WAKE_WRITE_FD.store(-1, Ordering::Release);
            // SAFETY: Closes both pipe FDs on signal registration failure.
            unsafe {
                let _ = close(read_fd);
                let _ = close(write_fd);
            }
            return;
        }

        if thread::Builder::new()
            .name("cbx-linux-sigterm-flush".to_owned())
            .spawn(move || {
                let mut buf = [0u8; 8];
                loop {
                    // SAFETY: Blocks on the private wake pipe `read_fd` using zero idle CPU.
                    let n = unsafe { read(read_fd, buf.as_mut_ptr().cast::<c_void>(), buf.len()) };
                    if n > 0 || SIGTERM_RECEIVED.load(Ordering::Acquire) {
                        break;
                    }
                    if n == 0 {
                        return;
                    }
                    if io::Error::last_os_error().raw_os_error() != Some(LINUX_EINTR) {
                        return;
                    }
                }
                if SIGTERM_RECEIVED.load(Ordering::Acquire) {
                    on_sigterm();
                    // SAFETY: Restores default `SIGTERM` disposition and re-raises `SIGTERM`
                    // after synchronous persistence flushing finishes.
                    unsafe {
                        let _ = signal(LINUX_SIGTERM, LINUX_SIG_DFL);
                        let _ = raise(LINUX_SIGTERM);
                    }
                }
            })
            .is_err()
        {
            SIGTERM_WAKE_WRITE_FD.store(-1, Ordering::Release);
            // SAFETY: Restores previous `SIGTERM` handler and closes pipe FDs when thread spawn fails.
            unsafe {
                let _ = signal(LINUX_SIGTERM, prev);
                let _ = close(read_fd);
                let _ = close(write_fd);
            }
        }
    });
}

/// glibc `mallopt` parameter selecting the maximum number of malloc arenas.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
const GLIBC_M_ARENA_MAX: c_int = -8;

/// Caps glibc malloc arenas. Must run before the process starts additional threads, because
/// arenas are created lazily on first allocation per thread.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub(crate) fn limit_malloc_arenas(max_arenas: c_int) -> bool {
    unsafe extern "C" {
        fn mallopt(param: c_int, value: c_int) -> c_int;
    }
    // SAFETY: `mallopt(M_ARENA_MAX, n)` only updates a glibc malloc tunable and takes no pointers;
    // it is called from `main` before any other thread exists.
    unsafe { mallopt(GLIBC_M_ARENA_MAX, max_arenas) == 1 }
}

/// Releases unused heap pages held by glibc malloc (`malloc_trim(0)`). Live pages stay resident;
/// nothing is pushed to swap.
#[cfg(target_os = "linux")]
pub(crate) fn trim_allocator_only() {
    #[cfg(target_env = "gnu")]
    {
        unsafe extern "C" {
            fn malloc_trim(pad: usize) -> i32;
        }
        // SAFETY: `malloc_trim(0)` is a thread-safe glibc allocator extension that releases
        // unused top-of-heap memory pages back to the kernel without invalidating live allocations.
        unsafe {
            let _ = malloc_trim(0);
        }
    }
}

/// Attempts a kernel-atomic directory swap via `renameat2(..., RENAME_EXCHANGE)`.
#[cfg(target_os = "linux")]
pub(crate) fn try_renameat2_exchange(a: &Path, b: &Path) -> io::Result<bool> {
    const AT_FDCWD: c_int = -100;
    const RENAME_EXCHANGE: c_uint = 2;

    type RenameAt2Fn =
        unsafe extern "C" fn(c_int, *const c_char, c_int, *const c_char, c_uint) -> c_int;
    static RENAMEAT2: OnceLock<Option<RenameAt2Fn>> = OnceLock::new();

    let Some(renameat2_fn) = *RENAMEAT2.get_or_init(|| {
        // SAFETY: Resolves optional `renameat2` symbol from `RTLD_DEFAULT` (`NULL`) once.
        unsafe {
            let sym = dlsym(null_mut(), c"renameat2".as_ptr());
            if sym.is_null() {
                None
            } else {
                Some(std::mem::transmute::<*mut c_void, RenameAt2Fn>(sym))
            }
        }
    }) else {
        return Ok(false);
    };

    let Ok(a_cstr) = CString::new(a.as_os_str().as_encoded_bytes()) else {
        return Ok(false);
    };
    let Ok(b_cstr) = CString::new(b.as_os_str().as_encoded_bytes()) else {
        return Ok(false);
    };

    // SAFETY: `a_cstr` and `b_cstr` are valid NUL-terminated filesystem path strings.
    let rc = unsafe {
        renameat2_fn(
            AT_FDCWD,
            a_cstr.as_ptr(),
            AT_FDCWD,
            b_cstr.as_ptr(),
            RENAME_EXCHANGE,
        )
    };
    if rc == 0 {
        return Ok(true);
    }

    let err = io::Error::last_os_error();
    match err.kind() {
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput => Ok(false),
        _ if matches!(err.raw_os_error(), Some(22 | 38 | 95)) => Ok(false),
        _ => Err(err),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn malloc_arena_limit_is_accepted_by_glibc() {
        assert!(limit_malloc_arenas(crate::MALLOC_ARENA_LIMIT));
    }

    #[test]
    fn timespec_to_micros_handles_bounds_and_negative_values() {
        assert_eq!(timespec_to_micros(-1, 500_000), 0);
        assert_eq!(timespec_to_micros(0, -100), 0);
        assert_eq!(timespec_to_micros(12, 345_678), 12_000_345);
        assert_eq!(
            timespec_to_micros(i128::from(i64::MAX), 999_999_999),
            u64::MAX
        );
    }
}
