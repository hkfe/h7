//! The `[accounts]` table and the environment of an account's process.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use h7_backend_contract::*;
use h7_test_support::cases;
use proptest::prelude::*;

const FULL: &str = include_str!("../fixtures/manifest/full.toml");

const ACCOUNTS: &str = r#"
[accounts]
folder_env = "AGENT_HOME"
login = ["auth", "login"]
logout = ["auth", "logout"]
status = ["auth", "status"]
login_files = ["login.json"]
default_folder = ".agent"
refused_login = ["--shared"]
notes = { file = "NOTES.md", include = "@" }
clear_env = ["VENDOR_*", "AGENT_USE_*", "AGENT_SKIP_*_AUTH", "AGENT_DIALOG"]
keep_env = ["AGENT_USE_SHELL"]

[accounts.set_env]
VENDOR_DIR = "<folder>/profiles/own"

[accounts.model_env]
AGENT_ONLY_MODEL = "1"

[accounts.settings]
project = [".agent/settings.json"]
folder = ["config.toml"]
keys = ["key_helper"]
env = "env"
harmless_env = ["VENDOR_MODEL*"]
"#;

/// The full manifest, with two nested variables and the table above.
fn text() -> String {
    let nested = "[install]\nnested_env = [\"AGENTCODE\", \"AGENT_SESSION\"]\n";
    FULL.replace("[install]\n", nested) + ACCOUNTS
}

fn manifest() -> BackendManifest {
    BackendManifest::parse(&text()).unwrap()
}

/// An absolute folder on this system, with a space and a letter outside
/// ASCII; nothing reads it.
fn folder() -> PathBuf {
    Path::new(if cfg!(windows) { "C:\\" } else { "/" }).join("h7 möve")
}

fn text_of(path: PathBuf) -> Option<String> {
    Some(path.to_str().unwrap().to_owned())
}

fn changes(pairs: &[(&str, Option<&str>)]) -> EnvChanges {
    pairs
        .iter()
        .map(|(name, value)| ((*name).to_owned(), value.map(str::to_owned)))
        .collect()
}

#[test]
fn the_accounts_table_loads_and_is_optional() {
    let accounts = manifest().accounts.unwrap();
    assert_eq!(accounts.folder_env, "AGENT_HOME");
    assert_eq!(accounts.status, ["auth", "status"]);
    assert_eq!(accounts.login_files, ["login.json"]);
    assert_eq!(accounts.keep_env, ["AGENT_USE_SHELL"]);
    assert_eq!(BackendManifest::parse(FULL).unwrap().accounts, None);
}

#[test]
fn a_bad_accounts_table_is_refused_with_a_reason() {
    for (from, to, why) in [
        (
            "folder_env = \"AGENT_HOME\"",
            "folder_env = \"\"",
            "variable name",
        ),
        (
            "folder_env = \"AGENT_HOME\"",
            "folder_env = \"A=B\"",
            "variable name",
        ),
        (
            "folder_env = \"AGENT_HOME\"",
            "folder_env = \"VENDOR_DIR\"",
            "folder_env already",
        ),
        ("login = [\"auth\", \"login\"]", "login = []", "login must"),
        ("[\"auth\", \"logout\"]", "[\"auth\", \" \"]", "logout must"),
        (
            "status = [\"auth\", \"status\"]",
            "status = []",
            "status must",
        ),
        ("[\"login.json\"]", "[]", "login_files"),
        ("\"login.json\"", "\"../login.json\"", "plain file name"),
        ("\"login.json\"", "\"/etc/login.json\"", "plain file name"),
        ("\"login.json\"", "\"a\\\\b.json\"", "plain file name"),
        ("\"login.json\"", "\"..\"", "plain file name"),
        ("\".agent\"", "\"x/.agent\"", "default_folder"),
        ("\"NOTES.md\"", "\"../NOTES.md\"", "plain file name"),
        ("\"<folder>/profiles/own\"", "\"/shared\"", "below it"),
        (
            "\"<folder>/profiles/own\"",
            "\"<folder>/../shared\"",
            "below it",
        ),
        ("\"<folder>/profiles/own\"", "\"<folder>x\"", "below it"),
        ("\"<folder>/profiles/own\"", "\"<folder>/\"", "below it"),
        ("\"VENDOR_MODEL*\"", "\"*\"", "harmless_env"),
        ("AGENT_ONLY_MODEL", "\"A B\"", "variable name"),
        ("\".agent/settings.json\"", "\"../s.json\"", ".json or"),
        ("\".agent/settings.json\"", "\"/s.json\"", ".json or"),
        ("\"config.toml\"", "\"config.yaml\"", ".json or"),
        ("\"VENDOR_*\"", "\"*\"", "clear_env"),
        ("\"VENDOR_*\"", "\"*_KEY\"", "clear_env"),
        ("\"VENDOR_*\"", "\"VENDOR_*_*\"", "clear_env"),
        ("\"VENDOR_*\"", "\"vendor_*\"", "clear_env"),
        ("[\"AGENT_USE_SHELL\"]", "[\"AGENT_USES\"]", "not cleared"),
        ("[\"AGENT_USE_SHELL\"]", "[\"VENDOR_DIR\"]", "is set"),
        (
            "[\"AGENT_USE_SHELL\"]",
            "[\"AGENT_USE_*\"]",
            "variable name",
        ),
    ] {
        let bad = text().replace(from, to);
        assert_ne!(bad, text(), "{from} is not in the table");
        match BackendManifest::parse(&bad) {
            Err(ManifestError::BadAccounts { why: said }) => {
                assert!(said.contains(why), "{to}: {said}");
            }
            other => panic!("{to}: {other:?}"),
        }
    }
    let unknown = text().replace("folder_env", "colour = 1\nfolder_env");
    assert!(matches!(
        BackendManifest::parse(&unknown),
        Err(ManifestError::Toml(_))
    ));
    let nested = text().replace("\"AGENTCODE\"", "\"AGENT CODE\"");
    assert!(matches!(
        BackendManifest::parse(&nested),
        Err(ManifestError::BadInstall { .. })
    ));
}

