//! Safe streaming `.tar.gz` extraction and two-phase transactional paired binary replacement
//! for writable Linux dual-binary (`clipboardx` + `clipboardx-daemon`) installations.

use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};

use cbx_model::UpdaterError;
use flate2::read::GzDecoder;

use crate::installer::{
    MAX_EXTRACTED_BINARY_BYTES, backup_path_for, copy_then_atomic_rename,
    copy_then_atomic_rename_preserving_source, ensure_executable_permissions, existing_unix_mode,
    has_msi_ole2_magic, next_temp_id, sanitize_tag,
};

const TAR_BLOCK_SIZE: usize = 512;
const MAX_TAR_ENTRIES: usize = 256;
const MAX_TAR_METADATA_BYTES: usize = 64 * 1024;
const MAX_TOTAL_EXTRACTED_BYTES: u64 = MAX_EXTRACTED_BINARY_BYTES.saturating_mul(2);

/// Stages both `primary_name` and `daemon_name` from a verified `.tar.gz` archive into a fresh
/// `staged-dual-*` directory under `staging_dir`, enforcing checksum, path-traversal, symlink,
/// and extraction-bomb guards before granting executable permissions.
pub(crate) fn stage_dual_binary_tarball(
    artifact_path: &Path,
    staging_dir: &Path,
    version: &str,
    primary_name: &str,
    daemon_name: &str,
) -> Result<(PathBuf, PathBuf, PathBuf), UpdaterError> {
    stage_dual_binary_tarball_with_limit(
        artifact_path,
        staging_dir,
        version,
        primary_name,
        daemon_name,
        MAX_EXTRACTED_BINARY_BYTES,
    )
}

fn stage_dual_binary_tarball_with_limit(
    artifact_path: &Path,
    staging_dir: &Path,
    version: &str,
    primary_name: &str,
    daemon_name: &str,
    max_single_bytes: u64,
) -> Result<(PathBuf, PathBuf, PathBuf), UpdaterError> {
    if !is_gzip_archive(artifact_path)? {
        return Err(UpdaterError::Install(
            "expected a .tar.gz release archive for dual-binary update".to_owned(),
        ));
    }

    fs::create_dir_all(staging_dir).map_err(|err| UpdaterError::Install(err.to_string()))?;
    let (pid, seq) = next_temp_id();
    let staging_root =
        staging_dir.join(format!("staged-dual-{}-{pid}-{seq}", sanitize_tag(version)));
    let _ = fs::remove_dir_all(&staging_root);
    fs::create_dir_all(&staging_root).map_err(|err| UpdaterError::Install(err.to_string()))?;

    let primary_dest = staging_root.join(primary_name);
    let daemon_dest = staging_root.join(daemon_name);

    let extract_res = extract_dual_binaries_from_tar_gz(
        artifact_path,
        primary_name,
        &primary_dest,
        daemon_name,
        &daemon_dest,
        max_single_bytes,
    );
    if let Err(err) = extract_res {
        let _ = fs::remove_dir_all(&staging_root);
        return Err(err);
    }

    if let Err(err) = ensure_executable_permissions(&primary_dest, None)
        .and_then(|()| ensure_executable_permissions(&daemon_dest, None))
    {
        let _ = fs::remove_dir_all(&staging_root);
        return Err(err);
    }

    Ok((staging_root, primary_dest, daemon_dest))
}

/// Returns `true` when `path` starts with the standard gzip two-byte header (`0x1f 0x8b`).
pub(crate) fn is_gzip_archive(path: &Path) -> Result<bool, UpdaterError> {
    let mut file = File::open(path).map_err(|err| UpdaterError::Install(err.to_string()))?;
    let mut magic = [0u8; 2];
    let n = file
        .read(&mut magic)
        .map_err(|err| UpdaterError::Install(err.to_string()))?;
    Ok(n == 2 && magic == [0x1f, 0x8b])
}

