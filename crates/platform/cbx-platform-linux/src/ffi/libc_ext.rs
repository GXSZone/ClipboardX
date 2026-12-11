//! Linux C runtime, kernel filesystem, dual-tier working-set eviction (`MADV_DONTNEED` for clean
//! file/code `RssFile` mappings and `MADV_PAGEOUT` for idle private writable `RssAnon` pages), and
//! async-signal-safe `SIGTERM` shutdown helpers.

#[cfg(target_os = "linux")]
use std::ffi::{CString, c_char, c_int, c_uint, c_void};
#[cfg(target_os = "linux")]
use std::io::{self, BufRead};
#[cfg(target_os = "linux")]
use std::path::Path;
#[cfg(target_os = "linux")]
use std::ptr::null_mut;
#[cfg(target_os = "linux")]
use std::sync::OnceLock;
#[cfg(target_os = "linux")]
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicU64, Ordering};
#[cfg(target_os = "linux")]
use std::thread;
#[cfg(target_os = "linux")]
use std::time::Instant;

const PAGE_ALIGN_BYTES: usize = 4_096;
const MIN_RECLAIM_SPAN_BYTES: usize = 16 * 1_024;
#[cfg(any(target_os = "linux", test))]
const VMA_RECLAIM_COOLDOWN_MS: u64 = 1_500;

/// Kernel `madvise(2)` action classified for a single `/proc/self/maps` VMA entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum VmaReclaimAdvice {
    /// Drops clean file-backed `RssFile` page-table entries without mutating backing files.
    DontNeed,
    /// Losslessly ages idle private writable `RssAnon` pages into `zram`/swap when available.
    PageOut,
}

/// Page-aligned VMA span eligible for working-set reclamation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct VmaReclaimSpan {
    pub(crate) addr: usize,
    pub(crate) len: usize,
    pub(crate) advice: VmaReclaimAdvice,
}

fn is_pseudo_or_device_path(path: &str) -> bool {
    path.starts_with("/dev/")
        || path.starts_with("/proc/")
        || path.starts_with("/sys/")
        || path.starts_with("/memfd:")
        || path.ends_with(" (deleted)")
}

fn is_ephemeral_runtime_path(path: &str) -> bool {
    path.starts_with("/run/") || path.starts_with("/var/run/") || path.starts_with("/tmp/")
}

/// Returns `true` when a `/proc/self/maps` entry represents a clean, non-writable, regular
/// disk-backed mapping (executable code, shared library text/rodata, system fonts, or caches)
/// whose resident `RssFile` pages can be safely dropped via `MADV_DONTNEED`.
pub(crate) fn is_reclaimable_clean_file_mapping(perms: &str, inode: u64, pathname: &str) -> bool {
    if inode == 0 {
        return false;
    }
    let path = pathname.trim();
    if !path.starts_with('/') || is_pseudo_or_device_path(path) {
        return false;
    }
    match perms {
        "r--p" | "r-xp" => true,
        "r--s" => !is_ephemeral_runtime_path(path),
        _ => false,
    }
}

/// Returns `true` when a `/proc/self/maps` entry represents an idle private writable non-executable
/// mapping (`rw-p` anonymous heaps, allocator segments, or copy-on-write library data sections) that
/// can be losslessly paged out via `MADV_PAGEOUT`.
pub(crate) fn is_reclaimable_private_writable_mapping(
    perms: &str,
    inode: u64,
    pathname: &str,
) -> bool {
    if perms != "rw-p" {
        return false;
    }
    let path = pathname.trim();
    if path.is_empty() || path == "[heap]" || path.starts_with("[anon:") {
        return true;
    }
    inode > 0
        && path.starts_with('/')
        && !is_pseudo_or_device_path(path)
        && !is_ephemeral_runtime_path(path)
}

#[cfg(any(target_os = "linux", test))]
pub(crate) const fn span_contains_any_addr(
    start: usize,
    len: usize,
    excluded_addrs: &[usize],
) -> bool {
    let end = start.saturating_add(len);
    let mut i = 0;
    while i < excluded_addrs.len() {
        let addr = excluded_addrs[i];
        if addr >= start && addr < end {
            return true;
        }
        i += 1;
    }
    false
}

#[cfg(any(target_os = "linux", test))]
pub(crate) const fn should_run_vma_reclaim(
    last_reclaim_ms: u64,
    now_ms: u64,
    cooldown_ms: u64,
) -> bool {
    last_reclaim_ms == 0 || now_ms.saturating_sub(last_reclaim_ms) >= cooldown_ms
}

