#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use h7_warden::{
    MAX_VAULT_BYTES, RedactedCommand, SecretName, SecretSink, SecretValue, Vault, VaultError,
};

const VALUE: &str = "sk-very-secret-123";

fn name(n: &str) -> SecretName {
    SecretName::new(n).unwrap()
}

fn vault() -> Vault {
    let mut v = Vault::new();
    v.insert(name("API_KEY"), SecretValue::new(VALUE.into()));
    v
}

fn write_mode(path: &Path, bytes: &[u8], mode: u32) {
    std::fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
    }
    #[cfg(not(unix))]
    let _ = mode;
}

fn write_private(path: &Path, text: &str) {
    write_mode(path, text.as_bytes(), 0o600);
}

/// The code a `VaultError` carries: its message prefix.
fn code(e: &VaultError) -> String {
    e.to_string()
        .split(':')
        .next()
        .unwrap_or_default()
        .to_owned()
}

// ---------------------------------------------------------------------
// No Clone, Display or getter (compile time)
// ---------------------------------------------------------------------

/// Compiles only if `$ty` implements none of the traits: with an impl,
/// `AmbiguousIfImpl<_>` has two candidates and inference fails.
macro_rules! assert_not_impl {
    ($ty:ty: $($tr:path),+ $(,)?) => {$(
        const _: fn() = || {
            trait AmbiguousIfImpl<A> {
                fn some_item() {}
            }
            impl<T: ?Sized> AmbiguousIfImpl<()> for T {}
            #[allow(dead_code)]
            struct Invalid;
            impl<T: ?Sized + $tr> AmbiguousIfImpl<Invalid> for T {}
            let _ = <$ty as AmbiguousIfImpl<_>>::some_item;
        };
    )+};
}

assert_not_impl!(SecretValue: Clone, Copy, std::fmt::Display, AsRef<str>, AsRef<[u8]>,
    std::ops::Deref, std::borrow::Borrow<str>, Into<String>, PartialEq, std::hash::Hash);
assert_not_impl!(Vault: Clone, Copy, std::fmt::Display, PartialEq, std::ops::Deref);

// ---------------------------------------------------------------------
// Debug
// ---------------------------------------------------------------------

#[test]
fn debug_never_shows_values() {
    let v = vault();
    let shown = format!("{v:?}");
    assert!(!shown.contains(VALUE));
    assert!(shown.contains("API_KEY"));
    let value = format!("{:?}", SecretValue::new(VALUE.into()));
    assert!(!value.contains("sk-"));
    assert_eq!(SecretValue::new(VALUE.into()).len(), VALUE.len());
}

fn injected_command() -> Command {
    let mut cmd = Command::new("true");
    cmd.arg("--flag");
    cmd.env("PLAIN", "visible").env_remove("GONE");
    vault()
        .inject(&[("ANTHROPIC_API_KEY", &name("API_KEY"))], &mut cmd)
        .unwrap();
    cmd
}

#[test]
fn redacted_command_shows_names_never_values() {
    let cmd = injected_command();
    for text in [
        format!("{:?}", RedactedCommand::new(&cmd)),
        format!("{:#?}", RedactedCommand::new(&cmd)),
    ] {
        assert!(!text.contains(VALUE), "{text}");
        assert!(
            !text.contains("visible"),
            "plain values are hidden too: {text}"
        );
        for shown in ["true", "--flag", "ANTHROPIC_API_KEY", "PLAIN", "GONE"] {
            assert!(text.contains(shown), "{shown} missing from {text}");
        }
        assert!(text.contains("[redacted]") && text.contains("[removed]"));
    }
}

#[cfg(feature = "tokio")]
#[test]
fn redacted_command_shows_names_never_values_for_tokio() {
    let mut cmd = tokio::process::Command::new("true");
    vault()
        .inject(&[("ANTHROPIC_API_KEY", &name("API_KEY"))], &mut cmd)
        .unwrap();
    let text = format!("{:#?}", RedactedCommand::new(cmd.as_std()));
    assert!(!text.contains(VALUE), "{text}");
    assert!(text.contains("ANTHROPIC_API_KEY") && text.contains("[redacted]"));
}

// ---------------------------------------------------------------------
// Inject
// ---------------------------------------------------------------------

#[test]
fn inject_sets_the_child_environment() {
    let mut cmd = Command::new("true");
    vault()
        .inject(&[("ANTHROPIC_API_KEY", &name("API_KEY"))], &mut cmd)
        .unwrap();
    let envs: Vec<_> = cmd.get_envs().collect();
    assert!(envs.contains(&(OsStr::new("ANTHROPIC_API_KEY"), Some(OsStr::new(VALUE)))));
}

