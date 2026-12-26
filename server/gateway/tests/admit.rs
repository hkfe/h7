#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Client admission (Plan 8 Task 19, review C5): which keys may link,
//! under which address, and which browser origins may open the
//! WebSocket bridge. The per-client grant templates (`install_templates`)
//! land with Task 12's `ClientGrants`.

use std::path::{Path, PathBuf};

use h7_gateway::GatewayError;
use h7_gateway::admit::{ClientAdmission, Paired};
use h7_identity::{KeyKind, Keypair, Level, Tools};
use h7_kernel::Address;

const CLIENT: &str = "h7://you/laptop/client/tui-1";
const BAD_REQUEST: &str = "h7/gateway_bad_request";
const NOT_GRANTED: &str = "h7/gateway_not_granted";

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn key() -> Keypair {
    Keypair::generate(KeyKind::Client).unwrap()
}

fn paired(name: &str, k: &Keypair) -> Paired {
    Paired {
        name: name.into(),
        key: k.public(),
        tools: Tools::All,
        isolation: Level::I1,
    }
}

fn write(dir: &Path, text: &str) -> PathBuf {
    let path = dir.join("clients.toml");
    std::fs::write(&path, text).unwrap();
    path
}

fn load_err(dir: &Path, text: &str) -> GatewayError {
    match ClientAdmission::load(&write(dir, text)) {
        Ok(adm) => panic!("loaded {adm:?} from {text:?}"),
        Err(e) => e,
    }
}

fn row(name: &str, hex: &str, extra: &str) -> String {
    format!("[[client]]\nname = \"{name}\"\nkey = \"{hex}\"\n{extra}\n")
}

#[test]
fn only_a_paired_key_links_and_only_under_its_own_name() {
    let k = key();
    let adm = ClientAdmission::new(vec![paired("tui-1", &k)], vec![]);
    assert!(adm.admit(&a(CLIENT), &k.public()));
    assert!(
        !adm.admit(&a("h7://you/laptop/client/desk-1"), &k.public()),
        "another name"
    );
    assert!(!adm.admit(&a(CLIENT), &key().public()), "another key");
    assert!(
        !adm.admit(&a("h7://you/laptop/thread/1"), &k.public()),
        "not a client address"
    );
    assert!(
        !adm.admit(&a("h7://you/laptop"), &k.public()),
        "a node address"
    );
}

#[test]
fn admit_refuses_a_nested_client_address() {
    let k = key();
    let adm = ClientAdmission::new(vec![paired("tui-1", &k)], vec![]);
    assert!(!adm.admit(&a("h7://you/laptop/thread/1/client/tui-1"), &k.public()));
}

#[test]
fn clients_toml_loads_and_a_missing_file_pairs_nobody() {
    let dir = tempfile::tempdir().unwrap();
    let missing = ClientAdmission::load(&dir.path().join("clients.toml")).unwrap();
    assert!(!missing.admit(&a(CLIENT), &key().public()));
    assert!(missing.paired().is_empty());
    assert!(missing.check_origin(None).is_ok());
    assert_eq!(
        missing
            .check_origin(Some("https://app.example"))
            .unwrap_err()
            .code(),
        NOT_GRANTED,
        "no origin is listed by default"
    );

    let k = key();
    let hex = k.public().to_hex();
    let text = format!(
        "{}\n[websocket]\norigins = [\"https://app.example\"]\n",
        row(
            "tui-1",
            &hex,
            "tools = [\"gateway:attach\", \"prompt:answer\"]"
        )
    );
    let adm = ClientAdmission::load(&write(dir.path(), &text)).unwrap();
    assert!(adm.admit(&a(CLIENT), &k.public()));
    assert_eq!(
        adm.paired(),
        &[Paired {
            name: "tui-1".into(),
            key: k.public(),
            tools: Tools::only(["gateway:attach", "prompt:answer"]),
            isolation: Level::I1,
        }],
        "isolation defaults to I1"
    );
    assert!(
        adm.check_origin(None).is_ok(),
        "native clients send no Origin"
    );
    assert!(adm.check_origin(Some("https://app.example")).is_ok());
    assert_eq!(
        adm.check_origin(Some("https://evil.example"))
            .unwrap_err()
            .code(),
        NOT_GRANTED
    );

    let e = load_err(dir.path(), &row("x", "zz", ""));
    assert_eq!(e.code(), BAD_REQUEST, "{e}");
}

#[test]
fn tools_and_isolation_come_from_the_row() {
    let dir = tempfile::tempdir().unwrap();
    let (k1, k2, k3) = (key(), key(), key());
    let text = format!(
        "{}{}{}",
        row(
            "all",
            &k1.public().to_hex(),
            "tools = [\"gateway:read\", \"*\"]\nisolation = \"I0\""
        ),
        row(
            "upper",
            &k2.public().to_hex().to_ascii_uppercase(),
            "isolation = \"I2\""
        ),
        row("none", &k3.public().to_hex(), "tools = []"),
    );
    let adm = ClientAdmission::load(&write(dir.path(), &text)).unwrap();
    let got = adm.paired();
    assert_eq!(got.len(), 3);
    assert_eq!(
        (got[0].tools.clone(), got[0].isolation),
        (Tools::All, Level::I0)
    );
    assert_eq!(got[1].key, k2.public(), "upper-case hex is accepted");
    assert_eq!(
        (got[1].tools.clone(), got[1].isolation),
        (Tools::only(Vec::<String>::new()), Level::I2),
        "no tools listed means no tools"
    );
    assert_eq!(got[2].tools, Tools::only(Vec::<String>::new()));
    assert!(adm.admit(&a("h7://you/laptop/client/upper"), &k2.public()));
}

