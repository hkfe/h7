//! The node's workspace book: which folder each workspace handle names
//! (spec section 14), in `<home>/workspaces.toml`, a file the user owns:
//!
//! ```toml
//! [workspaces]
//! proj = "/home/you/proj"
//! ```
//!
//! The book reads it at open and again before every add, so a name the
//! user wrote by hand while the server ran is kept (the disk wins), and
//! every other key in the file is written back untouched. A file that no
//! longer parses is never overwritten. Comments are not kept on a rewrite.
//!
//! Names are workspace handle segments (`WorkspaceRef::new`): 1 to 128 of
//! `A-Z a-z 0-9 - _ . ~`, not `.` or `..`. Roots are canonical when the
//! folder exists, so they compare with the Warden's jail root.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError, RwLock};

use h7_kernel::WorkspaceRef;

use crate::folders;

/// The book's file in the H7 home.
pub const BOOK_FILE: &str = "workspaces.toml";

/// The table in the file that holds the names.
const TABLE: &str = "workspaces";

/// Why [`WorkspaceBook::add`] refused.
#[derive(Debug, thiserror::Error)]
pub enum AddError {
    /// Another folder has this name.
    #[error("the workspace name {0:?} is taken by another folder: choose another name")]
    NameTaken(String),
    /// Not a workspace handle segment.
    #[error("{0:?} is not a workspace name: use 1 to 128 of A-Z a-z 0-9 - _ . ~, not . or ..")]
    BadName(String),
    /// The book's file could not be read or written.
    #[error(
        "the workspace book: {0}: check that the H7 home is writable and \
         that workspaces.toml parses as TOML"
    )]
    Io(#[from] io::Error),
}

/// The node's workspace names and their folders.
pub struct WorkspaceBook {
    file: PathBuf,
    owner: String,
    node: String,
    roots: RwLock<BTreeMap<String, PathBuf>>,
    /// Held across an add's read and write of the file, so two adds do not
    /// lose each other's name. Readers only ever wait for the swap.
    writing: Mutex<()>,
}

fn invalid(file: &Path, what: impl std::fmt::Display) -> io::Error {
    // h7-lint: allow(plain-error) an io::Error for a bad book file; WorkspaceBook's callers code it
    io::Error::new(
        io::ErrorKind::InvalidData,
        format!("{}: {what}", file.display()),
    )
}

/// A stored root: canonical when it is on a local disk and exists, else
/// as written. A network share is never touched (opening it connects to
/// that computer with the user's credentials and can hang the server).
fn canonical_path(path: &Path) -> PathBuf {
    path.to_str().map_or_else(|| path.to_path_buf(), canonical)
}

fn canonical(path: &str) -> PathBuf {
    let path = PathBuf::from(path);
    if !folders::local(&path) {
        return path;
    }
    std::fs::canonicalize(&path).unwrap_or(path)
}

impl WorkspaceBook {
    /// Opens `<home>/workspaces.toml` for the node `owner`/`node`; a
    /// missing file is an empty book, one that does not parse an error.
    /// Entries whose name is not a workspace name, or whose value is not
    /// a string holding an absolute path, are skipped (and kept in the
    /// file, their name taken).
    pub fn open(home: &Path, owner: &str, node: &str) -> io::Result<Arc<WorkspaceBook>> {
        let book = WorkspaceBook {
            file: home.join(BOOK_FILE),
            owner: owner.to_owned(),
            node: node.to_owned(),
            roots: RwLock::new(BTreeMap::new()),
            writing: Mutex::new(()),
        };
        let doc = book.read()?;
        let roots = book.roots_of(&doc);
        *book.roots.write().unwrap_or_else(PoisonError::into_inner) = roots;
        Ok(Arc::new(book))
    }