/// Parses a single `/proc/self/maps` record and classifies whether it is eligible for lossless
/// working-set reclamation (`MADV_DONTNEED` for clean file/code mappings, `MADV_PAGEOUT` for idle
/// private writable mappings that do not cover any address in `excluded_pageout_addrs`).
pub(crate) fn parse_reclaimable_vma_mapping(
    line: &str,
    excluded_pageout_addrs: &[usize],
) -> Option<VmaReclaimSpan> {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return None;
    }

    let mut fields = trimmed.split_ascii_whitespace();
    let range = fields.next()?;
    let perms = fields.next()?;
    let _offset = fields.next()?;
    let _dev = fields.next()?;
    let inode_str = fields.next()?;
    let inode = inode_str.parse::<u64>().ok()?;

    // Extract the remainder of the line after the 5th whitespace-delimited token so file paths
    // containing spaces (e.g. `/usr/share/fonts/Noto Sans CJK.ttc`) remain intact.
    let mut cursor = trimmed;
    for _ in 0..5 {
        cursor = cursor.trim_start_matches(|c: char| c.is_ascii_whitespace());
        let tok_len = cursor
            .find(|c: char| c.is_ascii_whitespace())
            .unwrap_or(cursor.len());
        cursor = &cursor[tok_len..];
    }
    let pathname = cursor.trim();

    let advice = if is_reclaimable_clean_file_mapping(perms, inode, pathname) {
        VmaReclaimAdvice::DontNeed
    } else if is_reclaimable_private_writable_mapping(perms, inode, pathname) {
        VmaReclaimAdvice::PageOut
    } else {
        return None;
    };

    let (start_hex, end_hex) = range.split_once('-')?;
    let raw_start = usize::from_str_radix(start_hex, 16).ok()?;
    let raw_end = usize::from_str_radix(end_hex, 16).ok()?;
    if raw_end <= raw_start {
        return None;
    }

    let rem = raw_start % PAGE_ALIGN_BYTES;
    let aligned_start = if rem == 0 {
        raw_start
    } else {
        raw_start.checked_add(PAGE_ALIGN_BYTES - rem)?
    };
    let aligned_end = raw_end - (raw_end % PAGE_ALIGN_BYTES);
    if aligned_end <= aligned_start {
        return None;
    }
    let len = aligned_end - aligned_start;
    if len < MIN_RECLAIM_SPAN_BYTES {
        return None;
    }

    if advice == VmaReclaimAdvice::PageOut
        && span_contains_any_addr(aligned_start, len, excluded_pageout_addrs)
    {
        return None;
    }

    Some(VmaReclaimSpan {
        addr: aligned_start,
        len,
        advice,
    })
}

#[cfg(target_os = "linux")]
unsafe extern "C" {
    fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
    fn signal(sig: c_int, handler: usize) -> usize;
    fn raise(sig: c_int) -> c_int;
    fn pipe(fds: *mut c_int) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn fcntl(fd: c_int, cmd: c_int, ...) -> c_int;
    fn madvise(addr: *mut c_void, len: usize, advice: c_int) -> c_int;
}

#[cfg(target_os = "linux")]
const LINUX_SIGTERM: c_int = 15;
#[cfg(target_os = "linux")]
const LINUX_SIG_DFL: usize = 0;
#[cfg(target_os = "linux")]
const LINUX_SIG_ERR: usize = usize::MAX;
#[cfg(target_os = "linux")]
const LINUX_F_SETFD: c_int = 2;
#[cfg(target_os = "linux")]
const LINUX_FD_CLOEXEC: c_int = 1;
#[cfg(target_os = "linux")]
const LINUX_EINTR: i32 = 4;

#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "x86",
        target_arch = "arm",
        target_arch = "riscv64",
        target_arch = "loongarch64"
    )
))]
const LINUX_MADV_DONTNEED: c_int = 4;
#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "x86",
        target_arch = "arm",
        target_arch = "riscv64",
        target_arch = "loongarch64"
    )
))]
const LINUX_MADV_PAGEOUT: c_int = 21;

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

