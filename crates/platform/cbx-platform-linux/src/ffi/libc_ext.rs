//! Linux C runtime, kernel filesystem, cold `RssFile` mapping eviction, and async-signal-safe
//! `SIGTERM` shutdown helpers.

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
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
#[cfg(target_os = "linux")]
use std::thread;

const PAGE_ALIGN_BYTES: usize = 4_096;
const MIN_COLD_MAPPING_RECLAIM_BYTES: usize = 16 * 1_024;

/// Classifies whether an absolute file path from `/proc/self/maps` belongs to a cold read-only
/// asset (system font tables mapped by `fontdb`, Fontconfig/icon/shader caches, or CAS `.blob`
/// payloads) that can safely release clean `RssFile` page-cache residency via `MADV_DONTNEED`.
pub(crate) fn is_cold_readonly_asset_path(pathname: &str) -> bool {
    let path = pathname.trim();
    if !path.starts_with('/')
        || path.starts_with("/dev/")
        || path.starts_with("/proc/")
        || path.starts_with("/sys/")
        || path.ends_with(" (deleted)")
    {
        return false;
    }

    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".so") || lower.contains(".so.") {
        return false;
    }

    const COLD_EXTENSIONS: &[&str] = &[
        ".ttf", ".ttc", ".otf", ".otc", ".woff", ".woff2", ".pfb", ".pfa", ".pcf", ".bdf", ".blob",
    ];
    if COLD_EXTENSIONS.iter().any(|ext| lower.ends_with(ext)) {
        return true;
    }

    lower.contains("/fonts/")
        || lower.contains("/fontconfig/")
        || lower.contains("/mesa_shader_cache")
        || lower.ends_with("/icon-theme.cache")
        || lower.ends_with("/mime.cache")
}

