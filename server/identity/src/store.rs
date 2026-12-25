//! Keys on disk: `<H7_HOME>/identity/<kind>/<name>.key`, 32 raw seed
//! bytes, owner-only on Unix, written whole (temporary file, sync, rename).
//! On Windows the folder relies on the `%USERPROFILE%` ACL. Names: the
//! node key is `node/<node petname>`, a client key `client/<client id>`;
//! agents act under their thread's grants and get no key files in 0.6.0.
//! The home folder comes from the caller (`h7_config::h7_home()`).

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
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
        let bytes = match fs::read(&path) {
            Ok(bytes) => Zeroizing::new(bytes),
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(source) => return Err(IdentityError::Io { path, source }),
        };
        let seed: Zeroizing<[u8; 32]> = Zeroizing::new(
            bytes
                .as_slice()
                .try_into()
                .map_err(|_| IdentityError::BadKeyFile { path: path.clone() })?,
        );
        Ok(Some(Keypair::from_seed(kind, &seed)))
    }

    /// Loads the key, or makes and saves one. Two processes racing here
    /// end up with the same key: the second one's write fails with
    /// "already exists" and it loads the first one's.
    pub fn load_or_create(&self, kind: KeyKind, name: &str) -> Result<Keypair, IdentityError> {
        if let Some(kp) = self.load(kind, name)? {
            return Ok(kp);
        }
        let kp = Keypair::generate(kind)?;
        let path = self.path(kind, name)?;
        match write_new(&path, kp.seed().as_slice()) {
            Ok(()) => Ok(kp),
            Err(IdentityError::Io { source, .. })
                if source.kind() == io::ErrorKind::AlreadyExists =>
            {
                self.load(kind, name)?
                    .ok_or(IdentityError::BadKeyFile { path })
            }
            Err(e) => Err(e),
        }
    }

    pub fn save(&self, keypair: &Keypair, name: &str) -> Result<(), IdentityError> {
        let path = self.path(keypair.kind(), name)?;
        write_atomic(&path, keypair.seed().as_slice(), true)
    }
}

/// Key and petname rule: 1 to 64 of `a-z 0-9 - _`.
pub(crate) fn check_name(name: &str) -> Result<(), IdentityError> {
    let ok = !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(IdentityError::BadName(name.to_owned()))
    }
}

/// Writes `bytes` whole over `path`: a fresh temporary file beside it,
/// synced, then renamed. `private`: owner-only on Unix.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8], private: bool) -> Result<(), IdentityError> {
    let tmp = temp_path(path);
    write_temp(&tmp, bytes, private)?;
    fs::rename(&tmp, path).map_err(|source| {
        let _ = fs::remove_file(&tmp);
        IdentityError::Io {
            path: path.to_owned(),
            source,
        }
    })
}

/// Like [`write_atomic`] but never replaces: fails with `AlreadyExists`.
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), IdentityError> {
    let tmp = temp_path(path);
    write_temp(&tmp, bytes, true)?;
    let linked = fs::hard_link(&tmp, path);
    let _ = fs::remove_file(&tmp);
    linked.map_err(|source| IdentityError::Io {
        path: path.to_owned(),
        source,
    })
}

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

fn write_temp(tmp: &Path, bytes: &[u8], private: bool) -> Result<(), IdentityError> {
    let io_err = |source: io::Error| IdentityError::Io {
        path: tmp.to_owned(),
        source,
    };
    if let Some(dir) = tmp.parent() {
        fs::create_dir_all(dir).map_err(|source| IdentityError::Io {
            path: dir.to_owned(),
            source,
        })?;
    }
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    restrict(&mut options, private);
    let mut file = options.open(tmp).map_err(io_err)?;
    if let Err(source) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        let _ = fs::remove_file(tmp);
        return Err(io_err(source));
    }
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
