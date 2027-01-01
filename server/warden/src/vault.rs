//! Secrets. A value goes in once and comes out only through
//! [`Vault::inject`] into a [`SecretSink`]: a child process environment
//! at launch, or (API backend) a request at send time. Values have no
//! Display, Clone, Serialize or getter and are zeroed on drop, so they
//! cannot reach logs, replicas or envelopes by accident.
//!
//! Every heap copy of a value is zeroed before it is freed: the file
//! buffer, the values, and whatever parsed strings are not kept (values
//! outside `[secrets]`, non-string values, the rest of the file after an
//! error). One gap: when the vault file is not valid TOML, the `toml`
//! crate's parse error holds its own copy of the file text, which is
//! freed without being zeroed when the error drops. That copy is never
//! displayed; [`Vault::load`] reports only the line number. A
//! `std::process::Command` keeps its own unzeroed copy of each injected
//! value, and its `Debug` prints them: format commands only through
//! [`RedactedCommand`].

use std::collections::BTreeMap;
use std::fmt;
use std::fs::File;
use std::io::{self, Read};
use std::path::Path;

use h7_errors::codes;
use zeroize::{Zeroize, Zeroizing};

/// The name a secret is stored under: 1 to 64 of `A-Z a-z 0-9 _ - .`.
/// Names are not secret; they show up in `Debug` and errors.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SecretName(String);

impl SecretName {
    pub fn new(name: &str) -> Result<SecretName, VaultError> {
        let ok = !name.is_empty()
            && name.len() <= 64
            && name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'));
        if ok {
            Ok(SecretName(name.to_owned()))
        } else {
            Err(VaultError::BadName(name.to_owned()))
        }
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for SecretName {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A secret value. Zeroed on drop; `Debug` prints `[redacted]`. There is
/// deliberately no Clone, Display, Serialize or getter.
pub struct SecretValue(Zeroizing<String>);

impl SecretValue {
    pub fn new(value: String) -> SecretValue {
        SecretValue(Zeroizing::new(value))
    }

    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl fmt::Debug for SecretValue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("SecretValue([redacted])")
    }
}

/// Where a secret may go: a child environment, or a request header.
pub trait SecretSink {
    fn put_secret(&mut self, key: &str, value: &str);
}

impl SecretSink for std::process::Command {
    fn put_secret(&mut self, key: &str, value: &str) {
        self.env(key, value);
    }
}

#[cfg(feature = "tokio")]
impl SecretSink for tokio::process::Command {
    fn put_secret(&mut self, key: &str, value: &str) {
        self.env(key, value);
    }
}

/// `Debug` for a command that may hold injected secrets. The standard
/// `Command`'s own `Debug` prints the value of every variable set with
/// `env`, so `{cmd:?}` in a log, error or panic leaks what
/// [`Vault::inject`] put there. This prints the program, arguments,
/// folder and variable names only: every value is `[redacted]` (or
/// `[removed]`). Log or format commands only through it; for a tokio
/// command use `RedactedCommand::new(cmd.as_std())`. Arguments are shown,
/// so never pass a secret as one.
pub struct RedactedCommand<'a>(&'a std::process::Command);

impl<'a> RedactedCommand<'a> {
    pub fn new(command: &'a std::process::Command) -> RedactedCommand<'a> {
        RedactedCommand(command)
    }
}

impl fmt::Debug for RedactedCommand<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        /// Writes its text unquoted.
        struct Marker(&'static str);
        impl fmt::Debug for Marker {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(self.0)
            }
        }
        /// The variables as `{"NAME": [redacted], ...}`.
        struct Env<'a>(&'a std::process::Command);
        impl fmt::Debug for Env<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let mut map = f.debug_map();
                for (key, value) in self.0.get_envs() {
                    let shown = if value.is_some() {
                        "[redacted]"
                    } else {
                        "[removed]"
                    };
                    map.entry(&key, &Marker(shown));
                }
                map.finish()
            }
        }
        let cmd = self.0;
        let args: Vec<&std::ffi::OsStr> = cmd.get_args().collect();
        f.debug_struct("Command")
            .field("program", &cmd.get_program())
            .field("args", &args)
            .field("cwd", &cmd.get_current_dir())
            .field("env", &Env(cmd))
            .finish()
    }
}

/// The largest vault file [`Vault::load`] reads: 1 MiB.
pub const MAX_VAULT_BYTES: usize = 1 << 20;

/// Named secrets. `Debug` lists names only.
#[derive(Default)]
pub struct Vault {
    secrets: BTreeMap<SecretName, SecretValue>,
}

impl fmt::Debug for Vault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names: Vec<&str> = self.secrets.keys().map(SecretName::as_str).collect();
        f.debug_struct("Vault").field("names", &names).finish()
    }
}

impl Vault {
    pub fn new() -> Vault {
        Vault::default()
    }

    pub fn insert(&mut self, name: SecretName, value: SecretValue) {
        self.secrets.insert(name, value);
    }