/// Parses a single `/proc/self/maps` record and returns the page-aligned `(addr, len)` span when
/// the VMA is a strictly read-only, non-executable, file-backed cold asset mapping (`>= 16 KiB`).
pub(crate) fn parse_reclaimable_readonly_file_mapping(line: &str) -> Option<(usize, usize)> {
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

    if perms != "r--p" && perms != "r--s" {
        return None;
    }
    let inode = inode_str.parse::<u64>().ok()?;
    if inode == 0 {
        return None;
    }

    // Extract the remainder of the line after the 5th whitespace-delimited token so font paths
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
    if !is_cold_readonly_asset_path(pathname) {
        return None;
    }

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
    if len < MIN_COLD_MAPPING_RECLAIM_BYTES {
        return None;
    }
    Some((aligned_start, len))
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

/// Evicts clean read-only file-backed page-cache residency (`RssFile`) accumulated during startup
/// system-font scanning (`fontdb`) and shader/fontconfig cache reads without unmapping the VMAs.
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
fn evict_cold_readonly_file_mappings() {
    let Ok(file) = std::fs::File::open("/proc/self/maps") else {
        return;
    };
    let mut reader = io::BufReader::new(file);
    let mut line = String::with_capacity(256);
    let mut spans = Vec::with_capacity(64);
    while reader.read_line(&mut line).unwrap_or(0) > 0 {
        if let Some(span) = parse_reclaimable_readonly_file_mapping(&line) {
            spans.push(span);
        }
        line.clear();
    }
    drop(reader);

    for (addr, len) in spans {
        // SAFETY: `(addr, len)` is page-aligned and strictly limited to read-only, non-executable,
        // file-backed cold asset mappings (`r--p`/`r--s`). `MADV_DONTNEED` on file-backed read-only
        // mappings releases clean resident pages back to the kernel and transparently faults back
        // from disk on any future glyph or cache access without mutating process memory contents.
        unsafe {
            let _ = madvise(addr as *mut c_void, len, LINUX_MADV_DONTNEED);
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
fn evict_cold_readonly_file_mappings() {}

/// Reclaims unused memory pages from `mimalloc`, GNU `libc` (`malloc_trim(0)`), and cold read-only
/// font/cache `mmap` segments (`MADV_DONTNEED`) back to the Linux kernel after startup font
/// discovery or when entering standby.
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

    evict_cold_readonly_file_mappings();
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
    fn counterexample_niri_wayland_cjk_font_and_spaced_font_mappings_are_selected_for_dontneed() {
        // Real-world 18.5 MiB read-only Noto Sans CJK TTC mapping created by `fontdb` at startup.
        let cjk_line = "7f8a10000000-7f8a11280000 r--p 00000000 103:02 1842901                   /usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc";
        assert_eq!(
            parse_reclaimable_readonly_file_mapping(cjk_line),
            Some((0x7f8a_1000_0000, 0x0128_0000))
        );

        // User font path containing spaces and uppercase extension.
        let spaced_font = "7f8a20000000-7f8a20040000 r--s 00000000 103:02 99210 /home/alice/.local/share/fonts/JetBrains Mono Bold.TTF";
        assert_eq!(
            parse_reclaimable_readonly_file_mapping(spaced_font),
            Some((0x7f8a_2000_0000, 0x0004_0000))
        );

        // Fontconfig and Mesa shader cache read-only mappings.
        let fc_cache = "7f8a30000000-7f8a30010000 r--s 00000000 103:02 51022 /var/cache/fontconfig/3830d5c3ddfd5cd38a049b759396e72e-le64.cache-9";
        assert_eq!(
            parse_reclaimable_readonly_file_mapping(fc_cache),
            Some((0x7f8a_3000_0000, 0x0001_0000))
        );

        // Executable `.so`, writable data segments, anonymous heap, DRM GPU buffers, and tiny `< 16 KiB`
        // mappings must never be touched.
        let libc_text = "7f8a40000000-7f8a40180000 r-xp 00028000 103:02 131120 /usr/lib/libc.so.6";
        let libc_rodata =
            "7f8a40180000-7f8a401d0000 r--p 001a8000 103:02 131120 /usr/lib/libc.so.6";
        let font_rw = "7f8a50000000-7f8a50040000 rw-p 00000000 103:02 1842901 /usr/share/fonts/noto/NotoSans.ttf";
        let anon_ro = "7f8a60000000-7f8a60040000 r--p 00000000 00:00 0";
        let dri_dev = "7f8a70000000-7f8a71000000 r--s 100000000 00:06 412 /dev/dri/renderD128";
        let tiny_font =
            "7f8a80000000-7f8a80002000 r--p 00000000 103:02 1842902 /usr/share/fonts/tiny.pcf";

        for rejected in [libc_text, libc_rodata, font_rw, anon_ro, dri_dev, tiny_font] {
            assert_eq!(parse_reclaimable_readonly_file_mapping(rejected), None);
        }
    }

    #[test]
    fn property_proc_maps_readonly_filter_never_selects_writable_executable_or_shared_libs() {
        const PERMS: &[&str] = &[
            "r--p", "r--s", "rw-p", "r-xp", "rwxp", "---p", "-w-p", "rw-s",
        ];
        const PATHS: &[&str] = &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/opentype/noto/NotoSerifCJK.ttc",
            "/home/user/.cache/mesa_shader_cache_db/part0",
            "/usr/lib/x86_64-linux-gnu/libvulkan.so.1.3.280",
            "/dev/dri/card0",
            "/proc/self/mem",
            "/usr/share/fonts/deleted_font.ttf (deleted)",
            "[heap]",
        ];

        let mut seed: u64 = 0x2208_2026_1210_7741;
        for _ in 0..512 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let perm = PERMS[(seed as usize) % PERMS.len()];
            let path = PATHS[((seed >> 8) as usize) % PATHS.len()];
            let inode = if (seed & 0x10000) == 0 {
                0
            } else {
                (seed >> 20) & 0xFFFFF
            };
            let pages = ((seed >> 40) & 0x3F) as usize;
            let start =
                0x7f00_0000_0000_usize + (((seed >> 48) as usize) & 0xFF) * PAGE_ALIGN_BYTES;
            let end = start + pages * PAGE_ALIGN_BYTES;
            let line = format!("{start:x}-{end:x} {perm} 00000000 103:01 {inode} {path}");

            let parsed = parse_reclaimable_readonly_file_mapping(&line);
            if let Some((addr, len)) = parsed {
                assert!(perm == "r--p" || perm == "r--s");
                assert!(inode > 0);
                assert_eq!(addr % PAGE_ALIGN_BYTES, 0);
                assert_eq!(len % PAGE_ALIGN_BYTES, 0);
                assert!(len >= MIN_COLD_MAPPING_RECLAIM_BYTES);
                assert!(is_cold_readonly_asset_path(path));
                assert!(!path.contains(".so"));
                assert!(!path.starts_with("/dev/"));
            }
        }
    }
}
