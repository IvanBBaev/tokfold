//! Replacing a file through a temporary file and a rename.
//!
//! The recovery archive is written next to the file it replaces and renamed over it, so
//! a write that fails, or a process that is killed, before the rename leaves the earlier
//! file as it was. The cases where that is not possible are reported to the caller as
//! [`Outcome::NotPossible`], before the target has been touched.

use std::collections::hash_map::RandomState;
use std::fs;
use std::hash::{BuildHasher as _, Hasher as _};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

/// Symbolic links followed before giving up on a chain.
const MAX_LINKS: usize = 40;

/// Attempts at a temporary name nothing else holds.
const MAX_NAMES: usize = 16;

/// What [`replace`] did, when it did not fail.
#[derive(Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The target now holds the new bytes.
    Replaced,
    /// The target exists and can be written, but not replaced by a rename. It has not
    /// been changed.
    NotPossible,
}

/// The file name a rename has to replace for `path` to hold new bytes, or `None` when
/// a rename is not the way to write there.
///
/// Symbolic links are followed one at a time rather than with `canonicalize`, so a chain
/// whose last target does not exist still names the place where the file is to be born,
/// and the links themselves are kept.
///
/// `None` is returned for:
///
/// * a path that does not end in a file name, such as `a.tkfd/`. Opening it fails, and
///   dropping the slash would make it succeed;
/// * a name in `/dev/fd` or under `/proc`, which stands for an open descriptor. The
///   descriptor is what the caller means, and those directories hold no other files;
/// * a parent directory that cannot be resolved, so the open reports the error;
/// * on Windows, a name with a colon, which is a stream inside a file.
pub fn rename_target(path: &Path) -> Option<PathBuf> {
    let mut target = path.to_path_buf();
    for _ in 0..MAX_LINKS {
        let name = target.file_name()?.as_encoded_bytes();
        if !target.as_os_str().as_encoded_bytes().ends_with(name)
            || (cfg!(windows) && name.contains(&b':'))
        {
            return None;
        }
        let dir = parent_dir(&target);
        let real = fs::canonicalize(dir).ok()?;
        if real.starts_with("/dev/fd") || real.starts_with("/proc") {
            return None;
        }
        match fs::symlink_metadata(&target) {
            Ok(meta) if meta.file_type().is_symlink() => {
                target = dir.join(fs::read_link(&target).ok()?);
            }
            Ok(_) => return Some(target),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Some(target),
            Err(_) => return None,
        }
    }
    None
}

/// The directory `path` is in, as a path that can be opened.
fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

/// Make `target` hold `bytes` by writing a temporary file beside it and renaming that
/// over it.
///
/// `existing` is the metadata of the file already there. Its mode, and on Unix its owner
/// and group, are given to the new file before any byte is written; when they cannot be,
/// the outcome is [`Outcome::NotPossible`]. Without it the new file keeps the mode
/// [`create_beside`] asks for.
///
/// The temporary file is removed on every return that did not rename it. A process killed
/// before the rename leaves it behind.
pub fn replace(
    target: &Path,
    existing: Option<&fs::Metadata>,
    bytes: &[u8],
) -> io::Result<Outcome> {
    let (temp, file) = match create_beside(target) {
        Ok(created) => created,
        Err(e) if existing.is_some() && directory_refuses(e.kind()) => {
            return Ok(Outcome::NotPossible);
        }
        Err(e) => return Err(e),
    };
    let outcome = fill_and_rename(&temp, file, target, existing, bytes);
    if !matches!(outcome, Ok(Outcome::Replaced)) {
        // The write's own outcome is what the caller has to hear about.
        let _ = fs::remove_file(&temp);
    }
    outcome
}