fn extract_dual_binaries_from_tar_gz(
    archive_path: &Path,
    primary_name: &str,
    primary_dest: &Path,
    daemon_name: &str,
    daemon_dest: &Path,
    max_single_bytes: u64,
) -> Result<(), UpdaterError> {
    let file = File::open(archive_path).map_err(|err| UpdaterError::Install(err.to_string()))?;
    let mut reader = GzDecoder::new(file);

    let mut found_primary = false;
    let mut found_daemon = false;
    let mut total_extracted: u64 = 0;
    let mut entries_seen: usize = 0;
    let mut pending_long_name: Option<String> = None;
    let mut header = [0u8; TAR_BLOCK_SIZE];

    loop {
        if !read_tar_header_block(&mut reader, &mut header)? {
            break;
        }
        if header.iter().all(|&b| b == 0) {
            break;
        }
        entries_seen = entries_seen.saturating_add(1);
        if entries_seen > MAX_TAR_ENTRIES {
            return Err(UpdaterError::Install(
                "release tarball exceeds maximum permitted entry count".to_owned(),
            ));
        }

        verify_tar_header_checksum(&header)?;
        let size = parse_tar_octal(&header[124..136])?;
        let typeflag = header[156];
        let padded_size = round_up_tar_block(size)?;
        total_extracted = total_extracted.saturating_add(size);
        if total_extracted > MAX_TOTAL_EXTRACTED_BYTES {
            return Err(UpdaterError::Install(
                "release tarball exceeds total extraction budget".to_owned(),
            ));
        }

        match typeflag {
            // GNU LongName (`L`) supplies the full path for the immediately following entry.
            b'L' => {
                let bytes = read_bounded_metadata(&mut reader, size, padded_size)?;
                let raw_name = trim_nul_bytes(&bytes);
                let name = std::str::from_utf8(raw_name).map_err(|_| {
                    UpdaterError::Install("invalid UTF-8 filename in release tarball".to_owned())
                })?;
                pending_long_name = Some(name.to_owned());
                continue;
            }
            // PAX extended header (`x` / `g`) — extract optional `path=` record safely.
            b'x' | b'g' => {
                let bytes = read_bounded_metadata(&mut reader, size, padded_size)?;
                if typeflag == b'x'
                    && let Some(pax_path) = parse_pax_path_record(&bytes)
                {
                    pending_long_name = Some(pax_path);
                }
                continue;
            }
            // Explicit security reject for symlinks, hardlinks, FIFOs, and device nodes.
            b'1' | b'2' | b'3' | b'4' | b'6' => {
                return Err(UpdaterError::Install(
                    "release tarball contains forbidden link or device entry".to_owned(),
                ));
            }
            // Directory entries are permitted only when their relative path is traversal-free.
            b'5' => {
                let entry_path = resolve_tar_entry_path(&header, pending_long_name.take())?;
                validate_safe_tar_path(&entry_path)?;
                discard_exact(&mut reader, padded_size)?;
                continue;
            }
            // Regular file (`0` or NUL).
            0 | b'0' => {}
            other => {
                return Err(UpdaterError::Install(format!(
                    "release tarball contains unsupported entry type 0x{other:02x}"
                )));
            }
        }

        let entry_path = resolve_tar_entry_path(&header, pending_long_name.take())?;
        let leaf_name = validate_safe_tar_path(&entry_path)?;

        let dest_slot = if leaf_name == primary_name {
            if found_primary {
                return Err(UpdaterError::Install(format!(
                    "duplicate `{primary_name}` entry in release tarball"
                )));
            }
            found_primary = true;
            Some(primary_dest)
        } else if leaf_name == daemon_name {
            if found_daemon {
                return Err(UpdaterError::Install(format!(
                    "duplicate `{daemon_name}` entry in release tarball"
                )));
            }
            found_daemon = true;
            Some(daemon_dest)
        } else {
            None
        };

        if let Some(dest) = dest_slot {
            if size == 0 {
                return Err(UpdaterError::Install(format!(
                    "release tarball entry `{leaf_name}` is empty"
                )));
            }
            if size > max_single_bytes {
                return Err(UpdaterError::Install(format!(
                    "release tarball entry `{leaf_name}` exceeds maximum permitted size"
                )));
            }
            copy_exact_to_file(&mut reader, dest, size)?;
            let pad = padded_size.saturating_sub(size);
            if pad > 0 {
                discard_exact(&mut reader, pad)?;
            }
        } else {
            discard_exact(&mut reader, padded_size)?;
        }
    }

    if !found_primary || !found_daemon {
        return Err(UpdaterError::Install(format!(
            "release tarball is missing required dual binaries (`{primary_name}` and `{daemon_name}`)"
        )));
    }
    Ok(())
}

