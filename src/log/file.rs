//! The log file: created safely, appended to, rotated.
//!
//! This is the only code in bitcoindtop that creates, renames or changes the permissions of a file,
//! which `clippy.toml` enforces everywhere else. The rules:
//!
//! - Missing directories are created `0700`; the file is created `0600`, with `O_EXCL`, so creating
//!   it never follows a symlink or reuses a file someone else placed there.
//! - An existing file is opened with `O_NOFOLLOW` and `O_NONBLOCK` (a FIFO planted in its place can't
//!   block the program), and then checked on the open descriptor: it must be a regular file owned by
//!   the user running bitcoindtop, or it is refused. Looser permissions are tightened to `0600`.
//! - bitcoindtop's own directory (the default location) is checked the same way, on a descriptor
//!   opened with `O_NOFOLLOW`: not a symlink, a directory, owned by the user, tightened to `0700`. A
//!   directory the user chose with `--log-file` is theirs and is left as it is.
//! - At 5 MiB the file is rotated: `bitcoindtop.log` becomes `.1`, `.1` becomes `.2` and so on up to
//!   three backups; the oldest is replaced by the rename, so nothing is ever deleted. Another
//!   bitcoindtop writing the same file may have rotated it first: then the new file is appended to,
//!   checked as an existing one, instead of rotated again. Rotations take a lock on the directory
//!   that is never waited for, so two can't interleave and a busy lock only delays rotation.

// Code reading outside input: no unchecked arithmetic.
#![deny(clippy::arithmetic_side_effects)]

use std::fmt;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use crate::sanitize;

/// The size at which the file is rotated.
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;
/// How many rotated files are kept.
pub const BACKUPS: u32 = 3;

/// Permissions of a directory bitcoindtop creates: only the user can enter it.
const DIR_MODE: u32 = 0o700;
/// Permissions of the log file: only the user can read and write it.
const FILE_MODE: u32 = 0o600;

/// The open log file.
pub(super) struct LogFile {
    /// Where it is; backups are this path with `.1`, `.2`, … added.
    path: PathBuf,
    /// The open file, appended to.
    file: File,
    /// Its size, to know when to rotate.
    size: u64,
    /// The size at which it is rotated.
    max_bytes: u64,
    /// How many backups are kept; at least one.
    backups: u32,
    /// Whether rotation failed once; it isn't tried again, and the file grows up to twice its size,
    /// where writing stops.
    rotation_failed: bool,
    /// The user the file must belong to, when another bitcoindtop's new file is opened.
    user: u32,
}

impl LogFile {
    /// Opens the log file at `path`, creating it and its directories if needed. `own_dir` is
    /// bitcoindtop's own directory when the default location is used, which is checked too.
    pub(super) fn open(path: &Path, own_dir: Option<&Path>) -> Result<Self, OpenError> {
        let user = rustix::process::geteuid().as_raw();
        Self::open_as(path, own_dir, user, MAX_BYTES, BACKUPS)
    }

    /// [`LogFile::open`] for the user `user`, with the given rotation size and number of backups.
    /// Tests pass another user to check the ownership rules without being root.
    fn open_as(
        path: &Path,
        own_dir: Option<&Path>,
        user: u32,
        max_bytes: u64,
        backups: u32,
    ) -> Result<Self, OpenError> {
        if let Some(parent) = path.parent().filter(|parent| !parent.as_os_str().is_empty()) {
            create_dirs(parent)?;
        }
        if let Some(dir) = own_dir {
            check_own_dir(dir, user)?;
        }
        let (file, size) = match create_new(path) {
            Ok(file) => (file, 0),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => open_existing(path, user)?,
            Err(error) => return Err(OpenError::io(path, "create", error)),
        };
        Ok(Self { path: path.to_owned(), file, size, max_bytes, backups: backups.max(1), rotation_failed: false, user })
    }

