//! The names of the files below a folder, for `@` in the composer: no
//! request of the server gives them, and the page cannot look itself. It is
//! the TUI's `filesIn` (clients/tui/src/input/attach.ts), and never more
//! than names. Which folders may be listed, `folders` decides.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde::Serialize;

/// Folders that are not looked in, as in the TUI.
const SKIP: [&str; 8] = [
    ".git",
    "node_modules",
    "target",
    "dist",
    "build",
    ".venv",
    "__pycache__",
    ".next",
];

/// The most files listed, and the most folders over one, as in the TUI.
const MAX_FILES: usize = 5000;
const MAX_DEPTH: usize = 12;

/// How long the walk goes on: what it has by then is the list.
const LIMIT: Duration = Duration::from_secs(3);

#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Listed {
    /// From the folder on, with `/` on every system, folder by folder in
    /// the order of their names.
    pub files: Vec<String>,
    /// There are more, or time ran out.
    pub more: bool,
}

/// The files in `folder` and below it.
pub fn list(folder: &Path) -> Result<Listed, String> {
    walk(folder, MAX_FILES, Instant::now() + LIMIT)
}

fn walk(folder: &Path, most: usize, until: Instant) -> Result<Listed, String> {
    let why = |e: std::io::Error| format!("cannot list the files of that folder: {e}");
    // The folder itself may be a link: it is looked at where it leads, so
    // none to `/` passes for a project.
    let folder = fs::canonicalize(folder).map_err(why)?;
    if folder.parent().is_none() {
        return Err("the files of a whole drive are not listed".into());
    }
    // Below, a folder that cannot be read is passed over; this one is not.
    fs::read_dir(&folder).map_err(why)?;
    let mut walk = Walk {
        listed: Listed {
            files: Vec::new(),
            more: false,
        },
        most,
        until,
    };
    walk.folder(&folder, "", 0);
    Ok(walk.listed)
}

struct Walk {
    listed: Listed,
    most: usize,
    until: Instant,
}

impl Walk {
    /// Lists `folder`, whose names begin with `before`, below `depth` others.
    fn folder(&mut self, folder: &Path, before: &str, depth: usize) {
        let Ok(entries) = fs::read_dir(folder) else {
            return;
        };
        let mut found = Vec::new();
        for entry in entries.map_while(Result::ok) {
            if self.late() {
                return;
            }
            // Of the entry itself: a link, or a junction, is neither.
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            let Ok(name) = entry.file_name().into_string() else {
                continue;
            };
            // No `@` could name one with a line break in it.
            if name.contains(char::is_control) || !(kind.is_file() || kind.is_dir()) {
                continue;
            }
            found.push((name.to_lowercase(), name, kind.is_dir()));
        }
        found.sort_unstable();
        for (_, name, is_folder) in found {
            if is_folder && (name.starts_with('.') || SKIP.contains(&name.as_str())) {
                continue;
            }
            if self.late() {
                return;
            }
            if self.listed.files.len() >= self.most {
                self.listed.more = true;
                return;
            }
            let path = format!("{before}{name}");
            if !is_folder {
                self.listed.files.push(path);
            } else if depth < MAX_DEPTH {
                self.folder(&folder.join(name), &format!("{path}/"), depth + 1);
            }
        }
    }

    /// Whether time ran out, which leaves the list short.
    fn late(&mut self) -> bool {
        let late = Instant::now() >= self.until;
        self.listed.more |= late;
        late
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    /// A folder with `files` in it, each with its name as its contents.
    fn folder(files: &[&str]) -> tempfile::TempDir {
        let temp = tempfile::tempdir().unwrap();
        for file in files {
            let path = temp.path().join(file);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, file).unwrap();
        }
        temp
    }