    pub fn remove(&mut self, name: &SecretName) -> bool {
        self.secrets.remove(name).is_some()
    }

    pub fn contains(&self, name: &SecretName) -> bool {
        self.secrets.contains_key(name)
    }

    pub fn names(&self) -> impl Iterator<Item = &SecretName> {
        self.secrets.keys()
    }

    /// Puts each wanted secret into `sink` under its key. All or nothing:
    /// every key and name is checked before anything is put.
    pub fn inject<S: SecretSink + ?Sized>(
        &self,
        wanted: &[(&str, &SecretName)],
        sink: &mut S,
    ) -> Result<(), VaultError> {
        for (key, name) in wanted {
            if key.is_empty() || key.contains(['=', '\0']) {
                return Err(VaultError::BadEnvKey((*key).to_owned()));
            }
            if !self.secrets.contains_key(*name) {
                return Err(VaultError::Missing(name.as_str().to_owned()));
            }
        }
        for (key, name) in wanted {
            if let Some(value) = self.secrets.get(*name) {
                sink.put_secret(key, &value.0);
            }
        }
        Ok(())
    }

    /// Reads `[secrets] NAME = "value"` from a TOML file only its owner can
    /// read. A missing file is an empty vault. Permissions are checked on
    /// the open handle before anything is read, so a too-open file's
    /// secrets never enter memory. Errors never quote the file. The path
    /// in an error renders with `{:?}`, so control characters and ANSI
    /// escapes in it reach logs and the TUI escaped, never raw.
    pub fn load(path: &Path) -> Result<Vault, VaultError> {
        let shown = format!("{path:?}");
        let io_err = |e: io::Error| VaultError::Io(format!("{shown}: {}", e.kind()));
        let mut file = match File::open(path) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vault::new()),
            Err(e) => return Err(io_err(e)),
        };
        let size = check_private(&file, &shown)?;
        if size > MAX_VAULT_BYTES {
            return Err(VaultError::Io(format!(
                "{shown}: larger than {MAX_VAULT_BYTES} bytes"
            )));
        }
        let bytes = read_exact_size(&mut file, size, &shown)?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|_| VaultError::Parse(format!("{shown}: not UTF-8")))?;

        let table: toml::Table = toml::from_str(text)
            .map_err(|e| VaultError::Parse(format!("{shown}: {}", line_of(text, e.span()))))?;
        // Whatever is not moved into the vault (values outside
        // `[secrets]`, a value that is not a string, the rest of the file
        // after an error) is zeroed when this drops.
        let mut table = Scrubbed(table);
        let mut vault = Vault::new();
        let secrets = match table.0.get_mut("secrets") {
            None => return Ok(vault),
            Some(toml::Value::Table(secrets)) => secrets,
            Some(_) => {
                return Err(VaultError::Parse(format!(
                    "{shown}: [secrets] is not a table"
                )));
            }
        };
        for (name, value) in secrets.iter_mut() {
            let Ok(secret_name) = SecretName::new(name) else {
                return Err(VaultError::Parse(format!(
                    "{shown}: bad secret name {name:?}"
                )));
            };
            let toml::Value::String(value) = value else {
                return Err(VaultError::Parse(format!(
                    "{shown}: secret {name} is not a string"
                )));
            };
            // Moved, not copied: the parsed string becomes the zeroized value.
            let value = SecretValue::new(std::mem::take(value));
            vault.insert(secret_name, value);
        }
        Ok(vault)
    }

    /// The vault file's text, the format `load` reads: `[secrets]` and one
    /// `"NAME" = "value"` line per secret (names are quoted because `.` is
    /// allowed in them). Zeroized on drop; the capacity is reserved first
    /// so no unwiped copy is left behind by a reallocation. The caller writes
    /// it with an owner-only atomic writer (`h7_store::atomic::write`).
    ///
    /// The text holds every secret in clear, and its `Debug` prints it:
    /// never log or format it.
    pub fn to_toml(&self) -> Zeroizing<String> {
        use std::fmt::Write as _;
        // Worst case per char is a 6-byte `\uXXXX`, and every char is at
        // least one byte; each line adds the name and 8 bytes of quoting.
        let cap = 16
            + self
                .secrets
                .iter()
                .map(|(name, value)| name.as_str().len() + value.0.len() * 6 + 8)
                .sum::<usize>();
        let mut out = Zeroizing::new(String::with_capacity(cap));
        out.push_str("[secrets]\n");
        for (name, value) in &self.secrets {
            out.push('"');
            out.push_str(name.as_str());
            out.push_str("\" = \"");
            for c in value.0.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if c.is_control() => {
                        let _ = write!(out, "\\u{:04X}", u32::from(c));
                    }
                    c => out.push(c),
                }
            }
            out.push_str("\"\n");
        }
        out
    }
}

/// A parsed vault file whose strings are zeroed on drop. Only strings can
/// hold a secret's bytes; keys are names, which are not secret.
struct Scrubbed(toml::Table);

