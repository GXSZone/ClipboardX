//! Cohesive runtime state components grouped out of the flat [`crate::runtime::AppRuntime`] field
//! list. Each component owns one responsibility so the runtime acts as a composition root and
//! narrow ports can expose just the capabilities a view needs.

use std::path::PathBuf;

use cbx_engine::DataDirSource;

/// Filesystem layout owned by a running [`crate::runtime::AppRuntime`]: active data root,
/// bootstrap root, provenance, database/CAS locations and staging directories.
#[derive(Debug, Clone)]
pub(crate) struct RuntimePaths {
    pub(crate) data_dir: PathBuf,
    pub(crate) bootstrap_dir: PathBuf,
    pub(crate) data_dir_source: DataDirSource,
    pub(crate) history_db_path: PathBuf,
    pub(crate) vault_db_path: PathBuf,
    pub(crate) blobs_dir: PathBuf,
    pub(crate) thumbs_dir: PathBuf,
    pub(crate) updates_dir: PathBuf,
}

impl RuntimePaths {
    /// Builds the runtime filesystem layout from resolved application paths.
    pub(crate) fn from_app_paths(paths: &cbx_engine::AppPaths) -> Self {
        Self {
            data_dir: paths.data_dir.clone(),
            bootstrap_dir: paths.bootstrap_dir.clone(),
            data_dir_source: paths.source,
            history_db_path: paths.history_db_path.clone(),
            vault_db_path: paths.vault_db_path.clone(),
            blobs_dir: paths.blobs_dir.clone(),
            thumbs_dir: paths.data_dir.join("thumbs"),
            updates_dir: paths.updates_dir.clone(),
        }
    }
}
