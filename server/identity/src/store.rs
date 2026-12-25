//! Keys on disk: `<H7_HOME>/identity/<kind>/<name>.key`, 32 raw seed
//! bytes, owner-only on Unix (files and folders), written whole (temporary
//! file, sync, rename, folder sync).
//! On Windows the folder relies on the `%USERPROFILE%` ACL. Names: the
//! node key is `node/<node petname>`, a client key `client/<client id>`;
//! agents act under their thread's grants and get no key files in 0.6.0.
//! The home folder comes from the caller (`h7_config::h7_home()`).

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use zeroize::Zeroizing;

use crate::{IdentityError, KeyKind, Keypair};

/// The key folder of one H7 home.
#[derive(Clone, Debug)]
pub struct KeyStore {
    root: PathBuf,
}

impl KeyStore {
    pub fn open(home: &Path) -> KeyStore {
        KeyStore {
            root: home.join("identity"),
        }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path(&self, kind: KeyKind, name: &str) -> Result<PathBuf, IdentityError> {
        check_name(name)?;
        Ok(self.root.join(kind.name()).join(format!("{name}.key")))
    }

    pub fn load(&self, kind: KeyKind, name: &str) -> Result<Option<Keypair>, IdentityError> {
        let path = self.path(kind, name)?;
        let file = match File::open(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(IdentityError::Io { path, source }),
        };
        // A key file is 32 bytes: read one more to tell "too long" apart,
        // and never read a large file whole.
        let mut bytes = Zeroizing::new(Vec::with_capacity(SEED_LEN + 1));
        if let Err(source) = file.take(SEED_LEN as u64 + 1).read_to_end(&mut bytes) {
            return Err(IdentityError::Io { path, source });
        }
        let seed: Zeroizing<[u8; SEED_LEN]> = Zeroizing::new(
            bytes
                .as_slice()
                .try_into()
                .map_err(|_| IdentityError::BadKeyFile { path: path.clone() })?,
        );
        Ok(Some(Keypair::from_seed(kind, &seed)))
    }

    /// Loads the key, or makes and saves one. Two processes racing here
    /// end up with the same key: the second one finds the key file
    /// already there when it links its own, and loads the first one's.
    pub fn load_or_create(&self, kind: KeyKind, name: &str) -> Result<Keypair, IdentityError> {
        if let Some(kp) = self.load(kind, name)? {
            return Ok(kp);
        }
        let kp = Keypair::generate(kind)?;
        let path = self.path(kind, name)?;
        match write_new(&path, kp.seed().as_slice())? {
            Written::Created => Ok(kp),
            Written::AlreadyThere => self
                .load(kind, name)?
                .ok_or(IdentityError::BadKeyFile { path }),
        }
    }

    pub fn save(&self, keypair: &Keypair, name: &str) -> Result<(), IdentityError> {
        let path = self.path(keypair.kind(), name)?;
        write_atomic(&path, keypair.seed().as_slice(), true)
    }
}

const SEED_LEN: usize = 32;

/// Names Windows maps to devices whatever the extension (`nul.key` is
/// the null device). Refused everywhere, as names move between nodes.
const WINDOWS_DEVICE_NAMES: [&str; 24] = [
    "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
    "com8", "com9", "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8",
    "lpt9",
];

/// Key and petname rule: 1 to 64 of `a-z 0-9 - _`, not a Windows device
/// name.
pub(crate) fn check_name(name: &str) -> Result<(), IdentityError> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_')
        && !WINDOWS_DEVICE_NAMES.contains(&name);
    if ok {
        Ok(())
    } else {
        Err(IdentityError::BadName(name.to_owned()))
    }
}

/// Writes `bytes` whole over `path`: a fresh temporary file beside it,
/// synced, renamed, then the folder synced. `private`: owner-only on Unix.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8], private: bool) -> Result<(), IdentityError> {
    let tmp = write_temp(path, bytes, private)?;
    fs::rename(&tmp, path).map_err(|source| {
        let _ = fs::remove_file(&tmp);
        IdentityError::Io {
            path: path.to_owned(),
            source,
        }
    })?;
    sync_dir(path)
}

/// What [`write_new`] did.
enum Written {
    Created,
    /// The key file was already there; it was left alone.
    AlreadyThere,
}

/// Like [`write_atomic`] but never replaces an existing file. Only the
/// final hard link's "already exists" means [`Written::AlreadyThere`]:
/// a clash on a temporary name is retried inside [`write_temp`].
fn write_new(path: &Path, bytes: &[u8]) -> Result<Written, IdentityError> {
    let tmp = write_temp(path, bytes, true)?;
    let linked = fs::hard_link(&tmp, path);
    let _ = fs::remove_file(&tmp);
    match linked {
        Ok(()) => {
            sync_dir(path)?;
            Ok(Written::Created)
        }
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(Written::AlreadyThere),
        Err(source) => Err(IdentityError::Io {
            path: path.to_owned(),
            source,
        }),
    }
}

/// How many temporary names [`write_temp`] tries. A crash can leave
/// `<file>.tmp-<pid>-<n>` behind, and pids are reused (a container's
/// daemon is often pid 1 every time), so a name can already be taken.
const TEMP_TRIES: usize = 64;

fn temp_path(path: &Path) -> PathBuf {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed);
    let mut name = path
        .file_name()
        .map(|n| n.to_os_string())
        .unwrap_or_default();
    name.push(format!(".tmp-{}-{n}", std::process::id()));
    path.with_file_name(name)
}

/// Creates a fresh temporary file beside `path`, writes and syncs
/// `bytes`, and returns its path. A name already taken (a leftover, or
/// another writer) is skipped, never reused.
fn write_temp(path: &Path, bytes: &[u8], private: bool) -> Result<PathBuf, IdentityError> {
    if let Some(dir) = path.parent() {
        create_dirs(dir)?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    restrict(&mut options, private);
    let mut tmp = temp_path(path);
    let mut tries = 1;
    let mut file = loop {
        match options.open(&tmp) {
            Ok(file) => break file,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && tries < TEMP_TRIES => {
                tries += 1;
                tmp = temp_path(path);
            }
            Err(source) => return Err(IdentityError::Io { path: tmp, source }),
        }
    };
    if let Err(source) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(&tmp);
        return Err(IdentityError::Io { path: tmp, source });
    }
    Ok(tmp)
}

/// Key folders are owner-only on Unix, so other local users cannot list
/// node petnames and client ids.
fn create_dirs(dir: &Path) -> Result<(), IdentityError> {
    let mut builder = DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(dir).map_err(|source| IdentityError::Io {
        path: dir.to_owned(),
        source,
    })
}

/// Syncs the folder holding `path`, so a key just renamed or linked into
/// place survives a power loss. Windows has no folder sync.
#[cfg(unix)]
fn sync_dir(path: &Path) -> Result<(), IdentityError> {
    let Some(dir) = path.parent() else {
        return Ok(());
    };
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|source| IdentityError::Io {
            path: dir.to_owned(),
            source,
        })
}

#[cfg(not(unix))]
fn sync_dir(_path: &Path) -> Result<(), IdentityError> {
    Ok(())
}

#[cfg(unix)]
fn restrict(options: &mut OpenOptions, private: bool) {
    use std::os::unix::fs::OpenOptionsExt;
    if private {
        options.mode(0o600);
    }
}

#[cfg(not(unix))]
fn restrict(_options: &mut OpenOptions, _private: bool) {}
