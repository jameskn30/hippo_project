use std::{
    fs::{self, File, Metadata},
    io::{self, ErrorKind, Read},
    os::unix::fs::MetadataExt,
    path::{Component, Path, PathBuf},
};

use rustix::fs::{Access, Mode, OFlags, access, open, openat};

pub(super) const MAX_NOTE_BYTES: usize = 10 * 1024 * 1024;
const MAX_ENTRIES: usize = 10_000;

/// Validate a UTF-8 path before using it as a vault-relative key.
pub(super) fn validate_relative(path: &Path) -> io::Result<&str> {
    let path_string = path
        .to_str()
        .ok_or_else(|| invalid(path, "Path must be valid UTF-8"))?;
    if path_string.is_empty()
        || path_string.contains('\\')
        || path
            .components()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(invalid(path, "Unsupported vault-relative path"));
    }
    Ok(path_string)
}

/// Recognize Markdown files by their case-insensitive extension.
pub(super) fn markdown(path: &Path) -> bool {
    path.extension()
        .is_some_and(|extension| extension.eq_ignore_ascii_case("md"))
}

/// Filesystem device ID (`.0`) and inode number (`.1`).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) struct DirectoryIdentity(u64, u64);

/// Metadata snapshot used to detect changes during a read or scan.
#[derive(PartialEq, Eq)]
pub(super) struct FileState {
    pub(super) identity: DirectoryIdentity,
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
            identity: DirectoryIdentity(info.dev(), info.ino()),
            modified: (info.mtime(), info.mtime_nsec()),
            changed: (info.ctime(), info.ctime_nsec()),
            size: info.size(),
        }
    }
}

/// Verify a directory stays within the vault and record its state.
pub(super) fn directory_state(root: &Path, directory: &Path) -> io::Result<FileState> {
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
pub(super) fn root_identity(root: &Path) -> io::Result<DirectoryIdentity> {
    Ok(directory_state(root, root)?.identity)
}

/// Recognize Obsidian and Git metadata paths that scanning skips.
pub(super) fn excluded(path: &Path) -> bool {
    path.components().any(|component| {
        matches!(component, Component::Normal(name) if name == ".obsidian" || name == ".git")
    })
}

/// Check whether the vault root can be opened for enumeration.
pub(super) fn root_available(root: &Path) -> bool {
    root_identity(root).is_ok() && fs::read_dir(root).is_ok()
}

#[derive(Clone, Copy)]
pub(super) enum TreeMode {
    Scan,
    Seed,
}

/// Discover eligible Markdown and keep directory state for the final stability check.
pub(super) fn walk_tree<E: From<io::Error>>(
    root: &Path,
    mode: TreeMode,
    mut visit: impl FnMut(&Path, &str) -> Result<(), E>,
) -> Result<Vec<(PathBuf, FileState)>, E> {
    let operation = match mode {
        TreeMode::Scan => "Scan",
        TreeMode::Seed => "Seed",
    };
    let mut directories = vec![root.to_owned()];
    let mut inventory = Vec::new();
    let mut count = 0;
    while let Some(directory) = directories.pop() {
        let state = directory_state(root, &directory)?;
        for entry in fs::read_dir(&directory)? {
            let entry = entry?;
            let path = entry.path();
            count += 1;
            if count > MAX_ENTRIES {
                return Err(invalid(
                    root,
                    &format!("{operation} exceeds {MAX_ENTRIES} files/folders"),
                )
                .into());
            }
            let kind = entry.file_type()?;
            if matches!(mode, TreeMode::Scan)
                && (kind.is_symlink() || excluded(Path::new(&entry.file_name())))
            {
                continue;
            }
            if kind.is_symlink() {
                return Err(invalid(
                    &path,
                    &format!("{operation} tree must not contain symbolic links"),
                )
                .into());
            }
            if kind.is_dir() {
                directories.push(path);
            } else if kind.is_file() && markdown(&path) {
                let relative = path
                    .strip_prefix(root)
                    .map_err(|_| invalid(&path, "Source path escapes the vault"))?;
                visit(&path, validate_relative(relative)?)?;
            } else if matches!(mode, TreeMode::Seed) {
                return Err(invalid(
                    &path,
                    &format!("{operation} file leaves must be regular .md files"),
                )
                .into());
            }
        }
        inventory.push((directory, state));
    }
    Ok(inventory)
}

/// Detect directory changes that invalidate the scan inventory.
pub(super) fn verify_inventory(root: &Path, inventory: &[(PathBuf, FileState)]) -> io::Result<()> {
    for (directory, previous) in inventory {
        if directory_state(root, directory)? != *previous {
            return Err(invalid(directory, "Directory changed during scan; retry"));
        }
    }
    Ok(())
}

/// Retain the exact UTF-8 bytes. Check identity and timestamps before and
/// after the read, and refuse symlinks even when they target the vault itself.
pub(super) fn read_source(root: &Path, path: &Path) -> io::Result<String> {
    let relative = path
        .strip_prefix(root)
        .map_err(|_| invalid(path, "Source path escapes the vault"))?;
    validate_relative(relative)?;
    if !markdown(path) || !path.canonicalize()?.starts_with(root) {
        return Err(invalid(path, "Expected a .md file inside the vault"));
    }
    let parent = relative.parent().expect("validated relative file path");
    let name = relative.file_name().expect("validated source name");
    let directory_flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let mut directory = open(root, directory_flags, Mode::empty())?;
    for part in parent.components() {
        directory = openat(&directory, part.as_os_str(), directory_flags, Mode::empty())?;
    }
    let fd = openat(
        &directory,
        name,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let file = File::from(fd);
    let opened = file.metadata()?;
    if !opened.is_file() {
        return Err(invalid(path, "Source must be a regular .md file"));
    }
    let before = FileState::from(&opened);
    let mut raw = Vec::new();
    (&file)
        .take((MAX_NOTE_BYTES + 1) as u64)
        .read_to_end(&mut raw)?;
    if raw.len() > MAX_NOTE_BYTES {
        return Err(invalid(path, "Source note exceeds 10 MiB"));
    }
    let after = FileState::from(&file.metadata()?);
    if before != after || after != FileState::from(&path.symlink_metadata()?) {
        return Err(io::Error::new(
            ErrorKind::Interrupted,
            format!("Source note changed while being read: {}", path.display()),
        ));
    }
    if !path.canonicalize()?.starts_with(root) {
        return Err(invalid(path, "Source path escapes the vault"));
    }
    String::from_utf8(raw).map_err(|_| invalid(path, "Source note must contain valid UTF-8"))
}

/// Check a relative path for absence without following symlinks.
pub(super) fn is_absent(root: &Path, relative: &Path) -> io::Result<bool> {
    validate_relative(relative)?;
    if !root.symlink_metadata()?.is_dir() {
        return Err(invalid(root, "Vault root changed during absence check"));
    }
    let mut current = root.to_owned();
    let mut parts = relative.components().peekable();
    while let Some(part) = parts.next() {
        current.push(part);
        let info = match current.symlink_metadata() {
            Ok(info) => info,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(true),
            Err(error) => return Err(error),
        };
        if info.is_symlink() {
            return Err(invalid(
                &current,
                "Cannot confirm absence through a symbolic link",
            ));
        }
        if parts.peek().is_none() {
            return Ok(!info.is_file());
        }
        if !info.is_dir() {
            return Ok(true);
        }
    }
    unreachable!("a validated relative source path has a component")
}

pub(super) fn invalid(path: &Path, message: &str) -> io::Error {
    io::Error::new(
        ErrorKind::InvalidData,
        format!("{message}: {}", path.display()),
    )
}