#[test]
fn load_refuses_bad_rows() {
    let dir = tempfile::tempdir().unwrap();
    let (k1, k2) = (key(), key());
    let (h1, h2) = (k1.public().to_hex(), k2.public().to_hex());
    let cases = [
        (
            "duplicate name",
            format!("{}{}", row("tui-1", &h1, ""), row("tui-1", &h2, "")),
        ),
        (
            "one key under two names",
            format!(
                "{}{}",
                row("tui-1", &h1, "tools = [\"gateway:read\"]"),
                row("admin", &h1, "tools = [\"*\"]")
            ),
        ),
        (
            "one key under two names, hex case differs",
            format!(
                "{}{}",
                row("tui-1", &h1, ""),
                row("admin", &h1.to_ascii_uppercase(), "")
            ),
        ),
        ("name with a slash", row("a/b", &h1, "")),
        ("empty name", row("", &h1, "")),
        ("I3 cannot be enforced", row("x", &h1, "isolation = \"I3\"")),
        ("I4 cannot be enforced", row("x", &h1, "isolation = \"I4\"")),
        ("unknown level", row("x", &h1, "isolation = \"i1\"")),
        ("typo in a field", row("x", &h1, "isolaton = \"I0\"")),
        ("padded tool name", row("x", &h1, "tools = [\" x\"]")),
        ("empty tool name", row("x", &h1, "tools = [\"\"]")),
        ("no key", "[[client]]\nname = \"x\"\n".to_string()),
        ("short key", row("x", &h1[..62], "")),
        ("unknown table", "[websockets]\norigins = []\n".to_string()),
        ("not toml", "[[client]\n".to_string()),
    ];
    for (why, text) in cases {
        let e = load_err(dir.path(), &text);
        assert_eq!(e.code(), BAD_REQUEST, "{why}: {e}");
    }
}

#[test]
fn origins_are_normalised_and_null_is_never_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let path = write(
        dir.path(),
        "[websocket]\norigins = [\"HTTPS://App.Example/\", \"http://localhost:5173\"]\n",
    );
    let adm = ClientAdmission::load(&path).unwrap();
    assert!(adm.check_origin(Some("https://app.example")).is_ok());
    assert!(adm.check_origin(Some("https://APP.example/")).is_ok());
    assert!(adm.check_origin(Some("http://localhost:5173")).is_ok());
    for refused in [
        "null",
        "",
        "https://app.example.evil",
        "http://app.example",
        "http://localhost:5174",
        "https://app.example:443",
        "https://app.example/path",
    ] {
        assert_eq!(
            adm.check_origin(Some(refused)).unwrap_err().code(),
            NOT_GRANTED,
            "{refused:?}"
        );
    }

    for listed in ["\"null\"", "\"*\"", "\"\"", "\"app.example\""] {
        let e = load_err(dir.path(), &format!("[websocket]\norigins = [{listed}]\n"));
        assert_eq!(e.code(), BAD_REQUEST, "{listed}: {e}");
    }

    let built = ClientAdmission::new(vec![], vec!["null".into(), "*".into()]);
    assert!(
        built.check_origin(Some("null")).is_err(),
        "null is never allowed, even when built by hand"
    );
    assert!(built.check_origin(Some("https://x.example")).is_err());
}

#[test]
fn a_file_with_only_websocket_loads() {
    let dir = tempfile::tempdir().unwrap();
    let adm = ClientAdmission::load(&write(
        dir.path(),
        "[websocket]\norigins = [\"https://app.example\"]\n",
    ))
    .unwrap();
    assert!(adm.paired().is_empty());
    assert!(adm.check_origin(Some("https://app.example")).is_ok());

    let empty = ClientAdmission::load(&write(dir.path(), "")).unwrap();
    assert!(empty.paired().is_empty());
}

#[test]
fn origins_are_compared_exactly_not_by_default_port_or_path() {
    let dir = tempfile::tempdir().unwrap();
    // A listed origin with a path can never match a real Origin header
    // (browsers send scheme://host[:port] only): it fails closed.
    let adm = ClientAdmission::load(&write(
        dir.path(),
        "[websocket]\norigins = [\"https://app.example\", \"https://other.example/app\"]\n",
    ))
    .unwrap();
    for refused in [
        "https://app.example:443",
        "https://other.example",
        "https://other.example:443",
    ] {
        assert_eq!(
            adm.check_origin(Some(refused)).unwrap_err().code(),
            NOT_GRANTED,
            "{refused:?}"
        );
    }
    assert!(adm.check_origin(Some("https://app.example")).is_ok());
}

#[test]
fn the_same_key_paired_once_links_only_under_that_name() {
    let dir = tempfile::tempdir().unwrap();
    let k = key();
    let text = format!(
        "{}{}",
        row("tui-1", &k.public().to_hex(), "tools = [\"gateway:read\"]"),
        row("desk-1", &key().public().to_hex(), "tools = [\"*\"]"),
    );
    let adm = ClientAdmission::load(&write(dir.path(), &text)).unwrap();
    assert!(adm.admit(&a(CLIENT), &k.public()));
    assert!(
        !adm.admit(&a("h7://you/laptop/client/desk-1"), &k.public()),
        "a key cannot borrow another row's name and template"
    );
}