    /// The file as a table: empty when missing.
    fn read(&self) -> io::Result<toml::Table> {
        match std::fs::read_to_string(&self.file) {
            Ok(text) => text.parse().map_err(|e| invalid(&self.file, e)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(toml::Table::new()),
            Err(e) => Err(e),
        }
    }

    fn roots_of(&self, doc: &toml::Table) -> BTreeMap<String, PathBuf> {
        let Some(table) = doc.get(TABLE).and_then(toml::Value::as_table) else {
            return BTreeMap::new();
        };
        table
            .iter()
            .filter(|(name, _)| self.handle(name).is_some())
            .filter_map(|(name, value)| value.as_str().map(|p| (name, p)))
            // A relative root would resolve against the server's cwd.
            .filter(|(_, p)| Path::new(p).is_absolute())
            .map(|(name, p)| (name.clone(), canonical(p)))
            .collect()
    }

    fn handle(&self, name: &str) -> Option<WorkspaceRef> {
        WorkspaceRef::new(&self.owner, &self.node, name, None).ok()
    }

    fn snapshot(&self) -> std::sync::RwLockReadGuard<'_, BTreeMap<String, PathBuf>> {
        self.roots.read().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every workspace, sorted by name.
    pub fn entries(&self) -> Vec<(WorkspaceRef, PathBuf)> {
        self.snapshot()
            .iter()
            .filter_map(|(name, root)| self.handle(name).map(|h| (h, root.clone())))
            .collect()
    }

    /// Names the folder `root` (canonical) `name` and writes the file;
    /// the bool is true when it was added. A folder that already has a
    /// name keeps it: that handle is returned, not added. Blocking (file
    /// I/O): call it off the async runtime.
    pub fn add(&self, name: &str, root: PathBuf) -> Result<(WorkspaceRef, bool), AddError> {
        let handle = self
            .handle(name)
            .ok_or_else(|| AddError::BadName(name.to_owned()))?;
        let _writing = self.writing.lock().unwrap_or_else(PoisonError::into_inner);
        let mut doc = self.read()?;
        let mut roots = self.roots_of(&doc);
        if let Some(existing) = roots
            .iter()
            .find(|(_, r)| folders::same(r, &root))
            .map(|(n, _)| n.clone())
        {
            let found = self
                .handle(&existing)
                .ok_or_else(|| AddError::BadName(existing.clone()))?;
            self.swap(roots);
            return Ok((found, false));
        }
        let taken = doc
            .get(TABLE)
            .and_then(toml::Value::as_table)
            .is_some_and(|t| t.contains_key(name));
        if taken {
            // Also a skipped entry: the user's value is never replaced.
            self.swap(roots);
            return Err(AddError::NameTaken(name.to_owned()));
        }
        let text = root
            .to_str()
            .ok_or_else(|| invalid(&root, "the folder's path is not UTF-8"))?
            .to_owned();
        let table = doc
            .entry(TABLE)
            .or_insert_with(|| toml::Value::Table(toml::Table::new()))
            .as_table_mut()
            .ok_or_else(|| invalid(&self.file, format!("`{TABLE}` is not a table")))?;
        table.insert(name.to_owned(), toml::Value::String(text));
        let bytes = toml::to_string(&doc).map_err(|e| invalid(&self.file, e))?;
        // The user's file: its mode is kept, and the rename made durable
        // before the add answers.
        h7_store::atomic::write_keeping_mode(&self.file, bytes.as_bytes(), || Ok(()))?;
        if let Some(home) = self.file.parent() {
            h7_store::atomic::sync_dir(home)?;
        }
        roots.insert(name.to_owned(), root);
        self.swap(roots);
        Ok((handle, true))
    }

    /// Names `folder` a workspace when no workspace holds it yet: what a
    /// thread the person starts there does (no client has a workspace
    /// view, and plugins reach only workspaces). Its name is the folder's
    /// ([`folders::derive_name`]), or that name with `-2` to `-99` when
    /// another folder has it. `Ok(None)` when a workspace holds it
    /// already, and for a filesystem root or `home` (the user's home
    /// folder), which would hand plugins every file. Blocking (file I/O).
    pub fn adopt(
        &self,
        folder: &Path,
        home: Option<&Path>,
    ) -> Result<Option<WorkspaceRef>, AddError> {
        let Some(text) = folder.to_str() else {
            return Ok(None);
        };
        if !folder.is_absolute() || !folders::local(folder) {
            return Ok(None);
        }
        let root = canonical(text);
        if root.parent().is_none() || home.is_some_and(|h| folders::same(&canonical_path(h), &root))
        {
            return Ok(None);
        }
        if self.handle_for(&root).is_some() {
            return Ok(None);
        }
        let base = folders::derive_name(&root);
        for n in 1..100 {
            let name = if n == 1 {
                base.clone()
            } else {
                format!("{base}-{n}")
            };
            match self.add(&name, root.clone()) {
                Ok((handle, _)) => return Ok(Some(handle)),
                Err(AddError::NameTaken(_)) => continue,
                Err(e) => return Err(e),
            }
        }
        Err(AddError::NameTaken(base))
    }

    fn swap(&self, roots: BTreeMap<String, PathBuf>) {
        *self.roots.write().unwrap_or_else(PoisonError::into_inner) = roots;
    }

    /// The workspace whose root holds `path` (the deepest, when roots
    /// nest), compared component-wise by [`folders::inside`]'s rules (on
    /// Windows without case or the `\\?\` prefix).
    pub fn handle_for(&self, path: &Path) -> Option<WorkspaceRef> {
        let roots = self.snapshot();
        roots
            .iter()
            .filter(|(_, root)| folders::inside(path, root))
            .max_by_key(|(_, root)| folders::depth(root))
            .and_then(|(name, _)| self.handle(name))
    }

    /// The folder `handle` names on this node (its rev aside); `None` for
    /// another owner's or node's handle and for an unknown name. The
    /// Warden's `Workspaces::root`.
    pub fn root(&self, handle: &WorkspaceRef) -> Option<PathBuf> {
        if handle.owner() != self.owner || handle.node() != self.node {
            return None;
        }
        self.snapshot().get(handle.name()).cloned()
    }
}

impl h7_warden::Workspaces for WorkspaceBook {
    fn root(&self, handle: &WorkspaceRef) -> Option<PathBuf> {
        WorkspaceBook::root(self, handle)
    }
}