fn read_tar_header_block<R: Read>(
    reader: &mut R,
    buf: &mut [u8; TAR_BLOCK_SIZE],
) -> Result<bool, UpdaterError> {
    let mut filled = 0usize;
    while filled < TAR_BLOCK_SIZE {
        let n = reader.read(&mut buf[filled..]).map_err(|err| {
            UpdaterError::Install(format!("failed to read release tarball: {err}"))
        })?;
        if n == 0 {
            if filled == 0 {
                return Ok(false);
            }
            return Err(UpdaterError::Install(
                "truncated tar header in release archive".to_owned(),
            ));
        }
        filled += n;
    }
    Ok(true)
}

fn verify_tar_header_checksum(header: &[u8; TAR_BLOCK_SIZE]) -> Result<(), UpdaterError> {
    let expected = parse_tar_octal(&header[148..156])?;
    let mut unsigned_sum: u64 = 0;
    for (idx, &byte) in header.iter().enumerate() {
        let contribution = if (148..156).contains(&idx) {
            u64::from(b' ')
        } else {
            u64::from(byte)
        };
        unsigned_sum = unsigned_sum.saturating_add(contribution);
    }
    if unsigned_sum != expected {
        return Err(UpdaterError::Install(
            "invalid tar header checksum in release archive".to_owned(),
        ));
    }
    Ok(())
}

fn parse_tar_octal(field: &[u8]) -> Result<u64, UpdaterError> {
    let trimmed = field
        .iter()
        .copied()
        .take_while(|&b| b != 0)
        .collect::<Vec<u8>>();
    let s = std::str::from_utf8(&trimmed)
        .map_err(|_| UpdaterError::Install("non-UTF-8 numeric field in tar header".to_owned()))?
        .trim();
    if s.is_empty() {
        return Ok(0);
    }
    u64::from_str_radix(s, 8)
        .map_err(|_| UpdaterError::Install(format!("invalid octal field `{s}` in tar header")))
}

fn round_up_tar_block(size: u64) -> Result<u64, UpdaterError> {
    let rem = size % (TAR_BLOCK_SIZE as u64);
    if rem == 0 {
        Ok(size)
    } else {
        size.checked_add((TAR_BLOCK_SIZE as u64) - rem)
            .ok_or_else(|| UpdaterError::Install("tar entry size overflow".to_owned()))
    }
}

fn read_bounded_metadata<R: Read>(
    reader: &mut R,
    size: u64,
    padded_size: u64,
) -> Result<Vec<u8>, UpdaterError> {
    if size > MAX_TAR_METADATA_BYTES as u64 {
        return Err(UpdaterError::Install(
            "tar metadata header exceeds maximum permitted size".to_owned(),
        ));
    }
    let mut out = vec![0u8; size as usize];
    reader
        .read_exact(&mut out)
        .map_err(|err| UpdaterError::Install(format!("truncated tar metadata: {err}")))?;
    let pad = padded_size.saturating_sub(size);
    if pad > 0 {
        discard_exact(reader, pad)?;
    }
    Ok(out)
}

fn parse_pax_path_record(bytes: &[u8]) -> Option<String> {
    let text = std::str::from_utf8(bytes).ok()?;
    for line in text.lines() {
        let (_, rest) = line.split_once(' ')?;
        if let Some(path) = rest.strip_prefix("path=") {
            return Some(path.to_owned());
        }
    }
    None
}

fn trim_nul_bytes(bytes: &[u8]) -> &[u8] {
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(bytes.len());
    &bytes[..end]
}

fn resolve_tar_entry_path(
    header: &[u8; TAR_BLOCK_SIZE],
    override_name: Option<String>,
) -> Result<String, UpdaterError> {
    if let Some(name) = override_name {
        return Ok(name);
    }
    let name_bytes = trim_nul_bytes(&header[0..100]);
    let name = std::str::from_utf8(name_bytes)
        .map_err(|_| UpdaterError::Install("invalid UTF-8 tar entry name".to_owned()))?;
    let prefix_bytes = trim_nul_bytes(&header[345..500]);
    let prefix = std::str::from_utf8(prefix_bytes)
        .map_err(|_| UpdaterError::Install("invalid UTF-8 tar entry prefix".to_owned()))?;
    if prefix.is_empty() {
        Ok(name.to_owned())
    } else {
        Ok(format!("{prefix}/{name}"))
    }
}

