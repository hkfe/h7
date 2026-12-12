//! Plugin trees: the files of one plugin, checked and checksummed the same
//! way whether read from git objects or from disk.
//!
//! Checksum: SHA-256 over `b"h7-tree-v1\0"`, then for each file in ascending
//! byte order of its path: the path's UTF-8 bytes, `0x00`, the size as a
//! big-endian u64, the bytes. Lowercase hex. Mode bits are ignored.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::git::{Git, GitError};

pub const MAX_FILES: usize = 1000;
pub const MAX_TOTAL_BYTES: u64 = 16 * 1024 * 1024;
/// Written by an install at the root of a plugin folder (the checksum, one
/// line). Not part of the tree; a tree may not contain it at its root.
pub const MARKER: &str = ".h7-installed";
const DOMAIN: &[u8] = b"h7-tree-v1\0";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeFile {
    /// UTF-8, `/`-separated, relative to the plugin root.
    pub path: String,
    pub bytes: Vec<u8>,
}

/// Validated files, sorted by path bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tree {
    files: Vec<TreeFile>,
}

#[derive(Debug, thiserror::Error)]
pub enum TreeError {
    #[error("{0:?} is not an allowed path in a plugin")]
    BadPath(String),
    #[error("{0:?} appears twice (paths that differ only in case clash on Windows and macOS)")]
    Duplicate(String),
    #[error("{0:?} is a symbolic link; a plugin holds regular files only")]
    Symlink(String),
    #[error("{0:?} is a git submodule; a plugin holds regular files only")]
    Submodule(String),
    #[error("{0:?} is reserved for h7")]
    Reserved(String),
    #[error("more than {MAX_FILES} files")]
    TooManyFiles,
    #[error("more than {} MiB", MAX_TOTAL_BYTES / (1024 * 1024))]
    TooLarge,
    #[error("no init.luau at the plugin's root")]
    NoInit,
    #[error("{}: {source}", .path.display())]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Git(#[from] GitError),
    #[error("unexpected output from git: {0:?}")]
    GitOutput(String),
}

fn io_error(path: &Path) -> impl FnOnce(std::io::Error) -> TreeError + '_ {
    move |source| TreeError::Io {
        path: path.to_owned(),
        source,
    }
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// A relative, `/`-separated path that is safe to create on every platform.
pub fn validate_path(path: &str) -> Result<(), TreeError> {
    let bad = || TreeError::BadPath(path.to_owned());
    if path.is_empty() || path.contains(['\\', ':', '\0']) {
        return Err(bad());
    }
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.eq_ignore_ascii_case(".git") {
            return Err(bad());
        }
    }
    if path == MARKER {
        return Err(TreeError::Reserved(path.to_owned()));
    }
    Ok(())
}

impl Tree {
    pub fn new(mut files: Vec<TreeFile>) -> Result<Tree, TreeError> {
        if files.len() > MAX_FILES {
            return Err(TreeError::TooManyFiles);
        }
        let mut total = 0u64;
        for file in &files {
            validate_path(&file.path)?;
            total += file.bytes.len() as u64;
        }
        if total > MAX_TOTAL_BYTES {
            return Err(TreeError::TooLarge);
        }
        files.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
        let mut seen = HashSet::new();
        for file in &files {
            if !seen.insert(file.path.to_lowercase()) {
                return Err(TreeError::Duplicate(file.path.clone()));
            }
        }
        if !files.iter().any(|file| file.path == "init.luau") {
            return Err(TreeError::NoInit);
        }
        Ok(Tree { files })
    }

    pub fn files(&self) -> &[TreeFile] {
        &self.files
    }

    pub fn checksum(&self) -> String {
        let mut hash = Sha256::new();
        hash.update(DOMAIN);
        for file in &self.files {
            hash.update(file.path.as_bytes());
            hash.update([0u8]);
            hash.update((file.bytes.len() as u64).to_be_bytes());
            hash.update(&file.bytes);
        }
        hex(&hash.finalize())
    }

    /// The files under `dir`, ignoring the root [`MARKER`]. A symbolic link
    /// or a name that is not UTF-8 refuses the tree.
    pub fn from_dir(dir: &Path) -> Result<Tree, TreeError> {
        let mut files = Vec::new();
        let mut total = 0u64;
        walk(dir, "", &mut files, &mut total)?;
        Tree::new(files)
    }

