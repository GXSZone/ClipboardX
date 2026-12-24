//! Deterministic compatibility fixtures for `storage-location.toml` v1 pointer documents and the
//! `.cbx-migration-in-progress` sentinel: v1 deserialization, future-version fail-closed rejection
//! without switching, interrupted-sentinel attach refusal/recovery, and rollback preservation.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use cbx_config::storage_migration::{
    MIGRATION_IN_PROGRESS_MARKER, directory_has_incomplete_migration,
};
use cbx_config::{
    AppPaths, DataDirSource, MigrationNoticeKind, PendingStorageMigration, StorageLocationConfig,
    StorageSwitchMode, directory_contains_existing_dataset, inspect_and_plan_storage_switch,
    load_storage_location_config, reconcile_pending_storage_migration_in,
    save_storage_location_config_atomic, stage_pending_storage_switch,
    storage_location_pointer_path,
};
use cbx_domain::ErrorCode;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const FIXTURE_ROOT: &str = "tests/fixtures/compat/storage";

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(label: &str) -> std::io::Result<Self> {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let path = std::env::temp_dir().join(format!(
            "cbx_compat_pointer_{label}_{}_{nanos}",
            std::process::id()
        ));
        fs::create_dir_all(&path)?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn fixture_path(rel: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join(FIXTURE_ROOT)
        .join(rel)
}

fn copy_fixture_to_bootstrap(
    bootstrap: &Path,
    rel: &str,
) -> Result<PathBuf, Box<dyn std::error::Error>> {
    let target = storage_location_pointer_path(bootstrap);
    fs::create_dir_all(bootstrap)?;
    fs::copy(fixture_path(rel), &target)?;
    Ok(target)
}

#[test]
fn v1_pointer_fixtures_deserialize_idle_pending_and_notice_documents() -> TestResult {
    let dir = TempDirGuard::new("v1_parse")?;

    let idle_dir = dir.path().join("idle");
    copy_fixture_to_bootstrap(&idle_dir, "storage-location-v1-idle.toml")?;
    let idle = load_storage_location_config(&idle_dir)?;
    assert_eq!(idle.version, 1);
    assert_eq!(
        idle.custom_data_dir.as_deref(),
        Some(Path::new("custom-data"))
    );
    assert!(idle.pending_migration.is_none());
    assert!(idle.last_notice.is_none());

    let pending_dir = dir.path().join("pending");
    copy_fixture_to_bootstrap(&pending_dir, "storage-location-v1-pending-migrate.toml")?;
    let pending = load_storage_location_config(&pending_dir)?;
    assert_eq!(pending.version, 1);
    assert_eq!(
        pending.custom_data_dir.as_deref(),
        Some(Path::new("old-data"))
    );
    let migration = pending
        .pending_migration
        .as_ref()
        .ok_or("pending fixture must carry pending_migration")?;
    assert_eq!(migration.from_dir, PathBuf::from("old-data"));
    assert_eq!(migration.to_dir, PathBuf::from("new-data"));
    assert!(!migration.target_is_default);
    assert_eq!(migration.mode, StorageSwitchMode::MigrateCurrent);
    let notice = pending.last_notice.as_ref().ok_or("notice must parse")?;
    assert_eq!(notice.kind, MigrationNoticeKind::RolledBackError);
    assert_eq!(notice.target_dir, PathBuf::from("new-data"));
    assert_eq!(notice.detail.as_deref(), Some("simulated interrupted copy"));

    let attach_dir = dir.path().join("attach");
    copy_fixture_to_bootstrap(&attach_dir, "storage-location-v1-pending-attach.toml")?;
    let attach = load_storage_location_config(&attach_dir)?;
    let attach_migration = attach
        .pending_migration
        .as_ref()
        .ok_or("attach fixture must carry pending_migration")?;
    assert_eq!(attach_migration.mode, StorageSwitchMode::AttachExisting);
    assert!(attach.custom_data_dir.is_none());

    // Missing pointer returns clean defaults without creating files.
    let missing_dir = dir.path().join("missing");
    fs::create_dir_all(&missing_dir)?;
    assert_eq!(
        load_storage_location_config(&missing_dir)?,
        StorageLocationConfig::default()
    );
    assert!(!storage_location_pointer_path(&missing_dir).exists());
    Ok(())
}

#[test]
fn future_pointer_version_is_rejected_fail_closed_without_switching_or_touching_source_data()
-> TestResult {
    let dir = TempDirGuard::new("future_version")?;
    let bootstrap = dir.path().join("bootstrap");
    let future_target = dir.path().join("future-data");
    fs::create_dir_all(&bootstrap)?;
    fs::write(bootstrap.join("history.db"), b"source-history-preserved")?;
    fs::write(bootstrap.join("config.toml"), b"locale = \"en-US\"\n")?;
    let pointer_path = copy_fixture_to_bootstrap(
        &bootstrap,
        "counterexamples/storage-location-v2-future.toml",
    )?;
    let pointer_before = fs::read(&pointer_path)?;

    let err = load_storage_location_config(&bootstrap)
        .err()
        .ok_or("future pointer version must be rejected")?;
    assert_eq!(err.code(), ErrorCode::Config);
    assert!(
        err.to_string()
            .contains("unsupported storage pointer version 2"),
        "unexpected error: {err}"
    );

    // Startup reconciliation must also fail closed, never switching to the future target.
    let err = reconcile_pending_storage_migration_in(&bootstrap)
        .err()
        .ok_or("future pointer must abort reconciliation")?;
    assert_eq!(err.code(), ErrorCode::Config);
    assert_eq!(fs::read(&pointer_path)?, pointer_before);
    assert_eq!(
        fs::read(bootstrap.join("history.db"))?,
        b"source-history-preserved"
    );
    assert!(!future_target.exists(), "future target must not be touched");
    Ok(())
}

#[test]
fn corrupt_and_wrong_type_pointer_counterexamples_fail_closed_and_preserve_source_data()
-> TestResult {
    for rel in [
        "counterexamples/storage-location-corrupt.toml",
        "counterexamples/storage-location-wrong-type.toml",
    ] {
        let dir = TempDirGuard::new("corrupt_pointer")?;
        let bootstrap = dir.path().join("bootstrap");
        fs::create_dir_all(&bootstrap)?;
        fs::write(bootstrap.join("history.db"), b"source-history-preserved")?;
        let pointer_path = copy_fixture_to_bootstrap(&bootstrap, rel)?;
        let before = fs::read(&pointer_path)?;

        let err = load_storage_location_config(&bootstrap)
            .err()
            .ok_or_else(|| format!("{rel} must fail closed"))?;
        assert_eq!(err.code(), ErrorCode::Config, "fixture {rel}");
        assert!(
            reconcile_pending_storage_migration_in(&bootstrap).is_err(),
            "reconcile must fail closed for {rel}"
        );
        assert_eq!(
            fs::read(&pointer_path)?,
            before,
            "corrupt pointer must never be reset or overwritten ({rel})"
        );
        assert_eq!(
            fs::read(bootstrap.join("history.db"))?,
            b"source-history-preserved"
        );
    }
    Ok(())
}

#[test]
fn interrupted_migration_sentinel_blocks_attach_then_recovers_cleanly_on_retry() -> TestResult {
    let dir = TempDirGuard::new("interrupted_sentinel")?;
    let bootstrap = dir.path().join("default_dir");
    let target = dir.path().join("interrupted_target");
    fs::create_dir_all(&bootstrap)?;
    fs::create_dir_all(&target)?;
    fs::write(bootstrap.join("history.db"), b"source-history-v1")?;
    fs::write(bootstrap.join("config.toml"), b"locale = \"zh-CN\"\n")?;
    fs::create_dir_all(bootstrap.join("blobs").join("ab"))?;
    fs::write(
        bootstrap.join("blobs").join("ab").join("item.blob"),
        b"blob",
    )?;

    // Simulate an interrupted migration: partial target dataset + frozen sentinel fixture.
    fs::write(target.join("history.db"), b"partial-copy")?;
    fs::copy(
        fixture_path(".cbx-migration-in-progress"),
        target.join(MIGRATION_IN_PROGRESS_MARKER),
    )?;
    assert!(directory_has_incomplete_migration(&target));
    assert!(!directory_contains_existing_dataset(&target));

    let paths = AppPaths::from_root_with_meta(
        bootstrap.clone(),
        bootstrap.clone(),
        DataDirSource::OsDefault,
    );
    let plan = inspect_and_plan_storage_switch(&paths, &target)
        .map_err(|err| std::io::Error::other(err.to_string()))?;
    assert_eq!(
        plan.mode,
        StorageSwitchMode::MigrateCurrent,
        "interrupted sentinel target must be re-migrated, never attached"
    );
    assert_eq!(
        plan.estimated_bytes,
        (b"source-history-v1".len() + b"locale = \"zh-CN\"\n".len() + 4) as u64
    );

    // Explicit AttachExisting staged against the interrupted target must fail closed.
    let attach_cfg = StorageLocationConfig {
        pending_migration: Some(PendingStorageMigration {
            from_dir: bootstrap.clone(),
            to_dir: target.clone(),
            target_is_default: false,
            mode: StorageSwitchMode::AttachExisting,
        }),
        ..StorageLocationConfig::default()
    };
    save_storage_location_config_atomic(&bootstrap, &attach_cfg)?;
    let attach_notice = reconcile_pending_storage_migration_in(&bootstrap)?
        .ok_or("expected RolledBackError notice")?;
    assert_eq!(attach_notice.kind, MigrationNoticeKind::RolledBackError);
    let detail = attach_notice.detail.as_deref().ok_or("missing detail")?;
    assert!(
        detail.contains("interrupted migration sentinel"),
        "unexpected detail: {detail}"
    );
    let after_attach = load_storage_location_config(&bootstrap)?;
    assert!(after_attach.custom_data_dir.is_none());
    assert!(after_attach.pending_migration.is_none());
    assert_eq!(fs::read(target.join("history.db"))?, b"partial-copy");
    assert_eq!(
        fs::read(bootstrap.join("history.db"))?,
        b"source-history-v1"
    );

    // Retrying MigrateCurrent overwrites the partial copy and clears the sentinel on commit.
    stage_pending_storage_switch(&bootstrap, &plan)?;
    let retry_notice =
        reconcile_pending_storage_migration_in(&bootstrap)?.ok_or("expected Migrated notice")?;
    assert_eq!(retry_notice.kind, MigrationNoticeKind::Migrated);
    assert!(!directory_has_incomplete_migration(&target));
    assert!(directory_contains_existing_dataset(&target));
    let after_migrate = load_storage_location_config(&bootstrap)?;
    assert_eq!(
        after_migrate.custom_data_dir.as_deref(),
        Some(target.as_path())
    );
    assert!(after_migrate.pending_migration.is_none());
    assert_eq!(fs::read(target.join("history.db"))?, b"source-history-v1");
    assert_eq!(
        fs::read(target.join("blobs").join("ab").join("item.blob"))?,
        b"blob"
    );
    assert!(!bootstrap.join("history.db").exists());
    assert!(storage_location_pointer_path(&bootstrap).is_file());
    Ok(())
}

#[test]
fn failed_migration_rolls_back_and_preserves_source_and_blocking_target() -> TestResult {
    let dir = TempDirGuard::new("rollback")?;
    let bootstrap = dir.path().join("bootstrap");
    let blocked_target = dir.path().join("blocked_target");
    fs::create_dir_all(&bootstrap)?;
    fs::write(bootstrap.join("history.db"), b"PRECIOUS_DATA")?;
    fs::write(bootstrap.join("config.toml"), b"locale = \"zh-CN\"\n")?;
    fs::write(&blocked_target, b"i am a file blocking mkdir")?;

    let cfg = StorageLocationConfig {
        pending_migration: Some(PendingStorageMigration {
            from_dir: bootstrap.clone(),
            to_dir: blocked_target.clone(),
            target_is_default: false,
            mode: StorageSwitchMode::MigrateCurrent,
        }),
        ..StorageLocationConfig::default()
    };
    save_storage_location_config_atomic(&bootstrap, &cfg)?;

    let notice = reconcile_pending_storage_migration_in(&bootstrap)?
        .ok_or("expected RolledBackError notice")?;
    assert_eq!(notice.kind, MigrationNoticeKind::RolledBackError);
    assert!(notice.detail.is_some());
    let after = load_storage_location_config(&bootstrap)?;
    assert!(after.custom_data_dir.is_none());
    assert!(after.pending_migration.is_none());
    assert_eq!(
        after.last_notice.as_ref().map(|n| n.kind),
        Some(MigrationNoticeKind::RolledBackError)
    );
    assert_eq!(fs::read(bootstrap.join("history.db"))?, b"PRECIOUS_DATA");
    assert_eq!(fs::read(&blocked_target)?, b"i am a file blocking mkdir");
    Ok(())
}