fn validate_safe_tar_path(raw: &str) -> Result<String, UpdaterError> {
    if raw.is_empty() || raw.contains('\0') || raw.contains('\\') || raw.starts_with('/') {
        return Err(UpdaterError::Install(format!(
            "unsafe path `{raw}` in release tarball"
        )));
    }
    let mut last_normal: Option<String> = None;
    for comp in Path::new(raw).components() {
        match comp {
            Component::CurDir => {}
            Component::Normal(seg) => {
                let s = seg.to_str().ok_or_else(|| {
                    UpdaterError::Install("non-UTF-8 path component in release tarball".to_owned())
                })?;
                last_normal = Some(s.to_owned());
            }
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(UpdaterError::Install(format!(
                    "path traversal component detected in release tarball entry `{raw}`"
                )));
            }
        }
    }
    last_normal.ok_or_else(|| {
        UpdaterError::Install(format!("empty normalized path `{raw}` in release tarball"))
    })
}

fn copy_exact_to_file<R: Read>(reader: &mut R, dest: &Path, size: u64) -> Result<(), UpdaterError> {
    let mut out = File::create(dest).map_err(|err| UpdaterError::Install(err.to_string()))?;
    let mut remaining = size;
    let mut buf = [0u8; 32 * 1024];
    while remaining > 0 {
        let want = (remaining as usize).min(buf.len());
        let n = reader
            .read(&mut buf[..want])
            .map_err(|err| UpdaterError::Install(format!("failed to decompress tarball: {err}")))?;
        if n == 0 {
            let _ = fs::remove_file(dest);
            return Err(UpdaterError::Install(
                "unexpected EOF while extracting release tarball".to_owned(),
            ));
        }
        out.write_all(&buf[..n])
            .map_err(|err| UpdaterError::Install(err.to_string()))?;
        remaining -= n as u64;
    }
    out.sync_all()
        .map_err(|err| UpdaterError::Install(err.to_string()))?;
    Ok(())
}

fn discard_exact<R: Read>(reader: &mut R, mut remaining: u64) -> Result<(), UpdaterError> {
    let mut buf = [0u8; 16 * 1024];
    while remaining > 0 {
        let want = (remaining as usize).min(buf.len());
        let n = reader.read(&mut buf[..want]).map_err(|err| {
            UpdaterError::Install(format!("failed to read release tarball: {err}"))
        })?;
        if n == 0 {
            return Err(UpdaterError::Install(
                "unexpected EOF while skipping release tarball padding".to_owned(),
            ));
        }
        remaining -= n as u64;
    }
    Ok(())
}

/// Atomically replaces a paired `(target_primary, target_daemon)` installation with
/// `(staged_primary, staged_daemon)` while keeping both live launch paths continuously present
/// on disk at every step (prepare permissions -> non-destructive `.old` snapshot backups ->
/// atomic overwrite swap), rolling back the primary executable in place if installing the daemon
/// fails.
pub fn apply_atomic_dual_binary_replacement(
    staged_primary: &Path,
    staged_daemon: &Path,
    target_primary: &Path,
    target_daemon: &Path,
) -> Result<(PathBuf, PathBuf), UpdaterError> {
    validate_staged_binary_file(staged_primary, "primary")?;
    validate_staged_binary_file(staged_daemon, "daemon")?;

    let primary_mode = existing_unix_mode(target_primary);
    let daemon_mode = existing_unix_mode(target_daemon);
    let primary_backup = backup_path_for(target_primary);
    let daemon_backup = backup_path_for(target_daemon);
    let _ = fs::remove_file(&primary_backup);
    let _ = fs::remove_file(&daemon_backup);

    apply_atomic_dual_binary_replacement_with_ops(
        DualSwapPaths {
            staged_primary,
            staged_daemon,
            target_primary,
            target_daemon,
            primary_backup: &primary_backup,
            daemon_backup: &daemon_backup,
            primary_mode,
            daemon_mode,
        },
        ensure_executable_permissions,
        snapshot_live_binary_to_backup,
        |staged, target, mode| match fs::rename(staged, target) {
            Ok(()) => Ok(()),
            Err(_) => copy_then_atomic_rename(staged, target, mode),
        },
        |backup, target| fs::rename(backup, target),
        |backup| fs::remove_file(backup),
    )?;
    Ok((primary_backup, daemon_backup))
}