    /// Appends `line`, rotating first if it would take the file past its size. Returns the rotation's
    /// error, if rotating failed, so the caller can record it; the line is written either way.
    pub(super) fn write_record(&mut self, line: &str) -> io::Result<Option<io::Error>> {
        let length = u64::try_from(line.len()).unwrap_or(u64::MAX);
        let mut rotation_error = None;
        if self.rotation_failed && self.size.saturating_add(length) > self.max_bytes.saturating_mul(2) {
            // Rotation can't bound the file: stop at a hard limit rather than fill the disk.
            return Err(io::Error::other("the log can't be rotated and reached twice its size limit"));
        }
        if !self.rotation_failed
            && self.size > 0
            && self.size.saturating_add(length) > self.max_bytes
            && let Err(error) = self.rotate(length)
        {
            self.rotation_failed = true;
            rotation_error = Some(error);
        }
        self.file.write_all(line.as_bytes())?;
        self.size = self.size.saturating_add(length);
        Ok(rotation_error)
    }

    /// Shifts the backups up by one, moves the file to `.1` and starts a new one; or, when another
    /// bitcoindtop writing the same file has just done so, appends to its new file.
    ///
    /// Another bitcoindtop on the same file rotates under the same lock on the directory, so its
    /// check and renames can't fall between these and move a backup over another. The lock is
    /// never waited for, since this also runs from the panic hook: while another holds it, the file
    /// is appended to as it is, or followed to where that one moved it, and rotation is tried again
    /// at the next record. A rotation holds the lock for an instant, so one still held when the
    /// next record, `length` bytes, would take the file past twice its limit isn't a rotation: in a
    /// shared directory anyone can hold it. Then the file is rotated without it, as it would be with
    /// no lock at all.
    fn rotate(&mut self, length: u64) -> io::Result<()> {
        let _lock = match lock_dir(&self.path) {
            DirLock::Held(lock) => Some(lock),
            DirLock::Busy if self.size.saturating_add(length) <= self.max_bytes.saturating_mul(2) => {
                return if self.moved() { self.reopen() } else { Ok(()) };
            }
            DirLock::Busy | DirLock::Unsupported => None,
        };
        if self.moved() {
            return self.reopen();
        }
        for n in (1..self.backups).rev() {
            rename_if_present(&self.backup(n), &self.backup(n.saturating_add(1)))?;
        }
        rename(&self.path, &self.backup(1))?;
        match create_new(&self.path) {
            Ok(file) => {
                self.file = file;
                self.size = 0;
                Ok(())
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => self.reopen(),
            Err(error) => Err(error),
        }
    }

    /// Whether the open file is no longer the one at the path: another process has rotated it.
    fn moved(&self) -> bool {
        match (self.file.metadata(), fs::symlink_metadata(&self.path)) {
            (Ok(open), Ok(named)) => (open.dev(), open.ino()) != (named.dev(), named.ino()),
            // Nothing at the path, or no answer: rotating as usual reports what is wrong.
            _ => false,
        }
    }

    /// Opens the file now at the path, checked as any existing log file is, and appends to it.
    fn reopen(&mut self) -> io::Result<()> {
        let (file, size) = open_existing(&self.path, self.user).map_err(|error| io::Error::other(error.to_string()))?;
        self.file = file;
        self.size = size;
        Ok(())
    }

    /// The path of backup number `n`, such as `bitcoindtop.log.2`.
    fn backup(&self, n: u32) -> PathBuf {
        let mut name = self.path.as_os_str().to_owned();
        name.push(format!(".{n}"));
        PathBuf::from(name)
    }
}

/// The lock on the log's directory that rotations take.
enum DirLock {
    /// Taken; released when the descriptor is dropped.
    Held(rustix::fd::OwnedFd),
    /// Held by another bitcoindtop rotating the same file now.
    Busy,
    /// The directory can't be opened or locked, as on some network file systems: rotation goes ahead
    /// without it, as it would with one bitcoindtop.
    Unsupported,
}

/// Tries to take the lock on the directory holding `path`, without waiting.
fn lock_dir(path: &Path) -> DirLock {
    use rustix::fs::{FlockOperation, Mode, OFlags};
    let dir = path.parent().filter(|parent| !parent.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC;
    let Ok(descriptor) = rustix::fs::open(dir, flags, Mode::empty()) else { return DirLock::Unsupported };
    match rustix::fs::flock(&descriptor, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => DirLock::Held(descriptor),
        Err(rustix::io::Errno::WOULDBLOCK) => DirLock::Busy,
        Err(_) => DirLock::Unsupported,
    }
}

/// Creates `dir` and any missing parent with permissions `0700`; existing ones are left alone.
#[expect(clippy::disallowed_methods, reason = "log::file is the one place that creates directories")]
fn create_dirs(dir: &Path) -> Result<(), OpenError> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(DIR_MODE)
        .create(dir)
        .map_err(|error| OpenError::io(dir, "create the directory", error))
}

/// Checks bitcoindtop's own directory: a real directory, not a symlink, owned by `user`, and only
/// accessible to them. Opened first, without following a symlink, then checked and tightened on the
/// open descriptor, so it can't be swapped for another between the check and the change.
fn check_own_dir(dir: &Path, user: u32) -> Result<(), OpenError> {
    use rustix::fs::{Mode, OFlags};
    let flags = OFlags::RDONLY | OFlags::DIRECTORY | OFlags::NOFOLLOW | OFlags::CLOEXEC;
    let opened = rustix::fs::open(dir, flags, Mode::empty()).map_err(|errno| {
        // `O_NOFOLLOW` and `O_DIRECTORY` report a symlink or a file as generic errors; name them.
        match fs::symlink_metadata(dir) {
            Ok(metadata) if metadata.file_type().is_symlink() => OpenError::new(dir, OpenErrorKind::Symlink),
            Ok(metadata) if !metadata.is_dir() => OpenError::new(dir, OpenErrorKind::NotADirectory),
            _ => OpenError::io(dir, "check the directory", errno.into()),
        }
    })?;
    let opened = File::from(opened);
    let metadata = opened.metadata().map_err(|error| OpenError::io(dir, "check the directory", error))?;
    if !metadata.is_dir() {
        return Err(OpenError::new(dir, OpenErrorKind::NotADirectory));
    }
    if metadata.uid() != user {
        return Err(OpenError::new(dir, OpenErrorKind::NotOwned));
    }
    if metadata.mode() & 0o077 != 0 {
        #[expect(clippy::disallowed_methods, reason = "log::file tightens its own directory")]
        let tightened = opened.set_permissions(Permissions::from_mode(DIR_MODE));
        tightened.map_err(|error| OpenError::io(dir, "restrict the directory", error))?;
    }
    Ok(())
}

/// Creates the file at `path`, failing if anything is already there, even a dangling symlink.
#[expect(clippy::disallowed_methods, reason = "log::file is the one place that creates files")]
fn create_new(path: &Path) -> io::Result<File> {
    OpenOptions::new().append(true).create_new(true).mode(FILE_MODE).open(path)
}

/// Opens the existing file at `path` for appending and checks it, returning it with its size.
fn open_existing(path: &Path, user: u32) -> Result<(File, u64), OpenError> {
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let flags = i32::try_from(flags.bits()).map_err(|_| OpenError::new(path, OpenErrorKind::NotAFile))?;
    #[expect(clippy::disallowed_methods, reason = "log::file is the one place that opens files for writing")]
    let opened = OpenOptions::new().append(true).custom_flags(flags).open(path);
    let file = opened.map_err(|error| {
        // `O_NOFOLLOW` reports a symlink as a generic error; name it properly.
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() => OpenError::new(path, OpenErrorKind::Symlink),
            _ => OpenError::io(path, "open", error),
        }
    })?;
    // Checked on the open descriptor, so the file can't be swapped between the check and the use.
    let metadata = file.metadata().map_err(|error| OpenError::io(path, "check", error))?;
    if !metadata.is_file() {
        return Err(OpenError::new(path, OpenErrorKind::NotAFile));
    }
    if metadata.uid() != user {
        return Err(OpenError::new(path, OpenErrorKind::NotOwned));
    }
    // A second name for the file could be a link to one of the user's own files, placed where the
    // log would go so that bitcoindtop appends to it.
    if metadata.nlink() > 1 {
        return Err(OpenError::new(path, OpenErrorKind::HardLinked));
    }
    if metadata.mode() & 0o177 != 0 {
        #[expect(clippy::disallowed_methods, reason = "log::file tightens its own file")]
        let tightened = file.set_permissions(Permissions::from_mode(FILE_MODE));
        tightened.map_err(|error| OpenError::io(path, "restrict", error))?;
    }
    Ok((file, metadata.len()))
}