/// The part of [`replace`] after the temporary file exists. It takes the file by value so
/// that it is closed before the rename, and before the caller removes it: Windows allows
/// neither on a file this process still holds open without sharing.
fn fill_and_rename(
    temp: &Path,
    mut file: fs::File,
    target: &Path,
    existing: Option<&fs::Metadata>,
    bytes: &[u8],
) -> io::Result<Outcome> {
    if let Some(existing) = existing {
        if copy_ownership(&file, existing).is_err() {
            return Ok(Outcome::NotPossible);
        }
    }
    file.write_all(bytes)?;
    // Without this, a power loss soon after the rename can leave the new name on a file
    // whose bytes never reached the disk. Some filesystems do not offer it.
    match file.sync_all() {
        Err(e) if !sync_is_unsupported(&e) => return Err(e),
        _ => {}
    }
    drop(file);
    match fs::rename(temp, target) {
        Ok(()) => Ok(Outcome::Replaced),
        Err(e) if existing.is_some() && directory_refuses(e.kind()) => Ok(Outcome::NotPossible),
        Err(e) => Err(e),
    }
}

/// Whether an error from creating or renaming a name says that the directory does not
/// allow it, which leaves open that the file itself can be written: a directory without
/// write permission, a sticky directory holding someone else's file, a file that is a
/// mount point, a file another process holds open on Windows.
///
/// A full volume is not one of these. Falling back there would empty the earlier file
/// and then fail.
fn directory_refuses(kind: io::ErrorKind) -> bool {
    matches!(
        kind,
        io::ErrorKind::PermissionDenied
            | io::ErrorKind::ReadOnlyFilesystem
            | io::ErrorKind::ResourceBusy
            | io::ErrorKind::CrossesDevices
    )
}

/// Whether `sync_all` failed because the filesystem does not implement it: `EINVAL`, or
/// `ENOTSUP`, which the standard library does not map to a kind on every platform.
fn sync_is_unsupported(e: &io::Error) -> bool {
    let enotsup = if cfg!(target_os = "macos") {
        Some(45)
    } else if cfg!(target_os = "linux") {
        Some(95)
    } else {
        None
    };
    matches!(
        e.kind(),
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput
    ) || (enotsup.is_some() && e.raw_os_error() == enotsup)
}

/// Create a new, empty file in the directory of `target`.
///
/// The name comes from the random keys the standard library seeds its hash maps with.
/// `create_new` refuses a name that is taken, a symbolic link included, so a guessed name
/// costs another attempt and cannot redirect the write.
///
/// On Unix it is asked for mode `0600`, which the umask can only narrow. A new archive
/// keeps that mode, and one that replaces a file is given the file's own mode by a later
/// call.
fn create_beside(target: &Path) -> io::Result<(PathBuf, fs::File)> {
    let dir = parent_dir(target);
    let mut options = fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut taken = io::Error::from(io::ErrorKind::AlreadyExists);
    for _ in 0..MAX_NAMES {
        let random = RandomState::new().build_hasher().finish();
        let temp = dir.join(format!(".tokfold-{random:016x}.tmp"));
        match options.open(&temp) {
            Ok(file) => return Ok((temp, file)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => taken = e,
            Err(e) => return Err(e),
        }
    }
    Err(taken)
}

/// Give `file` the owner, group and mode in `existing`, changing only what differs.
///
/// The owner comes first: changing it clears the set-user-ID and set-group-ID bits.
#[cfg(unix)]
fn copy_ownership(file: &fs::File, existing: &fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, fchown};
    let new = file.metadata()?;
    let uid = (new.uid() != existing.uid()).then_some(existing.uid());
    let gid = (new.gid() != existing.gid()).then_some(existing.gid());
    if uid.is_some() || gid.is_some() {
        fchown(file, uid, gid)?;
    }
    if file.metadata()?.mode() != existing.mode() {
        file.set_permissions(existing.permissions())?;
    }
    Ok(())
}

/// Off Unix the only permission the standard library exposes is the read-only flag, and
/// a file with that set was refused before this point.
#[cfg(not(unix))]
#[allow(clippy::unnecessary_wraps)]
fn copy_ownership(_file: &fs::File, _existing: &fs::Metadata) -> io::Result<()> {
    Ok(())
}