    /// The tree of `commit` below `path` (`""` = the root), read from the
    /// objects of `repo`: `ls-tree` for names, modes and sizes, `cat-file`
    /// for bytes. No checkout, so no filter or line-ending conversion applies.
    pub fn from_git(git: &Git, repo: &Path, commit: &str, path: &str) -> Result<Tree, TreeError> {
        let spec = if path.is_empty() {
            commit.to_owned()
        } else {
            format!("{commit}:{path}")
        };
        let listing = git.run(Some(repo), ["ls-tree", "-r", "-l", "-z", spec.as_str()])?;
        let mut entries = Vec::new();
        let mut total = 0u64;
        for record in listing.split(|b| *b == 0).filter(|r| !r.is_empty()) {
            let record = std::str::from_utf8(record)
                .map_err(|_| TreeError::BadPath(String::from_utf8_lossy(record).into_owned()))?;
            let (meta, name) = record
                .split_once('\t')
                .ok_or_else(|| TreeError::GitOutput(record.to_owned()))?;
            let fields: Vec<&str> = meta.split_whitespace().collect();
            let &[mode, kind, oid, size] = fields.as_slice() else {
                return Err(TreeError::GitOutput(record.to_owned()));
            };
            match (mode, kind) {
                ("100644" | "100755", "blob") => {}
                ("120000", _) => return Err(TreeError::Symlink(name.to_owned())),
                (_, "commit") => return Err(TreeError::Submodule(name.to_owned())),
                _ => return Err(TreeError::GitOutput(record.to_owned())),
            }
            validate_path(name)?;
            total += size
                .parse::<u64>()
                .map_err(|_| TreeError::GitOutput(record.to_owned()))?;
            if entries.len() >= MAX_FILES {
                return Err(TreeError::TooManyFiles);
            }
            if total > MAX_TOTAL_BYTES {
                return Err(TreeError::TooLarge);
            }
            entries.push((name.to_owned(), oid.to_owned()));
        }
        let mut files = Vec::with_capacity(entries.len());
        for (path, oid) in entries {
            let bytes = git.run(Some(repo), ["cat-file", "blob", oid.as_str()])?;
            files.push(TreeFile { path, bytes });
        }
        Tree::new(files)
    }

    /// Writes the files into `dir`, which must not exist (its parent must).
    pub fn write_to(&self, dir: &Path) -> Result<(), TreeError> {
        std::fs::create_dir(dir).map_err(io_error(dir))?;
        for file in &self.files {
            let target = file
                .path
                .split('/')
                .fold(dir.to_path_buf(), |path, part| path.join(part));
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(io_error(parent))?;
            }
            std::fs::write(&target, &file.bytes).map_err(io_error(&target))?;
        }
        Ok(())
    }
}

fn walk(
    dir: &Path,
    prefix: &str,
    files: &mut Vec<TreeFile>,
    total: &mut u64,
) -> Result<(), TreeError> {
    let entries = std::fs::read_dir(dir).map_err(io_error(dir))?;
    for entry in entries {
        let entry = entry.map_err(io_error(dir))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|name| TreeError::BadPath(name.to_string_lossy().into_owned()))?;
        if prefix.is_empty() && name == MARKER {
            continue;
        }
        let rel = if prefix.is_empty() {
            name
        } else {
            format!("{prefix}/{name}")
        };
        let path = entry.path();
        let kind = entry.file_type().map_err(io_error(&path))?;
        if kind.is_symlink() {
            return Err(TreeError::Symlink(rel));
        }
        if kind.is_dir() {
            walk(&path, &rel, files, total)?;
            continue;
        }
        if files.len() >= MAX_FILES {
            return Err(TreeError::TooManyFiles);
        }
        *total += entry.metadata().map_err(io_error(&path))?.len();
        if *total > MAX_TOTAL_BYTES {
            return Err(TreeError::TooLarge);
        }
        let bytes = std::fs::read(&path).map_err(io_error(&path))?;
        files.push(TreeFile { path: rel, bytes });
    }
    Ok(())
}

