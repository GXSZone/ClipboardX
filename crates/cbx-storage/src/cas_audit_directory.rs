//! Resumable, bounded directory enumeration for the startup CAS audit.

use std::fs::{self, ReadDir};
use std::path::{Path, PathBuf};

use same_file::Handle;

pub(super) struct DirectoryIdentity(Handle);

impl DirectoryIdentity {
    pub(super) fn open(path: &Path) -> std::io::Result<Self> {
        Handle::from_path(path).map(Self)
    }

    pub(super) fn matches(&self, path: &Path) -> bool {
        Handle::from_path(path).is_ok_and(|handle| self.0 == handle)
    }
}

/// Holds one iterator and at most one deferred path when a slice runs out of bytes.
pub(super) struct AuditDirectory {
    entries: ReadDir,
    deferred: Option<(PathBuf, u64)>,
}

pub(super) enum AuditDirectoryEntry {
    Ready(PathBuf),
    Deferred,
    Oversized,
    End,
    Unreadable,
}

impl AuditDirectory {
    pub(super) fn open(path: &Path) -> std::io::Result<Self> {
        Ok(Self {
            entries: fs::read_dir(path)?,
            deferred: None,
        })
    }

    pub(super) fn next(&mut self, slice_bytes: &mut u64, byte_limit: u64) -> AuditDirectoryEntry {
        let (path, cost) = if let Some(deferred) = self.deferred.take() {
            deferred
        } else {
            let path = match self.entries.next() {
                Some(Ok(entry)) => entry.path(),
                Some(Err(_)) => {
                    *slice_bytes += 1;
                    return AuditDirectoryEntry::Unreadable;
                }
                None => return AuditDirectoryEntry::End,
            };
            let cost = directory_path_bytes(&path);
            (path, cost)
        };
        if cost > byte_limit {
            return AuditDirectoryEntry::Oversized;
        }
        if cost > byte_limit.saturating_sub(*slice_bytes) {
            self.deferred = Some((path, cost));
            return AuditDirectoryEntry::Deferred;
        }
        *slice_bytes += cost;
        AuditDirectoryEntry::Ready(path)
    }

    pub(super) fn deferred_bytes(&self) -> u64 {
        self.deferred.as_ref().map_or(0, |(_, bytes)| *bytes)
    }
}

pub(super) fn directory_path_bytes(path: &Path) -> u64 {
    (std::mem::size_of::<PathBuf>() + path.as_os_str().len()) as u64
}
