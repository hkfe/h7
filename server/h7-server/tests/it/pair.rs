#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_gateway::admit::ClientAdmission;
use h7_identity::{KeyKind, Keypair};
use h7_server::args::{Command, parse};
use h7_server::pair::{FILE, Pairing, pair, unpair};

fn key_hex(seed: u8) -> String {
    Keypair::from_seed(KeyKind::Client, &[seed; 32])
        .public()
        .to_hex()
}

#[test]
fn a_pairing_loads_in_the_gateway() {
    let home = tempfile::tempdir().unwrap();
    let p = Pairing::new("tui-1", &key_hex(1), None, None).unwrap();
    assert_eq!(p.tools, ["*"]);
    assert_eq!(p.isolation, "I1");
    assert!(!pair(home.path(), &p).unwrap());
    let adm = ClientAdmission::load(&home.path().join(FILE)).unwrap();
    let me: h7_kernel::Address = "h7://o/n/client/tui-1".parse().unwrap();
    let key = Keypair::from_seed(KeyKind::Client, &[1; 32]).public();
    assert!(adm.admit(&me, &key));
    let other = Keypair::from_seed(KeyKind::Client, &[2; 32]).public();
    assert!(!adm.admit(&me, &other));
}

#[test]
fn re_pairing_replaces_and_keeps_the_rest() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(FILE);
    std::fs::write(
        &path,
        "[websocket]\norigins = [\"http://localhost:5173\"]\n",
    )
    .unwrap();
    pair(
        home.path(),
        &Pairing::new("a", &key_hex(1), None, None).unwrap(),
    )
    .unwrap();
    pair(
        home.path(),
        &Pairing::new(
            "b",
            &key_hex(2),
            Some("gateway:attach,gateway:read"),
            Some("I0"),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(
        pair(
            home.path(),
            &Pairing::new("a", &key_hex(3), None, None).unwrap()
        )
        .unwrap()
    );
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.contains("http://localhost:5173"), "{text}");
    assert!(
        text.contains(&key_hex(3)) && !text.contains(&key_hex(1)),
        "{text}"
    );
    assert!(text.contains("\"I0\""), "{text}");
    let adm = ClientAdmission::load(&path).unwrap();
    assert_eq!(adm.paired().len(), 2);
    adm.check_origin(Some("http://localhost:5173")).unwrap();
    assert!(unpair(home.path(), "a").unwrap());
    assert!(!unpair(home.path(), "a").unwrap());
    assert!(
        !std::fs::read_to_string(&path)
            .unwrap()
            .contains(&key_hex(3))
    );
    assert_eq!(ClientAdmission::load(&path).unwrap().paired().len(), 1);
}

#[test]
fn an_upper_case_key_and_a_star_list_are_normalised() {
    let home = tempfile::tempdir().unwrap();
    let p = Pairing::new(
        "web",
        &key_hex(4).to_ascii_uppercase(),
        Some("gateway:read, *"),
        Some("i2"),
    )
    .unwrap();
    assert_eq!(p.key, key_hex(4));
    assert_eq!(p.tools, ["*"]);
    assert_eq!(p.isolation, "I2");
    pair(home.path(), &p).unwrap();
    let adm = ClientAdmission::load(&home.path().join(FILE)).unwrap();
    let me: h7_kernel::Address = "h7://o/n/client/web".parse().unwrap();
    assert!(adm.admit(&me, &Keypair::from_seed(KeyKind::Client, &[4; 32]).public()));
}