/// The checksum of an installed plugin folder.
pub fn checksum_dir(dir: &Path) -> Result<String, TreeError> {
    Ok(Tree::from_dir(dir)?.checksum())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::test_support::{Repo, git};

    fn file(path: &str, text: &str) -> TreeFile {
        TreeFile {
            path: path.into(),
            bytes: text.as_bytes().to_vec(),
        }
    }

    #[test]
    fn checksum_matches_the_documented_vectors() {
        let one = Tree::new(vec![file("init.luau", "return 1\n")]).unwrap();
        assert_eq!(
            one.checksum(),
            "27c2f4121f9487e56a7ab9d944bc76743f7c7e71bbb80acd1e4ce03053daf271"
        );
        let three = Tree::new(vec![
            file("plugin.toml", "[permissions]\nexec = [\"git\"]\n"),
            file("lib/m.luau", "return {}\n"),
            file("init.luau", "local m = require(\"lib/m\")\n"),
        ])
        .unwrap();
        assert_eq!(
            three.checksum(),
            "d8af7e927f5812c7ef96806fad9528b3579c8ed016975453cc51e0f5ed26d829"
        );
    }

    #[test]
    fn one_changed_byte_or_name_changes_the_checksum() {
        let base = Tree::new(vec![file("init.luau", "return 1\n")])
            .unwrap()
            .checksum();
        let byte = Tree::new(vec![file("init.luau", "return 2\n")])
            .unwrap()
            .checksum();
        let extra = Tree::new(vec![file("init.luau", "return 1\n"), file("a", "")])
            .unwrap()
            .checksum();
        assert_ne!(base, byte);
        assert_ne!(base, extra);
    }

    #[test]
    fn unsafe_paths_are_refused() {
        for bad in [
            "",
            "/abs",
            "a/",
            "a//b",
            "./a",
            "a/../b",
            "..",
            "a\\b",
            "c:x",
            ".git/config",
            "sub/.GIT/x",
            "a\0b",
        ] {
            assert!(
                matches!(validate_path(bad), Err(TreeError::BadPath(_))),
                "{bad:?} accepted"
            );
        }
        assert!(matches!(validate_path(MARKER), Err(TreeError::Reserved(_))));
        assert!(
            validate_path("sub/.h7-installed").is_ok(),
            "only the root name is reserved"
        );
        assert!(validate_path("lib/util.luau").is_ok());
    }

    #[test]
    fn case_clashes_too_many_files_too_large_and_no_init_are_refused() {
        let clash = Tree::new(vec![
            file("init.luau", ""),
            file("A.luau", ""),
            file("a.luau", ""),
        ]);
        assert!(matches!(clash, Err(TreeError::Duplicate(_))));
        let many: Vec<_> = (0..=MAX_FILES)
            .map(|i| file(&format!("f{i}"), ""))
            .collect();
        assert!(matches!(Tree::new(many), Err(TreeError::TooManyFiles)));
        let big = TreeFile {
            path: "init.luau".into(),
            bytes: vec![0; usize::try_from(MAX_TOTAL_BYTES).unwrap() + 1],
        };
        assert!(matches!(Tree::new(vec![big]), Err(TreeError::TooLarge)));
        assert!(matches!(
            Tree::new(vec![file("x.luau", "")]),
            Err(TreeError::NoInit)
        ));
    }

    #[test]
    fn written_then_read_back_from_disk_gives_the_same_checksum_marker_ignored() {
        let tree = Tree::new(vec![file("init.luau", "x\r\n"), file("lib/m.luau", "y")]).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("p");
        tree.write_to(&target).unwrap();
        std::fs::write(target.join(MARKER), "anything\n").unwrap();
        assert_eq!(checksum_dir(&target).unwrap(), tree.checksum());
        std::fs::write(target.join("lib").join("m.luau"), "z").unwrap();
        assert_ne!(checksum_dir(&target).unwrap(), tree.checksum());
    }

    /// Read from objects, never a checkout: an attribute asking for CRLF on
    /// checkout cannot change the bytes, so the checksum is the same on every OS.
    #[test]
    fn from_git_reads_raw_objects_below_a_path() {
        crate::skip_without_git!();
        let repo = Repo::new();
        repo.write(".gitattributes", "*.luau text eol=crlf\n");
        repo.write("plugins/hello/init.luau", "a\nb\n");
        repo.write("plugins/hello/lib/m.luau", "return {}\n");
        repo.write("README.md", "outside the plugin\n");
        let commit = repo.commit("one");
        let tree = Tree::from_git(&git(), repo.bare(), &commit, "plugins/hello").unwrap();
        let paths: Vec<_> = tree.files().iter().map(|f| f.path.as_str()).collect();
        assert_eq!(paths, ["init.luau", "lib/m.luau"]);
        assert_eq!(tree.files()[0].bytes, b"a\nb\n");
        let expected = Tree::new(vec![
            file("init.luau", "a\nb\n"),
            file("lib/m.luau", "return {}\n"),
        ])
        .unwrap()
        .checksum();
        assert_eq!(tree.checksum(), expected);
    }

    #[test]
    fn from_git_refuses_a_symlink() {
        crate::skip_without_git!();
        let repo = Repo::new();
        repo.write("init.luau", "");
        repo.commit("one");
        repo.add_symlink_entry("link", "init.luau");
        let commit = repo.commit_index("link");
        let error = Tree::from_git(&git(), repo.bare(), &commit, "").unwrap_err();
        assert!(
            matches!(error, TreeError::Symlink(ref p) if p == "link"),
            "{error:?}"
        );
    }

    #[cfg(unix)]
    #[test]
    fn from_dir_refuses_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("init.luau"), "").unwrap();
        std::os::unix::fs::symlink("/etc/hosts", dir.path().join("link")).unwrap();
        assert!(matches!(
            Tree::from_dir(dir.path()),
            Err(TreeError::Symlink(_))
        ));
    }
}