/// Snapshots a live executable to its sibling `.old` backup path without ever unlinking or
/// moving the live launch path. Prefers an instant zero-copy `hard_link` to the same inode and
/// falls back to copying into a sibling temporary file followed by atomic rename when the
/// underlying filesystem does not support hard links.
fn snapshot_live_binary_to_backup(live: &Path, backup: &Path) -> io::Result<()> {
    let _ = fs::remove_file(backup);
    if fs::hard_link(live, backup).is_ok() {
        return Ok(());
    }
    // Snapshot semantics: copy the live executable without unlinking it, so a later failed
    // second snapshot or replacement cannot leave both live and backup paths missing.
    copy_then_atomic_rename_preserving_source(live, backup, existing_unix_mode(live))
}

fn validate_staged_binary_file(path: &Path, role: &str) -> Result<(), UpdaterError> {
    let meta = fs::metadata(path).map_err(|err| {
        UpdaterError::Install(format!("staged {role} binary inaccessible: {err}"))
    })?;
    if meta.len() == 0 {
        return Err(UpdaterError::Install(format!(
            "staged {role} binary is empty"
        )));
    }
    if has_msi_ole2_magic(path) {
        return Err(UpdaterError::Install(format!(
            "refusing to overwrite {role} executable with an MSI package"
        )));
    }
    Ok(())
}

struct DualSwapPaths<'a> {
    staged_primary: &'a Path,
    staged_daemon: &'a Path,
    target_primary: &'a Path,
    target_daemon: &'a Path,
    primary_backup: &'a Path,
    daemon_backup: &'a Path,
    primary_mode: Option<u32>,
    daemon_mode: Option<u32>,
}

