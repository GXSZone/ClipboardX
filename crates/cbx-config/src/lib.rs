#![forbid(unsafe_code)]
//! Process configuration layer for ClipboardX:
//! - Declarative command-line flag specs and `--help` rendering ([`ALL_CLI_OPTION_SPECS`])
//! - Capability-driven OS directory resolution ([`AppPaths`]) and storage-location pointer
//!   migration
//! - Atomic TOML [`ConfigStore`] and crash-safe atomic file writes
//! - Bilingual UI localization ([`i18n`] and the [`t!`] macro)
pub mod cli_spec;
pub mod config;
pub mod fs_atomic;
pub mod i18n;
pub mod paths;
pub mod storage_migration;
pub use cli_spec::{
    ALL_CLI_OPTION_SPECS, BACKGROUND_CLI_FLAG, CHECK_UPDATE_ONCE_CLI_FLAG, CliOptionSpec,
    CliValueArity, DAEMON_SMOKE_CLI_FLAG, DATA_DIR_CLI_FLAG, DIAGNOSE_CLI_FLAG, HELP_CLI_FLAG,
    INSTALL_GNOME_EXTENSION_CLI_FLAG, INSTALL_MACOS_UPDATE_CLI_FLAG, ISOLATED_SECRET_CLI_FLAG,
    MINIMIZED_CLI_FLAG, OPEN_SETTINGS_CLI_FLAG, PASTE_SLOT_CLI_FLAG, SILENT_CLI_FLAG,
    SMOKE_TEST_CLI_FLAG, START_MACOS_UPDATE_CLI_FLAG, SYNC_WEBDAV_ONCE_CLI_FLAG, TOGGLE_CLI_FLAG,
    UI_WORKER_CLI_FLAG, VERSION_CLI_FLAG, cli_option_arity, find_cli_option_spec,
    public_cli_option_specs, render_cli_help,
};
pub use config::ConfigStore;
pub use fs_atomic::{
    rename_replacing_with_retry, unique_temp_path, write_bytes_atomic,
    write_bytes_atomic_if_absent, write_bytes_atomic_owner_only,
};
pub use paths::{
    AppPaths, DataDirSource, PORTABLE_DATA_SUBDIR, PORTABLE_MARKER_FILES,
    STORAGE_LOCATION_POINTER_FILE, detect_portable_data_dir, extract_cli_data_dir_arg,
};
pub use storage_migration::{
    MigrationNotice, MigrationNoticeKind, PendingStorageMigration, PlannedStorageSwitch,
    StorageLocationConfig, StorageSwitchMode, StorageSwitchValidationError,
    directory_contains_existing_dataset, estimate_migratable_bytes,
    inspect_and_plan_storage_switch, load_storage_location_config, plan_restore_default_storage,
    reconcile_pending_storage_migration_in, save_storage_location_config_atomic,
    stage_pending_storage_switch, storage_location_pointer_path, take_last_migration_notice,
};
