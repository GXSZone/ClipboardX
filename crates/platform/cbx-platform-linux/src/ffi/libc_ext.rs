//! Linux C runtime and kernel filesystem helpers (`malloc_trim` and `renameat2`).

use std::ffi::{CString, c_char, c_int, c_uint, c_void};
use std::io;
use std::path::Path;
use std::ptr::null_mut;
use std::sync::OnceLock;

unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
}

/// Hints glibc to return free top-of-heap pages back to the OS kernel when on GNU/Linux.
pub(crate) fn trim_glibc_working_set() {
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