/// Evicts clean file/code `RssFile` residency via `MADV_DONTNEED` and losslessly ages idle
/// private writable `RssAnon` pages into `zram`/swap via `MADV_PAGEOUT` without unmapping VMAs.
#[cfg(all(
    target_os = "linux",
    any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "x86",
        target_arch = "arm",
        target_arch = "riscv64",
        target_arch = "loongarch64"
    )
))]
fn evict_cold_working_set_mappings() {
    static RECLAIM_EPOCH: OnceLock<Instant> = OnceLock::new();
    static LAST_RECLAIM_MS: AtomicU64 = AtomicU64::new(0);

    let origin = RECLAIM_EPOCH.get_or_init(Instant::now);
    let now_ms = u64::try_from(origin.elapsed().as_millis())
        .unwrap_or(u64::MAX)
        .max(1);
    let prev_ms = LAST_RECLAIM_MS.load(Ordering::Acquire);
    if !should_run_vma_reclaim(prev_ms, now_ms, VMA_RECLAIM_COOLDOWN_MS) {
        return;
    }
    if LAST_RECLAIM_MS
        .compare_exchange(prev_ms, now_ms, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return;
    }

    let stack_anchor: usize = 0;
    let stack_addr = (&stack_anchor as *const usize) as usize;
    let Ok(file) = std::fs::File::open("/proc/self/maps") else {
        return;
    };
    let mut reader = io::BufReader::new(file);
    let mut line = String::with_capacity(256);
    let mut spans = Vec::with_capacity(256);
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        if let Some(span) = parse_reclaimable_vma_mapping(&line, &[stack_addr]) {
            spans.push(span);
        }
        line.clear();
    }
    drop(reader);

    let spans_buf_addr = spans.as_ptr() as usize;
    let active_addrs = [stack_addr, spans_buf_addr];

    for span in spans {
        let advice = match span.advice {
            VmaReclaimAdvice::DontNeed => LINUX_MADV_DONTNEED,
            VmaReclaimAdvice::PageOut => {
                if span_contains_any_addr(span.addr, span.len, &active_addrs) {
                    continue;
                }
                LINUX_MADV_PAGEOUT
            }
        };
        // SAFETY: `span` is page-aligned from `/proc/self/maps`. `MADV_DONTNEED` is issued only on
        // non-writable, regular disk-backed mappings (`r--p`/`r-xp`/`r--s`), dropping clean PTEs
        // without altering backing files. `MADV_PAGEOUT` is issued only on private writable `rw-p`
        // mappings outside the active stack and span buffer; Linux 5.4+ losslessly pages them out
        // and older kernels safely return `EINVAL` with zero data loss.
        unsafe {
            let _ = madvise(span.addr as *mut c_void, span.len, advice);
        }
    }
}

#[cfg(all(
    target_os = "linux",
    not(any(
        target_arch = "x86_64",
        target_arch = "aarch64",
        target_arch = "x86",
        target_arch = "arm",
        target_arch = "riscv64",
        target_arch = "loongarch64"
    ))
))]
fn evict_cold_working_set_mappings() {}

