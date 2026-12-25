#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use h7_warden::{MAX_VAULT_BYTES, SecretName, SecretSink, SecretValue, Vault, VaultError};

const VALUE: &str = "sk-very-secret-123";

fn name(n: &str) -> SecretName {
    SecretName::new(n).unwrap()
}

fn vault() -> Vault {
    let mut v = Vault::new();
    v.insert(name("API_KEY"), SecretValue::new(VALUE.into()));
    v
}

fn write_private(path: &Path, text: &str) {
    std::fs::write(path, text).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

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
    assert_eq!(cmd.get_envs().count(), 0);
}

#[test]
fn bad_env_keys_and_names_are_refused() {
    let mut cmd = Command::new("true");
    for key in ["", "A=B", "A\0B"] {
        assert!(matches!(
            vault().inject(&[(key, &name("API_KEY"))], &mut cmd),
            Err(VaultError::BadEnvKey(_))
        ));
    }
    let long = "x".repeat(65);
    for bad in ["", "a b", "x/y", long.as_str()] {
        assert!(SecretName::new(bad).is_err(), "{bad:?}");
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

#[test]
fn load_reads_the_secrets_table() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.toml");
    write_private(&path, "[secrets]\nAPI_KEY = \"sk-1\"\nOTHER = \"x\"\n");
    let v = Vault::load(&path).unwrap();
    assert!(v.contains(&name("API_KEY")) && v.contains(&name("OTHER")));
    assert_eq!(v.names().count(), 2);
    let mut got = MapSink::default();
    v.inject(&[("A", &name("API_KEY")), ("O", &name("OTHER"))], &mut got)
        .unwrap();
    assert_eq!(got.0.get("A").map(String::as_str), Some("sk-1"));
    assert_eq!(got.0.get("O").map(String::as_str), Some("x"));
}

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
fn shape_errors_are_parse_errors_that_never_echo_the_value() {
    for text in [
        "[secrets]\nA = [\"sk-x\"]\n",
        "secrets = \"sk-x\"\n",
        "[secrets]\n\"bad name\" = \"sk-x\"\n",
    ] {
        let err = load_text(text).unwrap_err();
        let shown = err.to_string();
        assert!(matches!(err, VaultError::Parse(_)), "{text:?}: {shown}");
        assert!(!shown.contains("sk-x"), "{shown}");
    }
}

#[test]
fn a_bad_secret_name_names_the_file() {
    let err = load_text("[secrets]\n\"bad name\" = \"v\"\n").unwrap_err();
    let shown = err.to_string();
    assert!(shown.contains("vault.toml"), "{shown}");
    assert!(shown.contains("bad name"), "{shown}");
}

#[test]
fn invalid_utf8_is_a_parse_error() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.toml");
    std::fs::write(&path, b"[secrets]\nA = \"\xff\xfe\"\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let err = Vault::load(&path).unwrap_err();
    assert!(matches!(err, VaultError::Parse(_)), "{err}");
    assert!(err.to_string().contains("not UTF-8"), "{err}");
}

#[test]
fn a_directory_is_not_a_vault() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let err = Vault::load(dir.path()).unwrap_err();
    assert!(matches!(err, VaultError::Io(_)), "{err}");
}

#[test]
fn an_oversized_file_is_refused() {
    let mut text = String::from("[secrets]\nA = \"");
    text.push_str(&"x".repeat(MAX_VAULT_BYTES));
    text.push_str("\"\n");
    let err = load_text(&text).unwrap_err();
    assert!(matches!(err, VaultError::Io(_)), "{err}");
    assert!(err.to_string().contains("larger than"), "{err}");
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

#[test]
fn parse_errors_never_echo_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.toml");
    write_private(&path, "[secrets]\nAPI_KEY = \"sk-unterminated\n");
    let err = Vault::load(&path).unwrap_err();
    let shown = err.to_string();
    assert!(matches!(err, VaultError::Parse(_)));
    assert!(!shown.contains("sk-unterminated"), "{shown}");
    assert!(shown.contains("line 2"), "{shown}");
}

#[cfg(unix)]
#[test]
fn a_file_others_can_read_is_refused() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.toml");
    std::fs::write(&path, "[secrets]\nA = \"b\"\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(Vault::load(&path), Err(VaultError::TooOpen(_))));
}