/// Renames `from` to `to`, replacing `to`.
#[expect(clippy::disallowed_methods, reason = "log::file renames its own files to rotate them")]
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    fs::rename(from, to)
}

/// Renames `from` to `to` if `from` exists.
fn rename_if_present(from: &Path, to: &Path) -> io::Result<()> {
    match rename(from, to) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

/// Why the log file couldn't be opened.
#[derive(Debug)]
pub struct OpenError {
    /// The file or directory concerned.
    pub path: PathBuf,
    /// What was wrong with it.
    pub kind: OpenErrorKind,
}

/// What was wrong with the log file or its directory.
#[derive(Debug)]
pub enum OpenErrorKind {
    /// It is a symlink, which bitcoindtop never follows for its own files.
    Symlink,
    /// It is not a regular file.
    NotAFile,
    /// It is not a directory.
    NotADirectory,
    /// It belongs to another user, so it could have been placed there to trick bitcoindtop.
    NotOwned,
    /// It has other hard links, so it could be one of the user's files under another name.
    HardLinked,
    /// The operating system refused an operation, named in `action`.
    Io {
        /// What bitcoindtop was doing, such as `create the directory`.
        action: &'static str,
        /// The error it got.
        error: io::Error,
    },
}

impl OpenError {
    /// An error of `kind` about `path`.
    fn new(path: &Path, kind: OpenErrorKind) -> Self {
        Self { path: path.to_owned(), kind }
    }

    /// The operating system's `error` while doing `action` on `path`.
    fn io(path: &Path, action: &'static str, error: io::Error) -> Self {
        Self::new(path, OpenErrorKind::Io { action, error })
    }
}

impl fmt::Display for OpenError {
    /// One line with the path, its control characters made visible, and the problem.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let path = self.path.to_string_lossy();
        let path = sanitize::for_message(&path);
        match &self.kind {
            OpenErrorKind::Symlink => write!(f, "{path} is a symbolic link; refusing to follow it"),
            OpenErrorKind::NotAFile => write!(f, "{path} is not a regular file"),
            OpenErrorKind::NotADirectory => write!(f, "{path} is not a directory"),
            OpenErrorKind::NotOwned => write!(f, "{path} belongs to another user; refusing to use it"),
            OpenErrorKind::HardLinked => write!(f, "{path} has other hard links; refusing to use it"),
            OpenErrorKind::Io { action, error } => write!(f, "can't {action} {path}: {error}"),
        }
    }
}