#[test]
fn a_login_argument_the_backend_refuses_is_named_in_every_spelling() {
    let accounts = manifest().accounts.unwrap();
    let refused = |args: &[&str]| {
        let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
        accounts.refused(&args).map(str::to_owned)
    };
    assert_eq!(refused(&["--sso", "--shared"]).as_deref(), Some("--shared"));
    assert_eq!(refused(&["--shared=yes"]).as_deref(), Some("--shared"));
    assert_eq!(refused(&["--sso", "--sharedness"]), None);
    assert_eq!(refused(&[]), None);
}

#[test]
fn a_settings_file_diverts_with_what_an_account_does_not_get() {
    let accounts = manifest().accounts.unwrap();
    for (name, diverts) in [
        ("VENDOR_KEY", true),
        ("vendor_key", true),
        ("AGENT_USE_CLOUD", true),
        // The program would go to another login folder.
        ("AGENT_HOME", true),
        ("VENDOR_MODEL", false),
        ("VENDOR_MODEL_SMALL", false),
        ("AGENT_USE_SHELL", false),
        ("PATH", false),
    ] {
        assert_eq!(accounts.diverts(name), diverts, "{name}");
    }
}

#[test]
fn only_a_cli_with_a_program_has_accounts() {
    let api = include_str!("../fixtures/manifest/api.toml").to_owned() + ACCOUNTS;
    let (before, rest) = FULL.split_once("[install]").unwrap();
    let (_, after) = rest.split_once("[settings.effort]").unwrap();
    let no_install = format!("{before}[settings.effort]{after}{ACCOUNTS}");
    for text in [api, no_install] {
        assert!(matches!(
            BackendManifest::parse(&text),
            Err(ManifestError::BadAccounts { why }) if why.contains("[install]")
        ));
    }
}

#[test]
fn an_account_gets_its_folder_and_none_of_the_cleared_variables() {
    let inherited = [
        "PATH",
        "VENDOR_API_KEY",
        "VENDOR_NEW_THING",
        "vendor_token",
        "VENDOR_DIR",
        "AGENT_HOME",
        "AGENT_USE_CLOUD",
        "AGENT_USE_SHELL",
        "AGENT_SKIP_CLOUD_AUTH",
        "AGENT_SKIP_HISTORY",
        "AGENT_DIALOG",
        "AGENT_DIALOGS",
        "AGENT_SESSION",
        "MY_VENDOR_KEY",
    ];
    let own = changes(&[
        ("PATH", Some("/bin")),
        ("LANG", None),
        ("VENDOR_MODEL", Some("m")),
        ("AGENT_HOME", Some("/elsewhere")),
        ("AGENTCODE", Some("1")),
    ]);
    let made = manifest().account_env(&folder(), inherited, &own).unwrap();
    let mut want = changes(&[
        ("PATH", Some("/bin")),
        ("LANG", None),
        ("AGENTCODE", None),
        ("AGENT_SESSION", None),
        ("VENDOR_API_KEY", None),
        ("VENDOR_NEW_THING", None),
        ("vendor_token", None),
        ("AGENT_USE_CLOUD", None),
        ("AGENT_SKIP_CLOUD_AUTH", None),
        ("AGENT_DIALOG", None),
    ]);
    want.insert("AGENT_HOME".into(), text_of(folder()));
    let profiles = folder().join("profiles").join("own");
    want.insert("VENDOR_DIR".into(), text_of(profiles));
    assert_eq!(made.env, want);
    // What H7 tells the person: the account's own variables and what a
    // nested session left behind are not among it.
    assert_eq!(
        made.left_out,
        [
            "AGENT_DIALOG",
            "AGENT_SKIP_CLOUD_AUTH",
            "AGENT_USE_CLOUD",
            "VENDOR_API_KEY",
            "VENDOR_MODEL",
            "VENDOR_NEW_THING",
            "vendor_token",
        ]
    );
}

