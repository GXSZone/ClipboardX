//! Linux C runtime, kernel filesystem, and async-signal-safe `SIGTERM` shutdown helpers.

use std::ffi::{CString, c_char, c_int, c_uint, c_void};
use std::io;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::thread;

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn signal(sig: c_int, handler: usize) -> usize;
    fn raise(sig: c_int) -> c_int;
    fn pipe(fds: *mut c_int) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
}

const LINUX_SIGTERM: c_int = 15;
const LINUX_SIG_DFL: usize = 0;
const LINUX_SIG_ERR: usize = usize::MAX;
const LINUX_F_SETFD: c_int = 2;
const LINUX_FD_CLOEXEC: c_int = 1;
const LINUX_EINTR: i32 = 4;

static SIGTERM_RECEIVED: AtomicBool = AtomicBool::new(false);
static SIGTERM_WAKE_WRITE_FD: AtomicI32 = AtomicI32::new(-1);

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
pub(crate) fn install_sigterm_flush_watcher(on_sigterm: fn()) {
    static INSTALLED: OnceLock<()> = OnceLock::new();
    INSTALLED.get_or_init(|| {
        let mut fds = [-1 as c_int; 2];
        // SAFETY: `fds` points to a writable 2-element `c_int` array for `pipe(2)`.
        if unsafe { pipe(fds.as_mut_ptr()) } != 0 {
            return;
        }
        let read_fd = fds[0];
        let write_fd = fds[1];
        // SAFETY: Marks both pipe descriptors `FD_CLOEXEC` so child processes never inherit them.
        unsafe {
            let _ = fcntl(read_fd, LINUX_F_SETFD, LINUX_FD_CLOEXEC);
            let _ = fcntl(write_fd, LINUX_F_SETFD, LINUX_FD_CLOEXEC);
        }
        SIGTERM_WAKE_WRITE_FD.store(write_fd, Ordering::Release);

        let handler_addr = sigterm_signal_handler as *const () as usize;
        // SAFETY: Registers an async-signal-safe `extern "C"` handler for `SIGTERM`.
        let prev = unsafe { signal(LINUX_SIGTERM, handler_addr) };
        if prev == LINUX_SIG_ERR {
            return;
        }

        let _ = thread::Builder::new()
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
            });
    });
}

/// Reclaims unused memory pages from both `mimalloc` (when linked as the process global allocator)
/// and GNU `libc` (`malloc_trim(0)` for Mesa/Vulkan/Fontconfig C heap allocations) back to the
/// Linux kernel after tearing down transient GPU surfaces or entering standby.
pub(crate) fn trim_glibc_working_set() {
    type MiCollectFn = unsafe extern "C" fn(bool);
    static MI_COLLECT: OnceLock<Option<MiCollectFn>> = OnceLock::new();

    if let Some(collect_fn) = *MI_COLLECT.get_or_init(|| {
        // SAFETY: Probes optional `mi_collect` symbol from `RTLD_DEFAULT` (`NULL`) once per process.
        unsafe {
            let sym = dlsym(null_mut(), c"mi_collect".as_ptr());
            if sym.is_null() {
                None
            } else {
                Some(std::mem::transmute::<*mut c_void, MiCollectFn>(sym))
            }
        }
    }) {
        // SAFETY: `mi_collect(true)` is thread-safe and instructs mimalloc to purge abandoned and
        // unused segment pages back to the OS kernel via `madvise(..., MADV_DONTNEED)`.
        unsafe {
            collect_fn(true);
        }
    }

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
