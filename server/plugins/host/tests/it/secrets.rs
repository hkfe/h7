#![allow(clippy::unwrap_used, clippy::expect_used)]

//! A plugin's secret settings as its `Secrets` and `Net` tables see them:
//! only its own `secret = true` settings, set or not in the person's
//! `secrets.toml`, each sent only to its own hosts.

use h7_plugins_host::manifest::parse;
use h7_plugins_host::secrets::{origin_of, settings_for};

fn manifest(name: &str) -> h7_plugins_host::manifest::Manifest {
    parse(
        &format!(
            "schema = 4\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"d\"\n\
             [services]\nsecrets = \"^1\"\nnet = {{ version = \"^1\", hosts = [\"api.example.com\", \"*.cdn.example.com\"] }}\n\
             [settings.token]\ntype = \"string\"\noptional = true\nsecret = true\nrenamed_from = \"old_token\"\nhosts = [\"api.example.com\"]\n\
             [settings.cdn]\ntype = \"string\"\noptional = true\nsecret = true\nhosts = [\"*.cdn.example.com\"]\n\
             [settings.plain]\ntype = \"string\"\ndefault = \"x\"\n"
        ),
        "plugin.toml",
    )
    .unwrap()
}

fn secrets_file(text: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("secrets.toml");
    h7_store::atomic::write(&file, text.as_bytes()).unwrap();
    (dir, file)
}

#[test]
fn get_finds_only_its_own_set_secret_settings() {
    let (_dir, file) = secrets_file(
        "[plugins.weather]\ntoken = \"fake-w\"\n[plugins.other]\ncdn = \"fake-other\"\n",
    );
    let s = settings_for(&manifest("weather"), Some(file.clone()));
    assert_eq!((s.stored)("token").unwrap().as_deref(), Some("token"));
    // Set for another plugin only: unset here.
    assert_eq!((s.stored)("cdn").unwrap(), None);
    // Not a secret setting, or not a setting at all.
    assert!(
        (s.stored)("plain")
            .unwrap_err()
            .to_string()
            .contains("secret = true")
    );
    assert!((s.stored)("nope").is_err());
    // No file (a dev plugin, or no home): every secret is unset.
    let none = settings_for(&manifest("weather"), None);
    assert_eq!((none.stored)("token").unwrap(), None);
}

#[test]
fn a_renamed_key_is_still_found() {
    let (_dir, file) = secrets_file("[plugins.weather]\nold_token = \"fake-old\"\n");
    let s = settings_for(&manifest("weather"), Some(file));
    assert_eq!((s.stored)("token").unwrap().as_deref(), Some("old_token"));
}

#[test]
fn a_secret_goes_only_to_its_own_hosts() {
    let s = settings_for(&manifest("weather"), None);
    assert!((s.allows)("token", "https://api.example.com/v1?q=1"));
    assert!((s.allows)("token", "https://API.example.com:443/"));
    assert!(!(s.allows)("token", "http://api.example.com/"));
    assert!(!(s.allows)("token", "https://api.example.com:8443/"));
    assert!(!(s.allows)("token", "https://evil.example.com/"));
    assert!(!(s.allows)("token", "https://user@api.example.com/"));
    assert!((s.allows)("cdn", "https://a.cdn.example.com/x"));
    assert!(!(s.allows)("cdn", "https://cdn.example.com/x"));
    assert!(!(s.allows)("plain", "https://api.example.com/"));
    assert_eq!(origin_of("ftp://api.example.com/"), None);
    assert_eq!(origin_of("not a url"), None);
}