/// Reclaims unused memory pages from `mimalloc`, GNU `libc` (`malloc_trim(0)`), and cold file/code
/// and idle private writable VMA mappings back to the Linux kernel during startup trim or standby.
#[cfg(target_os = "linux")]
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

    evict_cold_working_set_mappings();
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

    #[test]
    fn counterexample_niri_wayland_mesa_llvm_fonts_and_private_heaps_reclaim_safely() {
        let active_stack_ptr: usize = 0x7fff_1001_2340;
        let excluded = [active_stack_ptr];

        // Real-world Mesa/LLVM shared library text & rodata (`RssFile` ~110 MiB on AMD 780M) and
        // CJK font/cache mappings must be evicted via `MADV_DONTNEED`.
        let llvm_text =
            "7f8a00000000-7f8a05800000 r-xp 00100000 103:02 221011 /usr/lib/libLLVM.so.19.1";
        let llvm_rodata =
            "7f8a05800000-7f8a06200000 r--p 05900000 103:02 221011 /usr/lib/libLLVM.so.19.1";
        let cjk_font = "7f8a10000000-7f8a11280000 r--p 00000000 103:02 1842901                   /usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc";
        let spaced_font = "7f8a20000000-7f8a20040000 r--s 00000000 103:02 99210 /home/alice/.local/share/fonts/JetBrains Mono Bold.TTF";
        let fc_cache = "7f8a30000000-7f8a30010000 r--s 00000000 103:02 51022 /var/cache/fontconfig/3830d5c3ddfd5cd38a049b759396e72e-le64.cache-9";

        assert_eq!(
            parse_reclaimable_vma_mapping(llvm_text, &excluded),
            Some(VmaReclaimSpan {
                addr: 0x7f8a_0000_0000,
                len: 0x0580_0000,
                advice: VmaReclaimAdvice::DontNeed,
            })
        );
        assert_eq!(
            parse_reclaimable_vma_mapping(llvm_rodata, &excluded),
            Some(VmaReclaimSpan {
                addr: 0x7f8a_0580_0000,
                len: 0x00a0_0000,
                advice: VmaReclaimAdvice::DontNeed,
            })
        );
        assert_eq!(
            parse_reclaimable_vma_mapping(cjk_font, &excluded),
            Some(VmaReclaimSpan {
                addr: 0x7f8a_1000_0000,
                len: 0x0128_0000,
                advice: VmaReclaimAdvice::DontNeed,
            })
        );
        assert_eq!(
            parse_reclaimable_vma_mapping(spaced_font, &excluded),
            Some(VmaReclaimSpan {
                addr: 0x7f8a_2000_0000,
                len: 0x0004_0000,
                advice: VmaReclaimAdvice::DontNeed,
            })
        );
        assert_eq!(
            parse_reclaimable_vma_mapping(fc_cache, &excluded),
            Some(VmaReclaimSpan {
                addr: 0x7f8a_3000_0000,
                len: 0x0001_0000,
                advice: VmaReclaimAdvice::DontNeed,
            })
        );

        // Idle private writable segments (anonymous mimalloc/glibc heap and `.so` copy-on-write
        // `.data.rel.ro`) must use lossless `MADV_PAGEOUT` — never destructive `MADV_DONTNEED`.
        let anon_heap = "7f8a40000000-7f8a42000000 rw-p 00000000 00:00 0";
        let main_heap = "55a010000000-55a010400000 rw-p 00000000 00:00 0 [heap]";
        let llvm_cow_data =
            "7f8a06200000-7f8a06800000 rw-p 06300000 103:02 221011 /usr/lib/libLLVM.so.19.1";

        for (line, expected_addr, expected_len) in [
            (anon_heap, 0x7f8a_4000_0000, 0x0200_0000),
            (main_heap, 0x55a0_1000_0000, 0x0040_0000),
            (llvm_cow_data, 0x7f8a_0620_0000, 0x0060_0000),
        ] {
            assert_eq!(
                parse_reclaimable_vma_mapping(line, &excluded),
                Some(VmaReclaimSpan {
                    addr: expected_addr,
                    len: expected_len,
                    advice: VmaReclaimAdvice::PageOut,
                })
            );
        }

        // Active stack, `[stack]`, GPU DRM/memfd/Wayland shm, SQLite `-shm` (`rw-s`), RWX JIT,
        // anonymous read-only guards, deleted mappings, and tiny `< 16 KiB` VMAs must be rejected.
        let active_stack_vma = "7fff10000000-7fff10021000 rw-p 00000000 00:00 0";
        let named_stack = "7fff20000000-7fff20021000 rw-p 00000000 00:00 0 [stack]";
        let dri_dev_ro = "7f8a70000000-7f8a71000000 r--s 100000000 00:06 412 /dev/dri/renderD128";
        let dri_dev_rw = "7f8a71000000-7f8a72000000 rw-s 100000000 00:06 412 /dev/dri/renderD128";
        let wl_shm_ro =
            "7f8a73000000-7f8a73100000 r--s 00000000 00:1a 901 /run/user/1000/wayland-0";
        let memfd_cursor =
            "7f8a74000000-7f8a74080000 rw-s 00000000 00:01 1234 /memfd:wayland-cursor (deleted)";
        let sqlite_shm = "7f8a75000000-7f8a75008000 rw-s 00000000 103:02 88811 /home/alice/.local/share/clipboardx/history.db-shm";
        let anon_ro = "7f8a60000000-7f8a60040000 r--p 00000000 00:00 0";
        let rwx_jit = "7f8a61000000-7f8a61040000 rwxp 00000000 00:00 0";
        let vdso = "7fff90000000-7fff90004000 r-xp 00000000 00:00 0 [vdso]";
        let tiny_font =
            "7f8a80000000-7f8a80002000 r--p 00000000 103:02 1842902 /usr/share/fonts/tiny.pcf";

        for rejected in [
            active_stack_vma,
            named_stack,
            dri_dev_ro,
            dri_dev_rw,
            wl_shm_ro,
            memfd_cursor,
            sqlite_shm,
            anon_ro,
            rwx_jit,
            vdso,
            tiny_font,
        ] {
            assert_eq!(
                parse_reclaimable_vma_mapping(rejected, &excluded),
                None,
                "unexpectedly reclaimed unsafe VMA: {rejected}"
            );
        }

        // Cooldown gate always permits the first pass and throttles bursts inside the window.
        assert!(should_run_vma_reclaim(0, 100, VMA_RECLAIM_COOLDOWN_MS));
        assert!(!should_run_vma_reclaim(
            1_000,
            2_499,
            VMA_RECLAIM_COOLDOWN_MS
        ));
        assert!(should_run_vma_reclaim(
            1_000,
            2_500,
            VMA_RECLAIM_COOLDOWN_MS
        ));
    }

    #[test]
    fn property_proc_maps_classifier_enforces_dontneed_and_pageout_safety_invariants() {
        const PERMS: &[&str] = &[
            "r--p", "r--s", "r-xp", "rw-p", "rw-s", "rwxp", "---p", "-w-p",
        ];
        const PATHS: &[&str] = &[
            "",
            "[heap]",
            "[anon:mimalloc]",
            "[stack]",
            "[vdso]",
            "[vvar]",
            "anon_inode:dmabuf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/lib/x86_64-linux-gnu/libvulkan_radeon.so",
            "/home/user/.cache/mesa_shader_cache_db/part0",
            "/dev/dri/card0",
            "/proc/self/mem",
            "/sys/kernel/notes",
            "/run/user/1000/wayland-shm",
            "/tmp/cbx_staging/clip.png",
            "/memfd:wayland-cursor (deleted)",
            "/usr/share/fonts/deleted_font.ttf (deleted)",
        ];

        let active_addr = 0x7f00_0002_0500_usize;
        let mut seed: u64 = 0x2208_2026_1211_9901;
        for _ in 0..1_024 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let perm = PERMS[(seed as usize) % PERMS.len()];
            let path = PATHS[((seed >> 8) as usize) % PATHS.len()];
            let inode = if (seed & 0x10000) == 0 {
                0
            } else {
                ((seed >> 20) & 0xFFFFF).max(1)
            };
            let pages = ((seed >> 40) & 0x3F) as usize;
            let start =
                0x7f00_0000_0000_usize + (((seed >> 48) as usize) & 0x3F) * PAGE_ALIGN_BYTES;
            let end = start + pages * PAGE_ALIGN_BYTES;
            let line = if path.is_empty() {
                format!("{start:x}-{end:x} {perm} 00000000 00:00 {inode}")
            } else {
                format!("{start:x}-{end:x} {perm} 00000000 103:01 {inode} {path}")
            };

            if let Some(span) = parse_reclaimable_vma_mapping(&line, &[active_addr]) {
                assert_eq!(span.addr % PAGE_ALIGN_BYTES, 0);
                assert_eq!(span.len % PAGE_ALIGN_BYTES, 0);
                assert!(span.len >= MIN_RECLAIM_SPAN_BYTES);
                assert!(!path.starts_with("/dev/"));
                assert!(!path.starts_with("/proc/"));
                assert!(!path.starts_with("/sys/"));
                assert!(!path.starts_with("/memfd:"));
                assert!(!path.ends_with(" (deleted)"));
                assert_ne!(path, "[stack]");
                assert_ne!(path, "[vdso]");
                assert_ne!(path, "[vvar]");
                assert_ne!(path, "anon_inode:dmabuf");
                match span.advice {
                    VmaReclaimAdvice::DontNeed => {
                        // Destructive `MADV_DONTNEED` must NEVER target writable or anonymous VMAs.
                        assert!(!perm.contains('w'));
                        assert!(matches!(perm, "r--p" | "r-xp" | "r--s"));
                        assert!(inode > 0);
                        assert!(path.starts_with('/'));
                        if perm == "r--s" {
                            assert!(!path.starts_with("/run/"));
                            assert!(!path.starts_with("/tmp/"));
                        }
                    }
                    VmaReclaimAdvice::PageOut => {
                        assert_eq!(perm, "rw-p");
                        assert!(!span_contains_any_addr(span.addr, span.len, &[active_addr]));
                        assert!(!path.starts_with("/run/"));
                        assert!(!path.starts_with("/tmp/"));
                    }
                }
            }
        }
    }
}