fn apply_atomic_dual_binary_replacement_with_ops(
    paths: DualSwapPaths<'_>,
    mut prepare_permissions: impl FnMut(&Path, Option<u32>) -> Result<(), UpdaterError>,
    mut snapshot_backup: impl FnMut(&Path, &Path) -> io::Result<()>,
    mut install_replacement: impl FnMut(&Path, &Path, Option<u32>) -> io::Result<()>,
    mut restore_backup: impl FnMut(&Path, &Path) -> io::Result<()>,
    mut cleanup_backup: impl FnMut(&Path) -> io::Result<()>,
) -> Result<(), UpdaterError> {
    // Verify and apply executable permissions on BOTH staged binaries before mutating live paths.
    prepare_permissions(paths.staged_primary, paths.primary_mode)?;
    prepare_permissions(paths.staged_daemon, paths.daemon_mode)?;

    // Snapshot both live binaries to `.old` backups non-destructively so both normal launch paths
    // remain continuously present on disk even if the process is terminated mid-update.
    snapshot_backup(paths.target_primary, paths.primary_backup).map_err(|err| {
        UpdaterError::Install(format!(
            "cannot snapshot current primary executable backup (check folder write permissions): {err}"
        ))
    })?;
    if let Err(err) = snapshot_backup(paths.target_daemon, paths.daemon_backup) {
        let _ = cleanup_backup(paths.primary_backup);
        return Err(UpdaterError::Install(format!(
            "cannot snapshot current daemon executable backup (live executables unchanged): {err}"
        )));
    }

    // Atomically overwrite the daemon executable FIRST before updating the primary UI executable.
    // If the process terminates between the two overwrites during an upgrade from an older daemon,
    // the next startup executes the NEW daemon (carrying version-gated backup cleanup) rather than
    // an older daemon that could prematurely delete `.old` backups before UI handshake verification.
    if let Err(err) =
        install_replacement(paths.staged_daemon, paths.target_daemon, paths.daemon_mode)
    {
        let _ = cleanup_backup(paths.primary_backup);
        let _ = cleanup_backup(paths.daemon_backup);
        return Err(UpdaterError::Install(format!(
            "failed to install updated daemon binary (live executables unchanged): {err}"
        )));
    }

    // Atomically overwrite the primary UI executable. If this fails, atomically rename
    // `daemon_backup` back over `target_daemon` without unlinking `target_daemon` first so
    // both launch paths remain continuously present and version-locked on the previous release.
    if let Err(err) = install_replacement(
        paths.staged_primary,
        paths.target_primary,
        paths.primary_mode,
    ) {
        let rb_daemon = restore_backup(paths.daemon_backup, paths.target_daemon);
        let _ = cleanup_backup(paths.primary_backup);
        return match rb_daemon {
            Ok(()) => Err(UpdaterError::Install(format!(
                "failed to install updated primary binary (restored previous daemon executable; primary unchanged): {err}"
            ))),
            Err(rb_err) => Err(UpdaterError::Install(format!(
                "failed to install updated primary binary ({err}); daemon rollback from {} also failed ({rb_err})",
                paths.daemon_backup.display()
            ))),
        };
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use flate2::Compression;
    use flate2::write::GzEncoder;

    use super::*;

    fn make_dual_tar_test_dir(tag: &str) -> PathBuf {
        let (pid, seq) = next_temp_id();
        let dir = std::env::temp_dir().join(format!(
            "cbx-dual-tar-{tag}-{pid}-{seq}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = fs::remove_dir_all(&dir);
        let _ = fs::create_dir_all(&dir);
        dir
    }

    fn append_tar_entry(out: &mut Vec<u8>, name: &str, typeflag: u8, payload: &[u8]) {
        let mut header = [0u8; TAR_BLOCK_SIZE];
        let name_bytes = name.as_bytes();
        let len = name_bytes.len().min(100);
        header[..len].copy_from_slice(&name_bytes[..len]);
        header[100..108].copy_from_slice(b"0000755\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{:011o}\0", payload.len());
        header[124..136].copy_from_slice(size_oct.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].copy_from_slice(b"        ");
        header[156] = typeflag;
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");

        let sum: u64 = header.iter().map(|&b| u64::from(b)).sum();
        let cksum = format!("{sum:06o}\0 ");
        header[148..156].copy_from_slice(cksum.as_bytes());

        out.extend_from_slice(&header);
        out.extend_from_slice(payload);
        let rem = payload.len() % TAR_BLOCK_SIZE;
        if rem != 0 {
            out.resize(out.len() + (TAR_BLOCK_SIZE - rem), 0);
        }
    }

    pub(crate) fn build_test_tar_gz(path: &Path, entries: &[(&str, u8, &[u8])]) {
        let mut raw_tar = Vec::new();
        for &(name, typeflag, payload) in entries {
            append_tar_entry(&mut raw_tar, name, typeflag, payload);
        }
        raw_tar.resize(raw_tar.len() + TAR_BLOCK_SIZE * 2, 0);

        let file = File::create(path).unwrap_or_else(|e| panic!("create tar.gz failed: {e}"));
        let mut enc = GzEncoder::new(file, Compression::fast());
        assert!(enc.write_all(&raw_tar).is_ok());
        assert!(enc.finish().is_ok());
    }

    #[test]
    fn counterexample_dual_tarball_extracts_both_binaries_and_rejects_missing_or_unsafe_entries() {
        let root = make_dual_tar_test_dir("extract-guard");
        let staging = root.join("updates");

        // 1. Valid dual-binary archive succeeds and stages both executables.
        let valid_tar = root.join("valid.tar.gz");
        build_test_tar_gz(
            &valid_tar,
            &[
                ("clipboardx", b'0', b"ELF-UI-V2"),
                ("clipboardx-daemon", b'0', b"ELF-DAEMON-V2"),
            ],
        );
        let staged = stage_dual_binary_tarball(
            &valid_tar,
            &staging,
            "0.8.23",
            "clipboardx",
            "clipboardx-daemon",
        );
        assert!(staged.is_ok(), "valid dual tarball must stage: {staged:?}");
        if let Ok((stage_root, ui, daemon)) = staged {
            assert_eq!(fs::read(&ui).ok().as_deref(), Some(b"ELF-UI-V2".as_slice()));
            assert_eq!(
                fs::read(&daemon).ok().as_deref(),
                Some(b"ELF-DAEMON-V2".as_slice())
            );
            assert!(
                stage_root
                    .file_name()
                    .and_then(|n| n.to_str())
                    .is_some_and(|n| n.starts_with("staged-dual-"))
            );
        }

        // 2. Missing daemon binary is rejected cleanly.
        let partial_tar = root.join("partial.tar.gz");
        build_test_tar_gz(&partial_tar, &[("clipboardx", b'0', b"ELF-UI-ONLY")]);
        assert!(
            stage_dual_binary_tarball(
                &partial_tar,
                &staging,
                "0.8.23",
                "clipboardx",
                "clipboardx-daemon",
            )
            .is_err()
        );

        // 3. Symlink entry is rejected before touching disk.
        let symlink_tar = root.join("symlink.tar.gz");
        build_test_tar_gz(
            &symlink_tar,
            &[
                ("clipboardx", b'2', b""),
                ("clipboardx-daemon", b'0', b"ELF-DAEMON-V2"),
            ],
        );
        assert!(
            stage_dual_binary_tarball(
                &symlink_tar,
                &staging,
                "0.8.23",
                "clipboardx",
                "clipboardx-daemon",
            )
            .is_err()
        );

        // 4. Path traversal (`../clipboardx`) is rejected.
        let traversal_tar = root.join("traversal.tar.gz");
        build_test_tar_gz(
            &traversal_tar,
            &[
                ("../clipboardx", b'0', b"EVIL"),
                ("clipboardx-daemon", b'0', b"ELF-DAEMON-V2"),
            ],
        );
        assert!(
            stage_dual_binary_tarball(
                &traversal_tar,
                &staging,
                "0.8.23",
                "clipboardx",
                "clipboardx-daemon",
            )
            .is_err()
        );

        // 5. Extraction bomb exceeding single-binary cap is rejected.
        let bomb_tar = root.join("bomb.tar.gz");
        build_test_tar_gz(
            &bomb_tar,
            &[
                ("clipboardx", b'0', &[0x41u8; 4096]),
                ("clipboardx-daemon", b'0', b"SMALL"),
            ],
        );
        assert!(
            stage_dual_binary_tarball_with_limit(
                &bomb_tar,
                &staging,
                "0.8.23",
                "clipboardx",
                "clipboardx-daemon",
                1024,
            )
            .is_err()
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn counterexample_dual_binary_swap_never_removes_live_paths_before_replacement() {
        let root = make_dual_tar_test_dir("dual-crash-window");
        let target_ui = root.join("clipboardx");
        let target_daemon = root.join("clipboardx-daemon");
        let staged_ui = root.join("staged-ui");
        let staged_daemon = root.join("staged-daemon");
        let backup_ui = backup_path_for(&target_ui);
        let backup_daemon = backup_path_for(&target_daemon);

        assert!(fs::write(&target_ui, b"UI-V1").is_ok());
        assert!(fs::write(&target_daemon, b"DAEMON-V1").is_ok());
        assert!(fs::write(&staged_ui, b"UI-V2").is_ok());
        assert!(fs::write(&staged_daemon, b"DAEMON-V2").is_ok());

        // Simulate abrupt termination right after both `.old` snapshots complete and before the
        // first replacement begins: both live launch paths must still exist with V1 intact.
        let snapshot_count = std::cell::Cell::new(0usize);
        let aborted = apply_atomic_dual_binary_replacement_with_ops(
            DualSwapPaths {
                staged_primary: &staged_ui,
                staged_daemon: &staged_daemon,
                target_primary: &target_ui,
                target_daemon: &target_daemon,
                primary_backup: &backup_ui,
                daemon_backup: &backup_daemon,
                primary_mode: None,
                daemon_mode: None,
            },
            |_, _| Ok(()),
            |live, backup| {
                snapshot_live_binary_to_backup(live, backup)?;
                let n = snapshot_count.get() + 1;
                snapshot_count.set(n);
                assert!(
                    target_ui.is_file() && target_daemon.is_file(),
                    "both live launch paths must remain present immediately after backup #{n}"
                );
                Ok(())
            },
            |_, _, _| {
                assert_eq!(snapshot_count.get(), 2);
                assert_eq!(
                    fs::read(&target_ui).ok().as_deref(),
                    Some(b"UI-V1".as_slice())
                );
                assert_eq!(
                    fs::read(&target_daemon).ok().as_deref(),
                    Some(b"DAEMON-V1".as_slice())
                );
                assert_eq!(
                    fs::read(&backup_ui).ok().as_deref(),
                    Some(b"UI-V1".as_slice())
                );
                assert_eq!(
                    fs::read(&backup_daemon).ok().as_deref(),
                    Some(b"DAEMON-V1".as_slice())
                );
                Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "simulated crash before primary overwrite",
                ))
            },
            |backup, target| fs::rename(backup, target),
            |backup| fs::remove_file(backup),
        );
        assert!(aborted.is_err());
        assert_eq!(
            fs::read(&target_ui).ok().as_deref(),
            Some(b"UI-V1".as_slice())
        );
        assert_eq!(
            fs::read(&target_daemon).ok().as_deref(),
            Some(b"DAEMON-V1".as_slice())
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn counterexample_dual_binary_swap_rolls_back_both_when_second_install_fails() {
        let root = make_dual_tar_test_dir("dual-rollback");
        let target_ui = root.join("clipboardx");
        let target_daemon = root.join("clipboardx-daemon");
        let staged_ui = root.join("staged-ui");
        let staged_daemon = root.join("staged-daemon");
        let backup_ui = backup_path_for(&target_ui);
        let backup_daemon = backup_path_for(&target_daemon);

        assert!(fs::write(&target_ui, b"UI-V1").is_ok());
        assert!(fs::write(&target_daemon, b"DAEMON-V1").is_ok());
        assert!(fs::write(&staged_ui, b"UI-V2").is_ok());
        assert!(fs::write(&staged_daemon, b"DAEMON-V2").is_ok());

        let mut install_targets: Vec<PathBuf> = Vec::new();
        let err = apply_atomic_dual_binary_replacement_with_ops(
            DualSwapPaths {
                staged_primary: &staged_ui,
                staged_daemon: &staged_daemon,
                target_primary: &target_ui,
                target_daemon: &target_daemon,
                primary_backup: &backup_ui,
                daemon_backup: &backup_daemon,
                primary_mode: None,
                daemon_mode: None,
            },
            |_, _| Ok(()),
            snapshot_live_binary_to_backup,
            |staged, target, _| {
                install_targets.push(target.to_path_buf());
                if install_targets.len() == 2 {
                    Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "simulated primary install failure",
                    ))
                } else {
                    fs::rename(staged, target)
                }
            },
            |backup, target| {
                assert!(
                    target.is_file(),
                    "rollback must overwrite target atomically without unlinking it first"
                );
                fs::rename(backup, target)
            },
            |backup| fs::remove_file(backup),
        );
        assert!(err.is_err());
        assert_eq!(
            install_targets,
            vec![target_daemon.clone(), target_ui.clone()],
            "dual swap must overwrite daemon before primary so any mid-swap crash boots the new daemon"
        );
        let msg = format!("{err:?}");
        assert!(msg.contains("restored previous daemon executable"), "{msg}");
        assert_eq!(
            fs::read(&target_ui).ok().as_deref(),
            Some(b"UI-V1".as_slice())
        );
        assert_eq!(
            fs::read(&target_daemon).ok().as_deref(),
            Some(b"DAEMON-V1".as_slice())
        );

        let _ = fs::remove_dir_all(&root);
    }

    #[test]
    fn counterexample_dual_binary_swap_surfaces_explicit_error_when_rollback_also_fails() {
        let root = make_dual_tar_test_dir("dual-double-fail");
        let target_ui = root.join("clipboardx");
        let target_daemon = root.join("clipboardx-daemon");
        let staged_ui = root.join("staged-ui");
        let staged_daemon = root.join("staged-daemon");
        let backup_ui = backup_path_for(&target_ui);
        let backup_daemon = backup_path_for(&target_daemon);

        assert!(fs::write(&target_ui, b"UI-V1").is_ok());
        assert!(fs::write(&target_daemon, b"DAEMON-V1").is_ok());
        assert!(fs::write(&staged_ui, b"UI-V2").is_ok());
        assert!(fs::write(&staged_daemon, b"DAEMON-V2").is_ok());

        let mut install_calls = 0usize;
        let err = apply_atomic_dual_binary_replacement_with_ops(
            DualSwapPaths {
                staged_primary: &staged_ui,
                staged_daemon: &staged_daemon,
                target_primary: &target_ui,
                target_daemon: &target_daemon,
                primary_backup: &backup_ui,
                daemon_backup: &backup_daemon,
                primary_mode: None,
                daemon_mode: None,
            },
            |_, _| Ok(()),
            snapshot_live_binary_to_backup,
            |staged, target, _| {
                install_calls += 1;
                if install_calls == 1 {
                    fs::rename(staged, target)
                } else {
                    Err(io::Error::other("simulated primary install failure"))
                }
            },
            |_, _| {
                Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "rollback denied",
                ))
            },
            |backup| fs::remove_file(backup),
        );
        let msg = format!("{err:?}");
        assert!(msg.contains("daemon rollback from"), "{msg}");
        assert!(msg.contains("clipboardx-daemon.old"), "{msg}");
        assert!(msg.contains("rollback denied"), "{msg}");

        let _ = fs::remove_dir_all(&root);
    }
}