impl Drop for Scrubbed {
    fn drop(&mut self) {
        for (_, value) in self.0.iter_mut() {
            scrub(value);
        }
    }
}

fn scrub(value: &mut toml::Value) {
    match value {
        toml::Value::String(s) => s.zeroize(),
        toml::Value::Array(items) => items.iter_mut().for_each(scrub),
        toml::Value::Table(table) => {
            for (_, v) in table.iter_mut() {
                scrub(v);
            }
        }
        toml::Value::Integer(_)
        | toml::Value::Float(_)
        | toml::Value::Boolean(_)
        | toml::Value::Datetime(_) => {}
    }
}

/// Reads exactly `size` bytes into a buffer allocated once and zeroed on
/// drop. A file that grew since it was measured is refused rather than
/// read into a reallocated (and unzeroed) buffer.
fn read_exact_size(
    file: &mut File,
    size: usize,
    shown: &str,
) -> Result<Zeroizing<Vec<u8>>, VaultError> {
    let mut buf = Zeroizing::new(vec![0u8; size.saturating_add(1)]);
    let mut filled = 0;
    while let Some(rest) = buf.get_mut(filled..) {
        if rest.is_empty() {
            break;
        }
        match file.read(rest) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(VaultError::Io(format!("{shown}: {}", e.kind()))),
        }
    }
    if filled > size {
        return Err(VaultError::Io(format!("{shown}: changed while being read")));
    }
    buf.truncate(filled);
    Ok(buf)
}

/// "bad TOML at line N", counted from the error's span. Never the toml
/// error's own text: it quotes the offending line, which may be a secret.
fn line_of(text: &str, span: Option<std::ops::Range<usize>>) -> String {
    match span {
        Some(span) => {
            let upto = span.start.min(text.len());
            let line = text
                .get(..upto)
                .map_or(0, |s| s.bytes().filter(|b| *b == b'\n').count())
                + 1;
            format!("bad TOML at line {line}")
        }
        None => "bad TOML".to_owned(),
    }
}

/// Refuses a file group or others can read; returns its size.
#[cfg(unix)]
fn check_private(file: &File, shown: &str) -> Result<usize, VaultError> {
    use std::os::unix::fs::PermissionsExt;
    let meta = file
        .metadata()
        .map_err(|e| VaultError::Io(format!("{shown}: {}", e.kind())))?;
    if !meta.is_file() {
        return Err(VaultError::Io(format!("{shown}: not a regular file")));
    }
    if meta.permissions().mode() & 0o077 != 0 {
        return Err(VaultError::TooOpen(shown.to_owned()));
    }
    Ok(usize::try_from(meta.len()).unwrap_or(usize::MAX))
}

/// Windows relies on the `%USERPROFILE%` ACL; no mode check.
#[cfg(not(unix))]
fn check_private(file: &File, shown: &str) -> Result<usize, VaultError> {
    let meta = file
        .metadata()
        .map_err(|e| VaultError::Io(format!("{shown}: {}", e.kind())))?;
    if !meta.is_file() {
        return Err(VaultError::Io(format!("{shown}: not a regular file")));
    }
    Ok(usize::try_from(meta.len()).unwrap_or(usize::MAX))
}

/// Why the vault refused. Messages carry no code; `code()` returns it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum VaultError {
    #[error("{0:?} must be 1 to 64 of A-Z a-z 0-9 _ - .")]
    BadName(String),
    #[error("{0:?} is not a valid environment variable name")]
    BadEnvKey(String),
    #[error("no secret named {0}")]
    Missing(String),
    #[error("{0}")]
    Io(String),
    #[error("{0}")]
    Parse(String),
    #[error("{0} can be read by other users; chmod 600 it")]
    TooOpen(String),
}

impl VaultError {
    pub fn code(&self) -> &'static str {
        match self {
            VaultError::BadName(_) => codes::VAULT_BAD_NAME.as_str(),
            VaultError::BadEnvKey(_) => codes::VAULT_BAD_ENV_KEY.as_str(),
            VaultError::Missing(_) => codes::VAULT_MISSING.as_str(),
            VaultError::Io(_) => codes::VAULT_IO.as_str(),
            VaultError::Parse(_) => codes::VAULT_PARSE.as_str(),
            VaultError::TooOpen(_) => codes::VAULT_TOO_OPEN.as_str(),
        }
    }

    /// Word for word the registry's `next` for `code()` (spec 10.2: one
    /// registry); a test holds the two together.
    pub fn next_step(&self) -> &'static str {
        match self {
            VaultError::BadName(_) => "use 1 to 64 of A-Z a-z 0-9 _ - .",
            VaultError::BadEnvKey(_) => "use a plain environment variable name",
            VaultError::Missing(_) => "add it with h7 vault set, or check its name",
            VaultError::Io(_) => "check that H7_HOME is writable",
            VaultError::Parse(_) => "fix the vault file, or restore it from a backup",
            VaultError::TooOpen(_) => "chmod 600 the vault file",
        }
    }
}