/// `*` leaves out the named-only tools: a default pairing (a paired
/// device) cannot read server.log or stop the server, and
/// `*,logs:read,server:stop` (the local owner's window) can.
#[test]
fn named_only_tools_need_naming_beside_the_star() {
    let home = tempfile::tempdir().unwrap();
    let device = Pairing::new("phone", &key_hex(5), None, None).unwrap();
    let owner = Pairing::new(
        "tui-1",
        &key_hex(6),
        Some("*,logs:read,gateway:read,server:stop"),
        None,
    )
    .unwrap();
    assert_eq!(owner.tools, ["*", "logs:read", "server:stop"]);
    pair(home.path(), &device).unwrap();
    pair(home.path(), &owner).unwrap();
    let adm = ClientAdmission::load(&home.path().join(FILE)).unwrap();
    let tools = |name: &str| {
        adm.paired()
            .iter()
            .find(|p| p.name == name)
            .unwrap()
            .tools
            .clone()
    };
    // Choosing accounts is named the same way.
    let trusted = Pairing::new("tablet", &key_hex(7), Some("*,accounts:use"), None).unwrap();
    assert_eq!(trusted.tools, ["*", "accounts:use"]);
    pair(home.path(), &trusted).unwrap();
    let again = ClientAdmission::load(&home.path().join(FILE)).unwrap();
    let tablet = again.paired().iter().find(|p| p.name == "tablet").unwrap();
    assert!(tablet.tools.allows("accounts:use") && tablet.tools.allows("accounts:read"));
    assert!(!tablet.tools.allows("logs:read"));
    for name in ["phone", "tui-1"] {
        assert!(!tools(name).allows("accounts:use") && tools(name).allows("accounts:read"));
    }
    assert!(!tools("phone").allows("logs:read"));
    assert!(!tools("phone").allows("server:stop"));
    assert!(tools("phone").allows("commands:run"));
    assert!(tools("tui-1").allows("logs:read"));
    assert!(tools("tui-1").allows("server:stop"));
    assert!(tools("tui-1").allows("commands:run"));
}

#[test]
fn bad_pairings_are_coded() {
    for (name, key, tools, iso) in [
        ("tui 1", key_hex(1), None, None),
        ("tui-1", "abc".to_string(), None, None),
        ("tui-1", key_hex(1), Some(""), None),
        ("tui-1", key_hex(1), Some(" , "), None),
        ("tui-1", key_hex(1), None, Some("I9")),
        // 0.6.0 cannot enforce I3 or I4 (decision 18).
        ("tui-1", key_hex(1), None, Some("I3")),
        ("tui-1", key_hex(1), None, Some("I4")),
    ] {
        let err = Pairing::new(name, &key, tools, iso).unwrap_err();
        assert_eq!(
            h7_errors::Coded::code(&err),
            "h7/pair_invalid",
            "{name} {key} {tools:?} {iso:?}"
        );
    }
}

#[test]
fn a_broken_clients_file_is_refused_and_kept() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join(FILE);
    std::fs::write(&path, "client = 3\n").unwrap();
    let p = Pairing::new("a", &key_hex(1), None, None).unwrap();
    let err = pair(home.path(), &p).unwrap_err();
    assert_eq!(h7_errors::Coded::code(&err), "h7/pair_invalid");
    std::fs::write(&path, "not toml [").unwrap();
    assert!(unpair(home.path(), "a").is_err());
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "not toml [");
}

#[test]
fn unpair_without_a_file_writes_nothing() {
    let home = tempfile::tempdir().unwrap();
    assert!(!unpair(home.path(), "a").unwrap());
    assert!(!home.path().join(FILE).exists());
}

#[test]
fn the_command_line_parses() {
    let p = |v: &[&str]| parse(v.iter().map(|s| s.to_string()));
    let key = key_hex(1);
    let Command::Pair { home, pairing } =
        p(&["pair", "tui-1", &key, "--tools", "*", "--home", "/h"]).unwrap()
    else {
        panic!("not pair")
    };
    assert_eq!(home, Some("/h".into()));
    assert_eq!(pairing.name, "tui-1");
    assert_eq!(
        p(&["unpair", "tui-1"]).unwrap(),
        Command::Unpair {
            home: None,
            name: "tui-1".into()
        }
    );
    assert!(p(&["pair", "tui-1"]).is_err());
    assert!(p(&["pair", "tui-1", &key, "--tools"]).is_err());
    assert!(p(&["pair", "tui-1", &key, "--colour", "red"]).is_err());
    assert!(p(&["unpair"]).is_err());
    assert!(p(&["unpair", "tui-1", "extra"]).is_err());
}

#[test]
fn pairings_made_at_once_are_all_kept() {
    let home = tempfile::tempdir().unwrap();
    let names: Vec<String> = (0..8).map(|n| format!("client-{n}")).collect();
    std::thread::scope(|scope| {
        for (n, name) in names.iter().enumerate() {
            let home = home.path();
            scope.spawn(move || {
                let seed = u8::try_from(n + 1).unwrap();
                let p = Pairing::new(name, &key_hex(seed), None, None).unwrap();
                pair(home, &p).unwrap();
            });
        }
    });
    let text = std::fs::read_to_string(home.path().join(FILE)).unwrap();
    let table: toml::Table = text.parse().unwrap();
    let listed: Vec<&str> = table["client"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    for name in &names {
        assert!(
            listed.contains(&name.as_str()),
            "{name} was lost: {listed:?}"
        );
    }
}
