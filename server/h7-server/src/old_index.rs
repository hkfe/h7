//! The full-text chat index 0.4's search plugin kept in
//! `<home>/index/chats.sqlite`. 0.5.0 removed search, and with it the only
//! reader of that index (spec 16.3), so the first 0.5.0 start deletes it.
//! Later starts find nothing and do nothing.

use std::fs;
use std::io;
use std::path::Path;

/// The index's folder in the H7 home.
const DIR: &str = "index";

/// The database and SQLite's two side files.
const FILES: [&str; 3] = ["chats.sqlite", "chats.sqlite-wal", "chats.sqlite-shm"];

/// Deletes the old index in `home`, and its folder once it is empty.
/// True when there was something to delete. Other files in the folder are
/// not H7's and stay, and so does the folder then.
pub fn purge(home: &Path) -> io::Result<bool> {
    let dir = home.join(DIR);
    let mut deleted = false;
    for file in FILES {
        match fs::remove_file(dir.join(file)) {
            Ok(()) => deleted = true,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
    }
    // The listing is closed before the folder goes: Windows will not
    // remove a folder that is open.
    let empty = match fs::read_dir(&dir) {
        Ok(mut entries) => entries.next().is_none(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => false,
        Err(e) => return Err(e),
    };
    if empty {
        fs::remove_dir(&dir)?;
    }
    Ok(deleted)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_index_and_its_side_files_are_deleted() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(DIR);
        fs::create_dir_all(&dir).unwrap();
        for file in FILES {
            fs::write(dir.join(file), b"x").unwrap();
        }
        assert!(purge(home.path()).unwrap());
        assert!(!dir.exists());
    }

    #[test]
    fn a_home_without_an_index_is_left_alone() {
        let home = tempfile::tempdir().unwrap();
        assert!(!purge(home.path()).unwrap());
        // An empty folder of that name is still removed, quietly.
        fs::create_dir_all(home.path().join(DIR)).unwrap();
        assert!(!purge(home.path()).unwrap());
        assert!(!home.path().join(DIR).exists());
        // The second start finds nothing.
        assert!(!purge(home.path()).unwrap());
    }

    #[test]
    fn files_that_are_not_the_index_stay() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join(DIR);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("chats.sqlite"), b"x").unwrap();
        fs::write(dir.join("mine.txt"), b"keep").unwrap();
        assert!(purge(home.path()).unwrap());
        assert!(!dir.join("chats.sqlite").exists());
        assert_eq!(fs::read(dir.join("mine.txt")).unwrap(), b"keep");
    }
}