// Windows names ignore case: a removal of `Agent_Home` applied after the
// folder was set would send the process to the main login.
#[test]
fn another_spelling_of_the_folder_variable_never_removes_it() {
    let own = changes(&[("Agent_Home", Some("/elsewhere")), ("vendor_dir", None)]);
    let made = manifest()
        .account_env(&folder(), ["agent_home", "Vendor_Dir"], &own)
        .unwrap();
    let names: Vec<&str> = made.env.keys().map(String::as_str).collect();
    assert_eq!(
        names,
        ["AGENTCODE", "AGENT_HOME", "AGENT_SESSION", "VENDOR_DIR"]
    );
    assert!(made.left_out.is_empty());
}

#[test]
fn the_main_login_only_loses_what_a_nested_session_left_behind() {
    let own = changes(&[
        ("VENDOR_API_KEY", Some("k")),
        ("AGENT_HOME", Some("/mine")),
        ("LANG", None),
        ("AgentCode", Some("1")),
    ]);
    let want = changes(&[
        ("VENDOR_API_KEY", Some("k")),
        ("AGENT_HOME", Some("/mine")),
        ("LANG", None),
        ("AGENTCODE", None),
        ("AGENT_SESSION", None),
    ]);
    assert_eq!(manifest().without_nested(&own), want);
    // A backend that names none changes nothing.
    let plain = BackendManifest::parse(FULL).unwrap();
    assert_eq!(plain.without_nested(&own), own);
}

#[test]
fn an_account_is_never_started_without_a_usable_folder() {
    let none: [&str; 0] = [];
    let own = EnvChanges::new();
    for bad in ["", "relative", "./here", "~/work"] {
        assert_eq!(
            manifest().account_env(Path::new(bad), none, &own),
            Err(AccountEnvError::NotAbsolute),
            "{bad:?}"
        );
    }
    let plain = BackendManifest::parse(FULL).unwrap();
    assert_eq!(
        plain.account_env(&folder(), none, &own),
        Err(AccountEnvError::NoAccounts("Claude Code".into()))
    );
}

#[cfg(unix)]
#[test]
fn a_folder_or_a_name_that_is_not_text_is_never_changed_silently() {
    use std::ffi::OsStr;
    use std::os::unix::ffi::OsStrExt;
    let odd = OsStr::from_bytes(b"/h7/\xff");
    let own = EnvChanges::new();
    let err = manifest().account_env(Path::new(odd), ["PATH"], &own);
    assert_eq!(err, Err(AccountEnvError::NotText));
    let name = OsStr::from_bytes(b"VENDOR_\xff");
    let made = manifest().account_env(&folder(), [name], &own).unwrap();
    assert!(made.left_out.is_empty());
}

/// What a process sees: `inherited` with `env` applied, as Windows does it
/// (names ignore case), in the map's order.
fn applied(inherited: &BTreeMap<String, String>, env: &EnvChanges) -> BTreeMap<String, String> {
    let upper = |name: &String| name.to_ascii_uppercase();
    let mut seen: BTreeMap<String, String> = inherited
        .iter()
        .map(|(name, value)| (upper(name), value.clone()))
        .collect();
    for (name, value) in env {
        match value {
            Some(value) => seen.insert(upper(name), value.clone()),
            None => seen.remove(&upper(name)),
        };
    }
    seen
}

fn any_name() -> impl Strategy<Value = String> {
    let name = "(AGENT_HOME|VENDOR_DIR|VENDOR_[A-Z]{0,3}|AGENT_USE_(SHELL|X)|AGENT_SKIP_X_AUTH|AGENTCODE|LANG)";
    (name, any::<bool>()).prop_map(|(name, lower)| match lower {
        true => name.to_ascii_lowercase(),
        false => name,
    })
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases(64)))]

    /// Whatever the server and the start bring along, in any spelling: the
    /// process sees the account's folder and no variable the table clears.
    #[test]
    fn nothing_brought_along_reaches_an_account(
        inherited in proptest::collection::btree_map(any_name(), "[a-z]", 0..8),
        own in proptest::collection::btree_map(any_name(), proptest::option::of("[a-z]"), 0..8),
    ) {
        let made = manifest().account_env(&folder(), inherited.keys(), &own).unwrap();
        let seen = applied(&inherited, &made.env);
        prop_assert_eq!(seen.get("AGENT_HOME").cloned(), text_of(folder()));
        prop_assert_eq!(
            seen.get("VENDOR_DIR").cloned(),
            text_of(folder().join("profiles").join("own"))
        );
        for name in seen.keys() {
            prop_assert!(
                ["AGENT_HOME", "VENDOR_DIR", "AGENT_USE_SHELL", "LANG"].contains(&name.as_str()),
                "{} reached the account", name
            );
        }
    }
}