    #[test]
    fn files_are_listed_by_folder_with_slashes_and_without_what_is_built() {
        let temp = folder(&[
            "src/ui/App.tsx",
            "src/b.ts",
            "README.md",
            "a file.txt",
            ".gitignore",
            "Zoo.md",
            "naïve 日本.md",
            ".git/config",
            ".github/ci.yml",
            "node_modules/x/index.js",
            "src/node_modules/y.js",
            "target/debug/x",
            "dist/x",
            "build/x",
            ".venv/x",
            "__pycache__/x",
            ".next/x",
            // Only as a whole name, and only folders.
            "targets/x",
            "src/build",
        ]);
        fs::create_dir(temp.path().join("empty")).unwrap();
        let listed = list(temp.path()).unwrap();
        assert_eq!(
            listed.files,
            [
                ".gitignore",
                "a file.txt",
                "naïve 日本.md",
                "README.md",
                "src/b.ts",
                "src/build",
                "src/ui/App.tsx",
                "targets/x",
                "Zoo.md",
            ]
        );
        assert!(!listed.more);
    }

    #[test]
    fn a_list_ends_at_its_most_files_its_deepest_folder_and_its_time() {
        let temp = folder(&["a/1", "a/2", "b/3", "b/4"]);
        let far = Instant::now() + Duration::from_secs(60);
        let some = walk(temp.path(), 3, far).unwrap();
        assert_eq!(some.files, ["a/1", "a/2", "b/3"]);
        assert!(some.more);
        let all = walk(temp.path(), 4, far).unwrap();
        assert_eq!((all.files.len(), all.more), (4, false));

        let late = walk(temp.path(), 4, Instant::now()).unwrap();
        assert_eq!((late.files.len(), late.more), (0, true));

        let twelve = "d/".repeat(MAX_DEPTH);
        let temp = folder(&[&format!("{twelve}in"), &format!("{twelve}d/out")]);
        assert_eq!(list(temp.path()).unwrap().files, [format!("{twelve}in")]);
    }

    #[test]
    fn no_whole_drive_no_file_and_no_folder_that_is_gone() {
        let temp = folder(&["file"]);
        let root = temp.path().ancestors().last().unwrap();
        for whole in [root.to_path_buf(), root.join("."), root.join("..")] {
            let why = list(&whole).unwrap_err();
            assert!(why.contains("whole drive"), "{why}");
        }
        for name in ["file", "gone"] {
            let why = list(&temp.path().join(name)).unwrap_err();
            assert!(why.starts_with("cannot list"), "{why}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn a_link_is_neither_followed_nor_listed() {
        use std::os::unix::fs::symlink;
        let secret = folder(&["secret"]);
        let temp = folder(&["own/file"]);
        let at = |name: &str| temp.path().join(name);
        symlink(secret.path(), at("folder")).unwrap();
        symlink(secret.path().join("secret"), at("own/link")).unwrap();
        // Round in a circle, up and out, and to nothing.
        symlink(temp.path(), at("own/again")).unwrap();
        symlink("../..", at("own/up")).unwrap();
        symlink("nowhere", at("broken")).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(at("socket")).unwrap();
        assert_eq!(list(temp.path()).unwrap().files, ["own/file"]);

        // The folder itself may be one, but not to a drive's root.
        symlink(temp.path().join("own"), at("project")).unwrap();
        assert_eq!(list(&at("project")).unwrap().files, ["file"]);
        symlink("/", at("root")).unwrap();
        assert!(list(&at("root")).is_err());
    }

    #[cfg(windows)]
    #[test]
    fn a_junction_is_neither_followed_nor_listed() {
        let secret = folder(&["secret"]);
        let temp = folder(&["own/file"]);
        // Unlike a link, it needs no right of its own to make.
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([temp.path().join("folder").as_path(), secret.path()])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        assert_eq!(list(temp.path()).unwrap().files, ["own/file"]);
    }

    #[cfg(unix)]
    #[test]
    fn a_name_that_is_no_plain_text_is_left_out() {
        use std::os::unix::ffi::OsStrExt;
        let temp = folder(&["good", "two\nlines", "esc\u{1b}[2J/x"]);
        // macOS takes no such name at all.
        let odd = std::ffi::OsStr::from_bytes(b"bad\xff");
        let _ = fs::write(temp.path().join(odd), "");
        assert_eq!(list(temp.path()).unwrap().files, ["good"]);
    }
}