impl std::error::Error for OpenError {
    /// The operating system's error, if that was the cause.
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match &self.kind {
            OpenErrorKind::Io { error, .. } => Some(error),
            _ => None,
        }
    }
}

#[cfg(test)]
#[expect(clippy::disallowed_methods, reason = "the tests plant links to check they are refused")]
mod tests {
    use std::os::unix::fs::symlink;

    use super::*;
    use crate::test_util::TempDir;

    /// The user running the tests.
    fn me() -> u32 {
        rustix::process::geteuid().as_raw()
    }

    /// The permission bits of `path`.
    fn mode(path: &Path) -> u32 {
        fs::symlink_metadata(path).unwrap().mode() & 0o777
    }

    /// The text of `path`.
    fn text(path: &Path) -> String {
        crate::io::read_file_to_string(path, 1 << 20).unwrap()
    }

    /// A new file is created `0600` in new directories created `0700`.
    #[test]
    fn creates_with_private_permissions() {
        let dir = TempDir::new("create");
        let own = dir.path().join("state/bitcoindtop");
        let path = own.join("bitcoindtop.log");
        let mut file = LogFile::open(&path, Some(&own)).unwrap();
        file.write_record("one\n").unwrap();
        assert_eq!(mode(&path), 0o600);
        assert_eq!(mode(&own), 0o700);
        assert_eq!(mode(&dir.path().join("state")), 0o700);
        assert_eq!(text(&path), "one\n");
    }