#[test]
fn a_missing_secret_injects_nothing() {
    let mut cmd = Command::new("true");
    let err = vault()
        .inject(&[("A", &name("API_KEY")), ("B", &name("NOPE"))], &mut cmd)
        .unwrap_err();
    assert_eq!(err, VaultError::Missing("NOPE".into()));
    assert_eq!(code(&err), "h7/vault_missing");
    assert_eq!(cmd.get_envs().count(), 0);
}

#[test]
fn bad_env_keys_and_names_are_refused() {
    let mut cmd = Command::new("true");
    for key in ["", "A=B", "A\0B"] {
        let err = vault()
            .inject(&[(key, &name("API_KEY"))], &mut cmd)
            .unwrap_err();
        assert!(matches!(err, VaultError::BadEnvKey(_)), "{key:?}: {err}");
        assert_eq!(code(&err), "h7/vault_bad_env_key");
    }
    assert_eq!(cmd.get_envs().count(), 0);
    let long = "x".repeat(65);
    for bad in ["", "a b", "x/y", long.as_str()] {
        let err = SecretName::new(bad).unwrap_err();
        assert!(matches!(err, VaultError::BadName(_)), "{bad:?}");
        assert_eq!(code(&err), "h7/vault_bad_name");
    }
}

#[test]
fn any_sink_can_receive_secrets() {
    struct Headers(BTreeMap<String, String>);
    impl SecretSink for Headers {
        fn put_secret(&mut self, key: &str, value: &str) {
            self.0.insert(key.to_owned(), value.to_owned());
        }
    }
    let mut headers = Headers(BTreeMap::new());
    vault()
        .inject(&[("x-api-key", &name("API_KEY"))], &mut headers)
        .unwrap();
    assert_eq!(headers.0.get("x-api-key").map(String::as_str), Some(VALUE));
}

// ---------------------------------------------------------------------
// Load
// ---------------------------------------------------------------------

#[derive(Default)]
struct MapSink(BTreeMap<String, String>);

impl SecretSink for MapSink {
    fn put_secret(&mut self, key: &str, value: &str) {
        self.0.insert(key.to_owned(), value.to_owned());
    }
}

fn load_text(text: &str) -> Result<Vault, VaultError> {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.toml");
    write_private(&path, text);
    Vault::load(&path)
}

#[test]
fn load_reads_the_secrets_table() {
    let v = load_text("[secrets]\nAPI_KEY = \"sk-1\"\nOTHER = \"x\"\n").unwrap();
    assert!(v.contains(&name("API_KEY")) && v.contains(&name("OTHER")));
    assert_eq!(v.names().count(), 2);
    let mut got = MapSink::default();
    v.inject(&[("A", &name("API_KEY")), ("O", &name("OTHER"))], &mut got)
        .unwrap();
    assert_eq!(got.0.get("A").map(String::as_str), Some("sk-1"));
    assert_eq!(got.0.get("O").map(String::as_str), Some("x"));
}

#[test]
fn a_file_at_the_size_cap_still_loads() {
    let head = "[secrets]\nA = \"";
    let tail = "\"\n";
    let fill = MAX_VAULT_BYTES - head.len() - tail.len();
    let text = format!("{head}{}{tail}", "x".repeat(fill));
    assert_eq!(text.len(), MAX_VAULT_BYTES);
    let v = load_text(&text).unwrap();
    let mut got = MapSink::default();
    v.inject(&[("A", &name("A"))], &mut got).unwrap();
    assert_eq!(got.0.get("A").map(String::len), Some(fill));
}

#[test]
fn a_missing_file_is_an_empty_vault() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        Vault::load(&dir.path().join("none.toml"))
            .unwrap()
            .names()
            .count(),
        0
    );
}

/// What sits at the vault path for a `load_errors` row.
enum Content {
    File(Vec<u8>),
    Folder,
}

/// One failing load: the file at the path, its unix mode, the variant
/// and code the error must have, and text the message must show.
struct LoadError {
    name: &'static str,
    file: &'static str,
    content: Content,
    mode: u32,
    variant: VaultError,
    code: &'static str,
    shows: &'static [&'static str],
}

fn file(parts: &[&[u8]]) -> Content {
    Content::File(parts.concat())
}

