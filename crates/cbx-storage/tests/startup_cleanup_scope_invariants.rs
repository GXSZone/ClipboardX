//! Discriminating regression and property tests for startup temporary-file cleanup scope,
//! CAS shard ownership, symlink/junction redirect defenses, active-writer protection,
//! clock-skew protection, fail-safe pending scans, and mid-scan path-replacement checks.

use std::cell::Cell;
use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

use cbx_config::fs_atomic::{
    KNOWN_DATA_DIR_ATOMIC_BASENAMES, SweepStatus, is_valid_blob_hash_hex, is_valid_hex_shard_name,
    parse_atomic_temp_filename, parse_cas_blob_temp_filename, sweep_owned_temp_files_in_dir,
    sweep_owned_temp_files_in_dir_with_hook, sweep_stale_temp_files, unique_temp_path,
};
use cbx_storage::{BlobStore, CasRecoveryStatus, HistoryStore};

type TestResult = Result<(), Box<dyn std::error::Error>>;

struct SandboxDir {
    path: PathBuf,
    redirect_links: Vec<PathBuf>,
}

impl SandboxDir {
    fn new(tag: &str) -> std::io::Result<Self> {
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let path = std::env::temp_dir().join(format!(
            "cbx_cleanup_scope_{tag}_{}_{}_{}",
            std::process::id(),
            SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed),
            SystemTime::now()
                .duration_since(SystemTime::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        fs::create_dir_all(&path)?;
        Ok(Self {
            path,
            redirect_links: Vec::new(),
        })
    }

    fn path(&self) -> &Path {
        &self.path
    }

    fn create_dir_redirect(&mut self, link: &Path, target: &Path) -> std::io::Result<()> {
        if let Some(parent) = link.parent() {
            fs::create_dir_all(parent)?;
        }
        create_dir_redirect_os(link, target)?;
        self.redirect_links.push(link.to_path_buf());
        Ok(())
    }
}

impl Drop for SandboxDir {
    fn drop(&mut self) {
        // Remove redirect links (junctions/symlinks) first without recursing into their targets.
        for link in self.redirect_links.iter().rev() {
            let _ = remove_dir_redirect_os(link);
        }
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[cfg(windows)]
fn create_dir_redirect_os(link: &Path, target: &Path) -> std::io::Result<()> {
    let output = std::process::Command::new("cmd")
        .arg("/C")
        .arg("mklink")
        .arg("/J")
        .arg(link)
        .arg(target)
        .output()?;
    if !output.status.success() {
        return Err(std::io::Error::other(format!(
            "mklink /J failed: {}",
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(())
}

#[cfg(unix)]
fn create_dir_redirect_os(link: &Path, target: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn remove_dir_redirect_os(link: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(link).is_ok() {
        fs::remove_dir(link)
    } else {
        Ok(())
    }
}

#[cfg(unix)]
fn remove_dir_redirect_os(link: &Path) -> std::io::Result<()> {
    if fs::symlink_metadata(link).is_ok() {
        fs::remove_file(link)
    } else {
        Ok(())
    }
}

fn make_hash(prefix: &str, fill: char) -> String {
    assert_eq!(prefix.len(), 2);
    let mut out = String::with_capacity(64);
    out.push_str(prefix);
    for _ in 0..62 {
        out.push(fill);
    }
    out
}

#[test]
fn data_dir_temp_sweep_reclaims_only_owned_expired_inactive_orphans() -> TestResult {
    let dir = SandboxDir::new("data_dir_scope")?;
    let root = dir.path();

    // 1. Owned expired atomic temp files for known data-dir basenames (including dot-prefixed).
    let owned_cfg_tmp = unique_temp_path(&root.join("config.toml"), "config.toml");
    fs::write(&owned_cfg_tmp, b"partial-owned-config")?;
    let owned_secret_tmp =
        unique_temp_path(&root.join(".sync_credentials.enc"), ".sync_credentials.enc");
    fs::write(&owned_secret_tmp, b"partial-owned-secret")?;

    // 2. Same format `.<base>.<pid>.<seq>.tmp` but unknown base name.
    let unknown_same_fmt = root.join(".user_notes.txt.4242.7.tmp");
    fs::write(&unknown_same_fmt, b"user-important-file")?;

    // 3. Unrelated `.backup.tmp` file.
    let backup_tmp = root.join(".backup.tmp");
    fs::write(&backup_tmp, b"user-backup-payload")?;

    // 4. Formal live config file.
    let formal_cfg = root.join("config.toml");
    fs::write(&formal_cfg, b"schema_version = 1\n")?;

    // 5. Owned temp file that is actively open and exclusively locked by an in-flight writer.
    let active_tmp = unique_temp_path(&root.join("window-state.toml"), "window-state.toml");
    let active_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(true)
        .open(&active_tmp)?;
    active_file.try_lock()?;

    // 6. Freshness protection: with a 10-minute grace window, newly written owned temps stay intact.
    let fresh_report = sweep_owned_temp_files_in_dir(
        root,
        KNOWN_DATA_DIR_ATOMIC_BASENAMES,
        Duration::from_secs(600),
    );
    assert_eq!(fresh_report.status, SweepStatus::Complete);
    assert_eq!(fresh_report.removed_files, 0);
    assert_eq!(fresh_report.skipped_fresh_files, 3);
    assert!(owned_cfg_tmp.exists());
    assert!(owned_secret_tmp.exists());

    // 7. With expired window (`Duration::ZERO`), only the two unowned-lock owned orphans are removed.
    let report =
        sweep_owned_temp_files_in_dir(root, KNOWN_DATA_DIR_ATOMIC_BASENAMES, Duration::ZERO);
    drop(active_file);

    assert_eq!(report.status, SweepStatus::Complete);
    assert_eq!(report.removed_files, 2);
    assert_eq!(report.skipped_active_writers, 1);
    assert!(report.skipped_unknown_files >= 2);
    assert!(!owned_cfg_tmp.exists());
    assert!(!owned_secret_tmp.exists());
    assert_eq!(fs::read(&unknown_same_fmt)?, b"user-important-file");
    assert_eq!(fs::read(&backup_tmp)?, b"user-backup-payload");
    assert_eq!(fs::read(&formal_cfg)?, b"schema_version = 1\n");
    assert!(active_tmp.exists());

    // 8. Once the active writer releases its lock, the thin wrapper removes it cleanly.
    let second_removed = sweep_stale_temp_files(root, Duration::ZERO);
    assert_eq!(second_removed, 1);
    assert!(!active_tmp.exists());
    assert_eq!(fs::read(&unknown_same_fmt)?, b"user-important-file");
    assert_eq!(fs::read(&backup_tmp)?, b"user-backup-payload");
    assert_eq!(fs::read(&formal_cfg)?, b"schema_version = 1\n");

    Ok(())
}

#[test]
fn cas_recovery_enforces_shard_ownership_prefix_matching_and_redirect_isolation() -> TestResult {
    let mut dir = SandboxDir::new("cas_shards_and_redirects")?;
    let data_dir = dir.path().join("data");
    let blobs_dir = data_dir.join("blobs");
    let sentinel_root = dir.path().join("outside_sentinel");
    fs::create_dir_all(&sentinel_root)?;

    let blobs = Arc::new(BlobStore::new(blobs_dir.clone())?);
    let store = HistoryStore::open(&data_dir.join("history.db"), blobs)?;

    // Valid orphan blob + valid orphan CAS temp in matching 2-hex shard `aa`.
    let valid_hash = make_hash("aa", '1');
    let valid_tmp_hash = make_hash("aa", '2');
    let valid_shard = blobs_dir.join("aa");
    fs::create_dir_all(&valid_shard)?;
    let valid_blob = valid_shard.join(format!("{valid_hash}.blob"));
    let valid_tmp = valid_shard.join(format!(".{valid_tmp_hash}.blob.4444.9.tmp"));
    fs::write(&valid_blob, b"valid-orphan-blob")?;
    fs::write(&valid_tmp, b"valid-orphan-temp")?;

    // Active-writer locked valid CAS temp in `aa` must survive.
    let active_tmp_hash = make_hash("aa", '3');
    let active_cas_tmp = valid_shard.join(format!(".{active_tmp_hash}.blob.5555.1.tmp"));
    let active_cas_file = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(true)
        .open(&active_cas_tmp)?;
    active_cas_file.try_lock()?;

    // Non-hex directory `zz` containing a `.blob` and a `.tmp`.
    let non_hex_dir = blobs_dir.join("zz");
    fs::create_dir_all(&non_hex_dir)?;
    let non_hex_blob = non_hex_dir.join(format!("{valid_hash}.blob"));
    fs::write(&non_hex_blob, b"non-hex-dir-sentinel")?;

    // Invalid-length shard `aaa` and invalid-length `.blob` inside valid shard `bb`.
    let long_shard = blobs_dir.join("aaa");
    fs::create_dir_all(&long_shard)?;
    let long_shard_blob = long_shard.join(format!("{valid_hash}.blob"));
    fs::write(&long_shard_blob, b"long-shard-sentinel")?;

    let mismatch_shard = blobs_dir.join("bb");
    fs::create_dir_all(&mismatch_shard)?;
    let mismatch_blob = mismatch_shard.join(format!("{valid_hash}.blob"));
    let mismatch_tmp = mismatch_shard.join(format!(".{valid_tmp_hash}.blob.4444.10.tmp"));
    let short_blob = mismatch_shard.join("bb1234.blob");
    let upper_blob = mismatch_shard.join(format!("BB{}.blob", "4".repeat(62)));
    fs::write(&mismatch_blob, b"prefix-mismatch-sentinel")?;
    fs::write(&mismatch_tmp, b"prefix-mismatch-tmp-sentinel")?;
    fs::write(&short_blob, b"short-hash-sentinel")?;
    fs::write(&upper_blob, b"uppercase-hash-sentinel")?;

    // Unknown `.tmp` file placed directly in `blobs_dir` root.
    let root_tmp = blobs_dir.join(".foreign.tmp");
    fs::write(&root_tmp, b"foreign-root-tmp")?;

    // Redirected shard `cc` -> `outside_sentinel/cc_target` containing valid-looking `cc` blob/tmp.
    let sentinel_cc_dir = sentinel_root.join("cc_target");
    fs::create_dir_all(&sentinel_cc_dir)?;
    let cc_hash = make_hash("cc", '9');
    let sentinel_cc_blob = sentinel_cc_dir.join(format!("{cc_hash}.blob"));
    let sentinel_cc_tmp = sentinel_cc_dir.join(format!(".{cc_hash}.blob.7777.0.tmp"));
    fs::write(&sentinel_cc_blob, b"outside-cc-blob-sentinel")?;
    fs::write(&sentinel_cc_tmp, b"outside-cc-tmp-sentinel")?;
    dir.create_dir_redirect(&blobs_dir.join("cc"), &sentinel_cc_dir)?;

    let report = store.retention().recover_cas_artifacts_with_pending_grace(
        &blobs_dir,
        Duration::ZERO,
        Duration::ZERO,
    )?;
    drop(active_cas_file);

    assert_eq!(
        report.status,
        CasRecoveryStatus::Incomplete,
        "redirected shard must surface Incomplete rather than Complete"
    );
    assert_eq!(report.removed_orphan_blobs, 1);
    assert_eq!(report.removed_temp_files, 1);
    assert_eq!(report.skipped_active_writers, 1);
    assert!(report.skipped_redirected_entries >= 1);
    assert!(report.skipped_unknown_entries >= 6);

    // Verified owned orphans were removed; every foreign/mismatched/redirected/active artifact stays intact.
    assert!(!valid_blob.exists());
    assert!(!valid_tmp.exists());
    assert!(active_cas_tmp.exists());
    assert_eq!(fs::read(&non_hex_blob)?, b"non-hex-dir-sentinel");
    assert_eq!(fs::read(&long_shard_blob)?, b"long-shard-sentinel");
    assert_eq!(fs::read(&mismatch_blob)?, b"prefix-mismatch-sentinel");
    assert_eq!(fs::read(&mismatch_tmp)?, b"prefix-mismatch-tmp-sentinel");
    assert_eq!(fs::read(&short_blob)?, b"short-hash-sentinel");
    assert_eq!(fs::read(&upper_blob)?, b"uppercase-hash-sentinel");
    assert_eq!(fs::read(&root_tmp)?, b"foreign-root-tmp");
    assert_eq!(fs::read(&sentinel_cc_blob)?, b"outside-cc-blob-sentinel");
    assert_eq!(fs::read(&sentinel_cc_tmp)?, b"outside-cc-tmp-sentinel");

    // Redirected `.pending` directory must halt orphan `.blob` deletion and never touch sentinel files.
    let sentinel_pending_dir = sentinel_root.join("pending_target");
    fs::create_dir_all(&sentinel_pending_dir)?;
    let sentinel_pending_file =
        sentinel_pending_dir.join(format!("{}.pending", make_hash("dd", '5')));
    fs::write(&sentinel_pending_file, b"outside-pending-sentinel")?;
    dir.create_dir_redirect(&blobs_dir.join(".pending"), &sentinel_pending_dir)?;

    let protected_orphan = valid_shard.join(format!("{}.blob", make_hash("aa", '8')));
    fs::write(&protected_orphan, b"protected-when-pending-redirected")?;
    let redirected_pending_report = store.retention().recover_cas_artifacts_with_pending_grace(
        &blobs_dir,
        Duration::ZERO,
        Duration::ZERO,
    )?;
    assert_eq!(
        redirected_pending_report.status,
        CasRecoveryStatus::Incomplete
    );
    assert!(redirected_pending_report.skipped_unprotected_orphan_scan);
    assert_eq!(redirected_pending_report.removed_orphan_blobs, 0);
    assert_eq!(
        fs::read(&protected_orphan)?,
        b"protected-when-pending-redirected"
    );
    assert_eq!(
        fs::read(&sentinel_pending_file)?,
        b"outside-pending-sentinel"
    );

    // Redirected `blobs_dir` root itself must fail immediately without touching outside sentinel.
    let sentinel_blobs_root = sentinel_root.join("blobs_root_target");
    let sentinel_root_shard = sentinel_blobs_root.join("ee");
    fs::create_dir_all(&sentinel_root_shard)?;
    let sentinel_root_blob = sentinel_root_shard.join(format!("{}.blob", make_hash("ee", '7')));
    fs::write(&sentinel_root_blob, b"outside-blobs-root-sentinel")?;
    let redirected_blobs_path = dir.path().join("redirected_blobs");
    dir.create_dir_redirect(&redirected_blobs_path, &sentinel_blobs_root)?;

    let redirected_root_report = store.retention().recover_cas_artifacts_with_pending_grace(
        &redirected_blobs_path,
        Duration::ZERO,
        Duration::ZERO,
    )?;
    assert_eq!(redirected_root_report.status, CasRecoveryStatus::Failed);
    assert_eq!(redirected_root_report.removed_orphan_blobs, 0);
    assert_eq!(redirected_root_report.removed_temp_files, 0);
    assert_eq!(
        fs::read(&sentinel_root_blob)?,
        b"outside-blobs-root-sentinel"
    );

    // Redirected `data_dir` root itself must fail immediately without touching outside sentinel.
    let sentinel_data_root = sentinel_root.join("data_root_target");
    fs::create_dir_all(&sentinel_data_root)?;
    let sentinel_data_tmp =
        unique_temp_path(&sentinel_data_root.join("config.toml"), "config.toml");
    fs::write(&sentinel_data_tmp, b"outside-data-root-sentinel")?;
    let redirected_data_path = dir.path().join("redirected_data");
    dir.create_dir_redirect(&redirected_data_path, &sentinel_data_root)?;

    let redirected_data_report = sweep_owned_temp_files_in_dir(
        &redirected_data_path,
        KNOWN_DATA_DIR_ATOMIC_BASENAMES,
        Duration::ZERO,
    );
    assert_eq!(redirected_data_report.status, SweepStatus::Failed);
    assert_eq!(redirected_data_report.removed_files, 0);
    assert_eq!(fs::read(&sentinel_data_tmp)?, b"outside-data-root-sentinel");

    Ok(())
}

#[test]
fn fail_safe_pending_clock_rollback_mid_scan_swap_and_idempotency() -> TestResult {
    let mut dir = SandboxDir::new("failsafe_clock_swap")?;
    let data_dir = dir.path().join("data");
    let blobs_dir = data_dir.join("blobs");
    let blobs = Arc::new(BlobStore::new(blobs_dir.clone())?);
    let store = HistoryStore::open(&data_dir.join("history.db"), blobs)?;

    let shard_aa = blobs_dir.join("aa");
    fs::create_dir_all(&shard_aa)?;
    let orphan_hash = make_hash("aa", 'a');
    let orphan_blob = shard_aa.join(format!("{orphan_hash}.blob"));
    let orphan_tmp = shard_aa.join(format!(".{orphan_hash}.blob.6001.2.tmp"));
    fs::write(&orphan_blob, b"orphan-blob-payload")?;
    fs::write(&orphan_tmp, b"orphan-tmp-payload")?;

    // 1. Unknown marker inside `.pending` halts orphan `.blob` deletion and stays untouched.
    let pending_dir = blobs_dir.join(".pending");
    fs::create_dir_all(&pending_dir)?;
    let unknown_pending = pending_dir.join("keep-me.pending");
    fs::write(&unknown_pending, b"foreign-pending")?;

    let unknown_pending_report = store.retention().recover_cas_artifacts_with_pending_grace(
        &blobs_dir,
        Duration::ZERO,
        Duration::ZERO,
    )?;
    assert_eq!(unknown_pending_report.status, CasRecoveryStatus::Incomplete);
    assert!(unknown_pending_report.skipped_unprotected_orphan_scan);
    assert_eq!(unknown_pending_report.removed_orphan_blobs, 0);
    assert_eq!(fs::read(&unknown_pending)?, b"foreign-pending");
    assert_eq!(fs::read(&orphan_blob)?, b"orphan-blob-payload");

    // Repeated run under the same uncertain `.pending` state remains idempotent and non-destructive.
    let repeat_report = store.retention().recover_cas_artifacts_with_pending_grace(
        &blobs_dir,
        Duration::ZERO,
        Duration::ZERO,
    )?;
    assert_eq!(repeat_report.status, CasRecoveryStatus::Incomplete);
    assert_eq!(repeat_report.removed_orphan_blobs, 0);
    assert_eq!(fs::read(&unknown_pending)?, b"foreign-pending");
    assert_eq!(fs::read(&orphan_blob)?, b"orphan-blob-payload");

    // 2. Replace `.pending` directory with a regular file (unreadable as directory) -> still fail-safe.
    fs::remove_dir_all(&pending_dir)?;
    fs::write(&pending_dir, b"not-a-directory")?;
    let non_dir_pending_report = store.retention().recover_cas_artifacts_with_pending_grace(
        &blobs_dir,
        Duration::ZERO,
        Duration::ZERO,
    )?;
    assert_eq!(non_dir_pending_report.status, CasRecoveryStatus::Incomplete);
    assert!(non_dir_pending_report.skipped_unprotected_orphan_scan);
    assert_eq!(non_dir_pending_report.removed_orphan_blobs, 0);
    assert_eq!(fs::read(&orphan_blob)?, b"orphan-blob-payload");
    fs::remove_file(&pending_dir)?;

    // 3. Clock rollback / future mtime (`now` is 1 hour earlier than file creation time):
    //    even with `Duration::ZERO`, nothing may be treated as expired.
    let past_clock = SystemTime::now()
        .checked_sub(Duration::from_secs(3600))
        .unwrap_or(SystemTime::UNIX_EPOCH);
    let data_tmp = unique_temp_path(&data_dir.join("config.toml"), "config.toml");
    fs::write(&data_tmp, b"future-mtime-data-tmp")?;
    let data_clock_report = sweep_owned_temp_files_in_dir_with_hook(
        &data_dir,
        KNOWN_DATA_DIR_ATOMIC_BASENAMES,
        past_clock,
        Duration::ZERO,
        |_| {},
    );
    assert_eq!(data_clock_report.status, SweepStatus::Incomplete);
    assert_eq!(data_clock_report.removed_files, 0);
    assert_eq!(data_clock_report.skipped_clock_skew_files, 1);
    assert!(data_tmp.exists());

    fs::write(&orphan_tmp, b"future-mtime-cas-tmp")?;
    let cas_clock_report = store
        .retention()
        .recover_cas_artifacts_with_clock_and_hook(
            &blobs_dir,
            past_clock,
            Duration::ZERO,
            Duration::ZERO,
            |_| {},
        )?;
    assert_eq!(cas_clock_report.status, CasRecoveryStatus::Incomplete);
    assert_eq!(cas_clock_report.removed_orphan_blobs, 0);
    assert_eq!(cas_clock_report.removed_temp_files, 0);
    assert!(cas_clock_report.skipped_clock_skew_entries >= 2);
    assert!(orphan_blob.exists());
    assert!(orphan_tmp.exists());

    // 4. Mid-scan path replacement (TOCTOU): replace shard `ff` with a redirect to an outside
    //    sentinel directory right before unlink and assert the sentinel file survives untouched.
    let shard_ff = blobs_dir.join("ff");
    fs::create_dir_all(&shard_ff)?;
    let ff_hash = make_hash("ff", 'f');
    let ff_blob = shard_ff.join(format!("{ff_hash}.blob"));
    fs::write(&ff_blob, b"original-ff-blob")?;

    let sentinel_ff_dir = dir.path().join("outside_toctou_ff");
    fs::create_dir_all(&sentinel_ff_dir)?;
    let sentinel_ff_blob = sentinel_ff_dir.join(format!("{ff_hash}.blob"));
    fs::write(&sentinel_ff_blob, b"outside-toctou-sentinel-must-survive")?;

    let backup_ff_dir = dir.path().join("moved_original_ff");
    let swapped = Cell::new(false);
    let swap_report = store
        .retention()
        .recover_cas_artifacts_with_clock_and_hook(
            &blobs_dir,
            SystemTime::now(),
            Duration::ZERO,
            Duration::ZERO,
            |target| {
                if !swapped.get() && target == ff_blob {
                    swapped.set(true);
                    if fs::rename(&shard_ff, &backup_ff_dir).is_ok() {
                        let _ = create_dir_redirect_os(&shard_ff, &sentinel_ff_dir);
                    }
                }
            },
        )?;
    if swapped.get() {
        dir.redirect_links.push(shard_ff.clone());
    }

    assert!(swapped.get(), "pre-unlink hook must fire for shard ff blob");
    assert_eq!(swap_report.status, CasRecoveryStatus::Incomplete);
    assert!(swap_report.skipped_redirected_entries >= 1);
    assert_eq!(
        fs::read(&sentinel_ff_blob)?,
        b"outside-toctou-sentinel-must-survive",
        "mid-scan directory replacement must not delete files inside the redirect target"
    );

    Ok(())
}

#[test]
fn property_temp_and_cas_filename_parsers_reject_malformed_and_foreign_names() {
    // Valid known data-dir atomic temp filenames round-trip cleanly.
    for base in KNOWN_DATA_DIR_ATOMIC_BASENAMES {
        let candidate = format!(".{base}.12345.987.tmp");
        let parsed = parse_atomic_temp_filename(&candidate);
        assert_eq!(
            parsed.map(|p| (p.base_name, p.pid, p.seq)),
            Some((*base, 12345, 987))
        );
    }

    // Invalid temp names are rejected.
    for invalid in [
        "",
        ".tmp",
        ".backup.tmp",
        "config.toml.123.0.tmp",
        ".config.toml.0.0.tmp",
        ".config.toml.abc.0.tmp",
        ".config.toml.123.xyz.tmp",
        ".config.toml.123.-1.tmp",
        "..123.0.tmp",
        "...123.0.tmp",
        "./config.toml.123.0.tmp",
        ".sub\\config.toml.123.0.tmp",
        ".config.toml.123.0.bak",
    ] {
        assert!(
            parse_atomic_temp_filename(invalid).is_none(),
            "expected invalid temp filename to be rejected: {invalid}"
        );
    }

    // Valid and invalid CAS shard/hash/temp combinations.
    assert!(is_valid_hex_shard_name("00"));
    assert!(is_valid_hex_shard_name("af"));
    for bad_shard in ["", "a", "abc", "AA", "zz", "..", "0g"] {
        assert!(!is_valid_hex_shard_name(bad_shard));
    }

    let good_hash = make_hash("0f", 'e');
    assert!(is_valid_blob_hash_hex(&good_hash));
    assert!(!is_valid_blob_hash_hex(&good_hash.to_ascii_uppercase()));
    assert!(!is_valid_blob_hash_hex(&good_hash[..63]));
    assert!(!is_valid_blob_hash_hex(&format!("{good_hash}0")));

    let good_cas_tmp = format!(".{good_hash}.blob.77.3.tmp");
    assert_eq!(
        parse_cas_blob_temp_filename(&good_cas_tmp, "0f"),
        Some(good_hash.as_str())
    );
    assert!(parse_cas_blob_temp_filename(&good_cas_tmp, "ff").is_none());
    assert!(parse_cas_blob_temp_filename(&good_cas_tmp, "0F").is_none());
    assert!(parse_cas_blob_temp_filename(".0f1234.blob.77.3.tmp", "0f").is_none());
    assert!(parse_cas_blob_temp_filename(&format!(".{good_hash}.77.3.tmp"), "0f").is_none());
}
