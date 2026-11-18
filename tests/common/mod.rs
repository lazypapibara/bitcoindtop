//! Helpers shared by the integration tests.

// Test helpers: if a scratch directory or a file can't be made or read, the test fails right there.
#![expect(clippy::unwrap_used, reason = "test helpers fail the test on error")]

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// A new empty directory under the system's temporary directory, removed with everything in it
/// when dropped.
pub struct TempDir(PathBuf);

impl TempDir {
    /// Creates a directory whose name includes `name`, the process, a counter and random bytes, only
    /// the user's (0700), failing if anything is already there: another user of a shared host can
    /// neither guess its name nor create it first.
    #[expect(clippy::disallowed_methods, reason = "tests create their own scratch directories")]
    pub fn new(name: &str) -> Self {
        use std::os::unix::fs::DirBuilderExt;
        /// Distinguishes the directories of one test run.
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::Relaxed);
        let random = bitcoindtop::rand::hex(8).unwrap();
        let path = std::env::temp_dir().join(format!("bitcoindtop-it-{}-{n}-{random}-{name}", std::process::id()));
        std::fs::DirBuilder::new().mode(0o700).create(&path).unwrap();
        Self(path)
    }

    /// The directory's path.
    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    /// Removes the directory and its contents; a failure only leaves files in the temporary directory.
    #[expect(clippy::disallowed_methods, reason = "tests remove their own scratch directories")]
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            drop(error);
        }
    }
}

/// The text of the file at `path`.
pub fn read(path: &Path) -> String {
    bitcoindtop::io::read_file_to_string(path, 1 << 20).unwrap()
}