fn load_error_rows() -> Vec<LoadError> {
    let v = VALUE.as_bytes();
    let parse = || VaultError::Parse(String::new());
    let io = || VaultError::Io(String::new());
    let mut oversized = [&b"[secrets]\nA = \""[..], v].concat();
    oversized.resize(MAX_VAULT_BYTES - 1, b'x');
    oversized.extend_from_slice(b"\"\n");
    let mut rows = vec![
        LoadError {
            name: "bad TOML reports only the line",
            file: "vault.toml",
            content: file(&[b"[secrets]\nAPI_KEY = \"", v, b"\n"]),
            mode: 0o600,
            variant: parse(),
            code: "h7/vault_parse",
            shows: &["line 2"],
        },
        LoadError {
            name: "a secret that is an array",
            file: "vault.toml",
            content: file(&[b"[secrets]\nA = [\"", v, b"\"]\n"]),
            mode: 0o600,
            variant: parse(),
            code: "h7/vault_parse",
            shows: &["not a string"],
        },
        LoadError {
            name: "a secret that is an integer",
            file: "vault.toml",
            content: file(&[b"[secrets]\nA = \"", v, b"\"\nB = 12345\n"]),
            mode: 0o600,
            variant: parse(),
            code: "h7/vault_parse",
            shows: &["not a string"],
        },
        LoadError {
            name: "[secrets] that is not a table",
            file: "vault.toml",
            content: file(&[b"secrets = \"", v, b"\"\n"]),
            mode: 0o600,
            variant: parse(),
            code: "h7/vault_parse",
            shows: &["not a table"],
        },
        LoadError {
            name: "a bad secret name names the file and the name",
            file: "vault.toml",
            content: file(&[b"[secrets]\n\"bad name\" = \"", v, b"\"\n"]),
            mode: 0o600,
            variant: parse(),
            code: "h7/vault_parse",
            shows: &["vault.toml", "bad name"],
        },
        LoadError {
            name: "invalid UTF-8",
            file: "vault.toml",
            content: file(&[b"[secrets]\nA = \"", v, b"\xff\xfe\"\n"]),
            mode: 0o600,
            variant: parse(),
            code: "h7/vault_parse",
            shows: &["not UTF-8"],
        },
        LoadError {
            name: "one byte over the size cap",
            file: "vault.toml",
            content: Content::File(oversized),
            mode: 0o600,
            variant: io(),
            code: "h7/vault_io",
            shows: &["larger than"],
        },
        LoadError {
            name: "a folder is not a vault",
            file: "folder.toml",
            content: Content::Folder,
            mode: 0o700,
            variant: io(),
            code: "h7/vault_io",
            shows: &["folder.toml"],
        },
    ];
    if cfg!(unix) {
        rows.push(LoadError {
            name: "a file others can read",
            file: "vault.toml",
            content: file(&[b"[secrets]\nA = \"", v, b"\"\n"]),
            mode: 0o644,
            variant: VaultError::TooOpen(String::new()),
            code: "h7/vault_too_open",
            shows: &["chmod 600"],
        });
        // Windows refuses control characters in file names.
        rows.push(LoadError {
            name: "control characters in the path are escaped",
            file: "a\u{1b}[31m\nb.toml",
            content: file(&[b"not = [toml ", v]),
            mode: 0o600,
            variant: parse(),
            code: "h7/vault_parse",
            shows: &["\\u{1b}[31m\\nb.toml"],
        });
    }
    rows
}

/// Every way a vault file fails to load: the right variant and stable
/// code, never the secret value, and no raw control character (the path
/// is escaped).
#[test]
fn load_errors() {
    let mut codes = BTreeSet::new();
    for row in load_error_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(row.file);
        match &row.content {
            Content::File(bytes) => write_mode(&path, bytes, row.mode),
            Content::Folder => {
                std::fs::create_dir(&path).unwrap();
                #[cfg(unix)]
                {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(row.mode))
                        .unwrap();
                }
            }
        }
        let name = row.name;
        let err = Vault::load(&path).expect_err(name);
        let shown = err.to_string();
        assert_eq!(
            std::mem::discriminant(&err),
            std::mem::discriminant(&row.variant),
            "{name}: {shown}"
        );
        assert_eq!(code(&err), row.code, "{name}: {shown}");
        for text in [&shown, &format!("{err:?}")] {
            assert!(!text.contains(VALUE), "{name}: echoes the value: {text}");
        }
        assert!(
            !shown.chars().any(char::is_control),
            "{name}: raw control character in {shown:?}"
        );
        for want in row.shows {
            assert!(
                shown.contains(want),
                "{name}: {want:?} missing from {shown}"
            );
        }
        codes.insert(row.code);
    }
    let mut every = BTreeSet::from(["h7/vault_io", "h7/vault_parse"]);
    if cfg!(unix) {
        every.insert("h7/vault_too_open");
    }
    assert_eq!(codes, every, "every load error variant is reached");
}