    /// An existing file is appended to, and looser permissions are tightened.
    #[test]
    fn appends_and_tightens() {
        let dir = TempDir::new("append");
        let path = dir.path().join("x.log");
        LogFile::open(&path, None).unwrap().write_record("one\n").unwrap();
        #[expect(clippy::disallowed_methods, reason = "the test loosens the file on purpose")]
        fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();
        let mut file = LogFile::open(&path, None).unwrap();
        assert_eq!(file.size, 4);
        file.write_record("two\n").unwrap();
        assert_eq!(text(&path), "one\ntwo\n");
        assert_eq!(mode(&path), 0o600);
    }

    /// A symlink in place of the file is refused, and its target is left untouched.
    #[test]
    fn refuses_symlinks() {
        let dir = TempDir::new("symlink");
        let target = dir.path().join("target");
        LogFile::open(&target, None).unwrap().write_record("keep\n").unwrap();
        let path = dir.path().join("x.log");
        symlink(&target, &path).unwrap();
        let error = LogFile::open(&path, None).err().unwrap();
        assert!(matches!(error.kind, OpenErrorKind::Symlink), "{error}");
        assert_eq!(text(&target), "keep\n");
        // A dangling symlink too: creating through it would create its target.
        let dangling = dir.path().join("dangling.log");
        symlink(dir.path().join("nowhere"), &dangling).unwrap();
        let error = LogFile::open(&dangling, None).err().unwrap();
        assert!(matches!(error.kind, OpenErrorKind::Symlink), "{error}");
        assert!(!dir.path().join("nowhere").exists());
    }

    /// A file or directory of another user is refused; a directory in place of the file too.
    #[test]
    fn refuses_what_is_not_ours() {
        let dir = TempDir::new("owner");
        let path = dir.path().join("x.log");
        LogFile::open(&path, None).unwrap();
        let other = me().wrapping_add(1);
        let error = LogFile::open_as(&path, None, other, MAX_BYTES, BACKUPS).err().unwrap();
        assert!(matches!(error.kind, OpenErrorKind::NotOwned), "{error}");
        let error =
            LogFile::open_as(&dir.path().join("y.log"), Some(dir.path()), other, MAX_BYTES, BACKUPS).err().unwrap();
        assert!(matches!(error.kind, OpenErrorKind::NotOwned), "{error}");
        assert!(LogFile::open(dir.path(), None).is_err());
    }

    /// A file with a second hard link is refused, and the other name is left untouched.
    #[test]
    fn refuses_hard_links() {
        let dir = TempDir::new("hardlink");
        let precious = dir.path().join("precious");
        LogFile::open(&precious, None).unwrap().write_record("keep\n").unwrap();
        let path = dir.path().join("x.log");
        fs::hard_link(&precious, &path).unwrap();
        let error = LogFile::open(&path, None).err().unwrap();
        assert!(matches!(error.kind, OpenErrorKind::HardLinked), "{error}");
        assert_eq!(text(&precious), "keep\n");
    }

    /// bitcoindtop's own directory can't be a symlink, and is tightened to `0700`.
    #[test]
    fn checks_its_own_directory() {
        let dir = TempDir::new("owndir");
        let real = dir.path().join("real");
        create_dirs(&real).unwrap();
        let link = dir.path().join("bitcoindtop");
        symlink(&real, &link).unwrap();
        let error = LogFile::open(&link.join("x.log"), Some(&link)).err().unwrap();
        assert!(matches!(error.kind, OpenErrorKind::Symlink), "{error}");

        #[expect(clippy::disallowed_methods, reason = "the test loosens the directory on purpose")]
        fs::set_permissions(&real, Permissions::from_mode(0o755)).unwrap();
        LogFile::open(&real.join("x.log"), Some(&real)).unwrap();
        assert_eq!(mode(&real), 0o700);
    }

    /// When rotation fails, the file grows to twice its limit and no further.
    #[test]
    #[expect(clippy::disallowed_methods, reason = "the test makes the directory read-only to break rotation")]
    fn failed_rotation_is_bounded() {
        let dir = TempDir::new("rotate-fail");
        let logs = dir.path().join("logs");
        create_dirs(&logs).unwrap();
        let path = logs.join("x.log");
        let mut file = LogFile::open_as(&path, None, me(), 25, 3).unwrap();
        fs::set_permissions(&logs, Permissions::from_mode(0o500)).unwrap();
        let mut stopped = false;
        for i in 0..20 {
            match file.write_record(&format!("record {i}\n")) {
                Ok(_) => {}
                Err(_) => {
                    stopped = true;
                    break;
                }
            }
        }
        fs::set_permissions(&logs, Permissions::from_mode(0o700)).unwrap();
        assert!(stopped);
        assert!(fs::metadata(&path).unwrap().len() <= 50);
    }

