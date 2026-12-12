use std::{
    fs::{self, Metadata},
    io::{self, ErrorKind},
    os::unix::fs::MetadataExt,
    path::Path,
};

use rustix::fs::{Access, access};

/// Filesystem device ID (`.0`) and inode number (`.1`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct DirectoryIdentity(u64, u64);

impl From<&Metadata> for DirectoryIdentity {
    /// Read the device ID and inode number from filesystem metadata.
    fn from(metadata: &Metadata) -> Self {
        Self(metadata.dev(), metadata.ino())
    }
}

/// Metadata snapshot used to detect changes during a read or scan.
#[derive(PartialEq, Eq)]
pub(crate) struct FileState {
    identity: DirectoryIdentity,
    /// Content modification time as seconds and nanoseconds.
    modified: (i64, i64),
    /// Filesystem status change time as seconds and nanoseconds.
    changed: (i64, i64),
    size: u64,
}

impl From<&Metadata> for FileState {
    /// Snapshot file identity and timestamps for stability checks.
    fn from(info: &Metadata) -> Self {
        Self {
            identity: DirectoryIdentity::from(info),
            modified: (info.mtime(), info.mtime_nsec()),
            changed: (info.ctime(), info.ctime_nsec()),
            size: info.size(),
        }
    }
}

/// Verify a directory stays within the supplied root and record its state.
pub(crate) fn directory_state(root: &Path, directory: &Path) -> io::Result<FileState> {
    if !directory.starts_with(root) || directory.canonicalize()? != directory {
        return Err(invalid(directory, "Directory changed or escapes the vault"));
    }
    let info = directory.symlink_metadata()?;
    if !info.is_dir() {
        return Err(invalid(directory, "Expected a vault directory"));
    }
    access(directory, Access::READ_OK | Access::EXEC_OK)?;
    Ok(FileState::from(&info))
}

/// Identify an accessible vault root for full and targeted scans.
pub(crate) fn root_identity(root: &Path) -> io::Result<DirectoryIdentity> {
    Ok(directory_state(root, root)?.identity)
}

/// Check whether the vault root can be opened for enumeration.
pub(crate) fn root_available(root: &Path) -> bool {
    root_identity(root).is_ok() && fs::read_dir(root).is_ok()
}

/// Build an invalid-data error that identifies the affected path.
pub(crate) fn invalid(path: &Path, message: &str) -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        format!("{message}: {}", path.display()),
    )
}
