//! Temp folders for tests, removed when dropped.

use std::path::{Path, PathBuf};

use tempfile::TempDir;

/// The name prefix of every folder made here.
pub const PREFIX: &str = "h7-test";

/// A fresh empty folder in the system temp dir, named `h7-test*`, removed
/// with everything in it when the value drops.
///
/// Panics if the folder cannot be made.
pub fn temp_dir() -> TempDir {
    match tempfile::Builder::new().prefix(PREFIX).tempdir() {
        Ok(dir) => dir,
        Err(err) => panic!("h7-test-support: cannot make a temp folder: {err}"),
    }
}

/// A throwaway `H7_HOME`: an empty `h7-home` folder inside a [`temp_dir`].
/// H7 crates make their own subfolders (`store/`, `blobs/`, `identity/`)
/// on first use, so the home starts empty.
///
/// Pass [`TempHome::path`] to the code under test as its home. Nothing here
/// sets `H7_HOME` or any other variable, and the real `~/.h7` is never
/// touched. The whole folder is removed when the value drops.
///
/// Panics if the folder cannot be made.
pub fn temp_home() -> TempHome {
    let root = temp_dir();
    let home = root.path().join("h7-home");
    if let Err(err) = std::fs::create_dir(&home) {
        panic!("h7-test-support: cannot make {}: {err}", home.display());
    }
    TempHome { home, _root: root }
}

/// A throwaway `H7_HOME` from [`temp_home`], removed on drop.
#[derive(Debug)]
pub struct TempHome {
    home: PathBuf,
    _root: TempDir,
}

impl TempHome {
    /// The home folder to hand to the code under test.
    pub fn path(&self) -> &Path {
        &self.home
    }
}

impl AsRef<Path> for TempHome {
    fn as_ref(&self) -> &Path {
        self.path()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn temp_dir_is_empty_and_named_h7_test() {
        let dir = temp_dir();
        let name = dir
            .path()
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned();
        assert!(name.starts_with(PREFIX), "{name}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn temp_home_is_an_empty_folder_in_the_temp_dir() {
        let home = temp_home();
        assert!(home.path().is_dir());
        assert_eq!(std::fs::read_dir(home.path()).unwrap().count(), 0);
        assert!(home.path().starts_with(std::env::temp_dir()));
    }

    #[test]
    fn temp_home_is_removed_on_drop() {
        let home = temp_home();
        std::fs::write(home.path().join("config.toml"), "x = 1\n").unwrap();
        let path = home.path().to_path_buf();
        drop(home);
        assert!(!path.exists());
        assert!(!path.parent().unwrap().exists());
    }
}