    /// Two bitcoindtops writing the same file: the second to rotate finds the first's new file and
    /// appends to it, instead of rotating that one away too.
    #[test]
    fn rotated_by_another() {
        let dir = TempDir::new("rotate-two");
        let path = dir.path().join("x.log");
        let mut first = LogFile::open_as(&path, None, me(), 25, 3).unwrap();
        let mut second = LogFile::open_as(&path, None, me(), 25, 3).unwrap();
        first.write_record("record 0\n").unwrap();
        first.write_record("record 1\n").unwrap();
        second.write_record("record 2\n").unwrap();
        second.write_record("record 3\n").unwrap();
        // The first rotates: its file, with all four records, becomes `.1`.
        assert!(first.write_record("record 4\n").unwrap().is_none());
        // The second's file is now `.1`: it moves to the first's new one.
        assert!(second.write_record("record 5\n").unwrap().is_none());
        assert_eq!(text(&path), "record 4\nrecord 5\n");
        assert_eq!(text(&first.backup(1)), "record 0\nrecord 1\nrecord 2\nrecord 3\n");
        assert!(!first.backup(2).exists());
        assert_eq!(second.size, 18);
    }

    /// While another bitcoindtop holds the directory's lock, a record that would rotate the file is
    /// written at once without rotating, and the rotation happens at the next record after the lock
    /// is released.
    #[test]
    fn rotation_never_waits_for_the_lock() {
        let dir = TempDir::new("rotate-locked");
        let path = dir.path().join("x.log");
        let mut file = LogFile::open_as(&path, None, me(), 25, 3).unwrap();
        file.write_record("record 0\n").unwrap();
        file.write_record("record 1\n").unwrap();
        let DirLock::Held(other) = lock_dir(&path) else { panic!("the directory can't be locked") };
        assert!(file.write_record("record 2\n").unwrap().is_none());
        assert_eq!(text(&path), "record 0\nrecord 1\nrecord 2\n");
        assert!(!file.backup(1).exists());
        drop(other);
        assert!(file.write_record("record 3\n").unwrap().is_none());
        assert_eq!(text(&path), "record 3\n");
        assert_eq!(text(&file.backup(1)), "record 0\nrecord 1\nrecord 2\n");
    }

    /// A lock held for good, as anyone can in a shared directory, doesn't let the file grow: once a
    /// record would take it past twice its limit, it is rotated without the lock.
    #[test]
    fn a_lock_held_for_good_still_bounds_the_file() {
        let dir = TempDir::new("rotate-held");
        let path = dir.path().join("x.log");
        let mut file = LogFile::open_as(&path, None, me(), 25, 3).unwrap();
        let DirLock::Held(_other) = lock_dir(&path) else { panic!("the directory can't be locked") };
        for i in 0..200 {
            assert!(file.write_record(&format!("record {i:02}\n")).unwrap().is_none());
            assert!(fs::metadata(&path).unwrap().len() <= 50);
        }
        assert!(file.backup(3).exists());
    }

    /// Rotation keeps the newest records in the file and at most the set number of backups.
    #[test]
    fn rotates() {
        let dir = TempDir::new("rotate");
        let path = dir.path().join("x.log");
        let mut file = LogFile::open_as(&path, None, me(), 25, 3).unwrap();
        for i in 0..10 {
            assert!(file.write_record(&format!("record {i}\n")).unwrap().is_none());
        }
        // Each file holds two 9-byte records before the third would pass 25 bytes.
        assert_eq!(text(&path), "record 8\nrecord 9\n");
        assert_eq!(text(&file.backup(1)), "record 6\nrecord 7\n");
        assert_eq!(text(&file.backup(3)), "record 2\nrecord 3\n");
        assert!(!file.backup(4).exists());
        assert_eq!(mode(&path), 0o600);
    }
}
