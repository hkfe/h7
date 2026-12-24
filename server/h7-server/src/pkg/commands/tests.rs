#![allow(clippy::unwrap_used)]

use std::fs;

use super::*;

fn words(text: &str) -> Vec<String> {
    text.split_whitespace().map(String::from).collect()
}

fn fixture() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../qa/fixtures/signed-index")
}

/// The test keys that signed qa/fixtures/signed-index.
fn test_keys() -> Keys {
    Keys::parse(&fs::read_to_string(fixture().join("keys.toml")).unwrap()).unwrap()
}

/// A copy of the fixture's published index, to change.
fn published() -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let from = fixture().join("published");
    fs::create_dir(dir.path().join("builds")).unwrap();
    for rel in ["index.json", "index.json.sig"] {
        fs::copy(from.join(rel), dir.path().join(rel)).unwrap();
    }
    for entry in fs::read_dir(from.join("builds")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(
            entry.path(),
            dir.path().join("builds").join(entry.file_name()),
        )
        .unwrap();
    }
    dir
}

const HELLO_BUILD: &str =
    "builds/18192fff46c03cd3168910236c9e27a9e80cf7c8146bf972f4f3a6f5fdabd01b.tar.gz";

fn request(text: &str) -> Request {
    parse(&words(text)).unwrap().unwrap()
}

fn install(home: &Path, index: &Path, keys: Keys, text: &str, answer: Answer) -> (Output, usize) {
    let engine = Engine::new(home, Box::new(Folder(index.to_path_buf())), keys);
    let mut asked = 0;
    let out = run(&engine, &request(text), &mut |_| {
        asked += 1;
        answer
    });
    (out, asked)
}

fn installed(home: &Path, name: &str) -> bool {
    seed::plugins_dir(home)
        .join(name)
        .join("plugin.toml")
        .is_file()
}

#[test]
fn an_official_build_signed_with_the_trusted_keys_installs_after_a_yes() {
    let home = tempfile::tempdir().unwrap();
    let (out, asked) = install(
        home.path(),
        &fixture().join("published"),
        test_keys(),
        "install hello",
        Answer::Yes,
    );
    assert!(!out.failed, "{:?}", out.lines);
    assert_eq!(asked, 1);
    assert!(
        out.lines.contains(&"installed hello 1.0.0".to_string()),
        "{:?}",
        out.lines
    );
    let lock = seed::read_lock(home.path()).unwrap();
    let entry = &lock.plugins["hello"];
    assert_eq!(entry.source, engine::FROM_REGISTRY);
    assert_eq!(entry.other["tier"], "official");
    // Again: nothing to do, nothing asked.
    let (out, asked) = install(
        home.path(),
        &fixture().join("published"),
        test_keys(),
        "install hello",
        Answer::Yes,
    );
    assert!(!out.failed, "{:?}", out.lines);
    assert_eq!(asked, 0);
    assert_eq!(out.lines, ["hello is already installed"]);
}

#[test]
fn yes_allows_without_asking_and_no_or_no_one_to_ask_installs_nothing() {
    let home = tempfile::tempdir().unwrap();
    let index = fixture().join("published");
    let (out, asked) = install(
        home.path(),
        &index,
        test_keys(),
        "install hello",
        Answer::No,
    );
    assert!(out.failed);
    assert_eq!(asked, 1);
    assert_eq!(
        out.lines,
        ["error: nothing was installed: you did not allow it"]
    );
    assert!(!installed(home.path(), "hello"));

    let (out, _) = install(
        home.path(),
        &index,
        test_keys(),
        "install hello",
        Answer::CannotAsk,
    );
    assert!(out.failed);
    assert!(
        out.lines[0].contains("h7 plugin install hello` in a terminal"),
        "{:?}",
        out.lines
    );
    assert!(!installed(home.path(), "hello"));

    let (out, asked) = install(
        home.path(),
        &index,
        test_keys(),
        "install --yes hello",
        Answer::No,
    );
    assert!(!out.failed, "{:?}", out.lines);
    assert_eq!(asked, 0);
    assert!(installed(home.path(), "hello"));
}

#[test]
fn a_changed_build_is_refused_and_nothing_is_installed() {
    let home = tempfile::tempdir().unwrap();
    let index = published();
    let build = index.path().join(HELLO_BUILD);
    let mut bytes = fs::read(&build).unwrap();
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    fs::write(&build, bytes).unwrap();
    let (out, _) = install(
        home.path(),
        index.path(),
        test_keys(),
        "install hello",
        Answer::Yes,
    );
    assert!(out.failed);
    assert!(
        out.lines[0].starts_with(
            "error: h7/signature: hello 1.0.0 is refused: the download does not match its hash"
        ),
        "{:?}",
        out.lines
    );
    assert!(!installed(home.path(), "hello"));
}

#[test]
fn a_build_signed_by_a_key_h7_does_not_trust_is_refused() {
    // The shipped keys, not the test keys that signed the fixture: the
    // index's own signature is the first to fail.
    let home = tempfile::tempdir().unwrap();
    let embedded = Keys::embedded().unwrap();
    let (out, asked) = install(
        home.path(),
        &fixture().join("published"),
        embedded,
        "install hello",
        Answer::Yes,
    );
    assert!(out.failed);
    assert_eq!(asked, 0);
    assert!(
        out.lines[0].starts_with(
            "error: h7/signature: the plugin index is refused: key ci-test is not trusted"
        ),
        "{:?}",
        out.lines
    );
    assert!(!installed(home.path(), "hello"));

    // A trusted index whose Official build is signed by a key H7 does
    // not trust (here: the release key is left out).
    let mut keys = test_keys();
    keys.keys.retain(|k| k.id != "release-test");
    let (out, _) = install(
        home.path(),
        &fixture().join("published"),
        keys,
        "install hello",
        Answer::Yes,
    );
    assert!(out.failed);
    assert!(
        out.lines[0].starts_with(
            "error: h7/signature: hello 1.0.0 is refused: key release-test is not trusted"
        ),
        "{:?}",
        out.lines
    );
    assert!(!installed(home.path(), "hello"));
}

#[test]
fn a_tampered_unsigned_or_missing_index_installs_nothing() {
    let home = tempfile::tempdir().unwrap();

    let tampered = published();
    let path = tampered.path().join("index.json");
    let text = fs::read_to_string(&path)
        .unwrap()
        .replace("The hello plugin", "The hellO plugin");
    fs::write(&path, text).unwrap();
    let (out, _) = install(
        home.path(),
        tampered.path(),
        test_keys(),
        "install hello",
        Answer::Yes,
    );
    assert!(out.failed);
    assert!(
        out.lines[0].starts_with(
            "error: h7/signature: the plugin index is refused: the signature does not match"
        ),
        "{:?}",
        out.lines
    );

    let unsigned = published();
    fs::remove_file(unsigned.path().join("index.json.sig")).unwrap();
    let (out, _) = install(
        home.path(),
        unsigned.path(),
        test_keys(),
        "install hello",
        Answer::Yes,
    );
    assert!(out.failed);
    assert!(
        out.lines[0].starts_with("error: the signed plugin index is not available (cannot read "),
        "{:?}",
        out.lines
    );
    assert!(
        out.lines[0].ends_with("so nothing was changed; try again later"),
        "{:?}",
        out.lines
    );

    // Not published yet: no index at all.
    let empty = tempfile::tempdir().unwrap();
    let (out, _) = install(
        home.path(),
        empty.path(),
        test_keys(),
        "update",
        Answer::Yes,
    );
    assert!(out.failed);
    assert!(
        out.lines[0].starts_with("error: the signed plugin index is not available"),
        "{:?}",
        out.lines
    );
    assert!(!installed(home.path(), "hello"));
}

#[test]
fn a_plugin_the_index_does_not_have_is_refused() {
    let home = tempfile::tempdir().unwrap();
    let (out, _) = install(
        home.path(),
        &fixture().join("published"),
        test_keys(),
        "install later",
        Answer::Yes,
    );
    assert!(out.failed);
    assert_eq!(
        out.lines,
        ["error: later is not in the plugin index; nothing was installed"]
    );
}

#[test]
fn update_says_when_all_is_up_to_date() {
    let home = tempfile::tempdir().unwrap();
    let index = fixture().join("published");
    let (out, _) = install(
        home.path(),
        &index,
        test_keys(),
        "install --yes hello",
        Answer::No,
    );
    assert!(!out.failed, "{:?}", out.lines);
    let (out, _) = install(home.path(), &index, test_keys(), "update", Answer::No);
    assert!(!out.failed, "{:?}", out.lines);
    assert_eq!(out.lines, ["every plugin from the registry is up to date"]);
    let (out, _) = install(home.path(), &index, test_keys(), "update hello", Answer::No);
    assert!(!out.failed, "{:?}", out.lines);
    assert_eq!(out.lines, ["hello is up to date"]);
    let (out, _) = install(home.path(), &index, test_keys(), "update notes", Answer::No);
    assert!(out.failed);
    assert!(
        out.lines[0].contains("notes is not installed"),
        "{:?}",
        out.lines
    );
}

#[test]
fn a_removed_default_comes_back_from_the_binary_without_an_index() {
    let Some(default) = seed::DEFAULTS.first() else {
        return;
    };
    let home = tempfile::tempdir().unwrap();
    seed::seed(home.path()).unwrap();
    fs::remove_dir_all(seed::plugins_dir(home.path()).join(default.name)).unwrap();
    let empty = tempfile::tempdir().unwrap();
    let text = format!("install {}", default.name);
    let (out, asked) = install(home.path(), empty.path(), test_keys(), &text, Answer::No);
    assert!(!out.failed, "{:?}", out.lines);
    assert_eq!(asked, 0);
    assert!(installed(home.path(), default.name));
}

#[test]
fn command_lines_are_read() {
    assert_eq!(
        request("install a b --yes --registry ./mirror"),
        Request {
            verb: Verb::Install,
            names: vec!["a".into(), "b".into()],
            yes: true,
            registry: Some("./mirror".into()),
        }
    );
    assert_eq!(
        request("-y update --registry=https://example.com/plugins"),
        Request {
            verb: Verb::Update,
            names: vec![],
            yes: true,
            registry: Some("https://example.com/plugins".into()),
        }
    );
    assert!(parse(&words("remove a")).is_none());
    assert!(parse(&words("--yes")).is_none());
    let err = |text: &str| parse(&words(text)).unwrap().unwrap_err();
    assert_eq!(err("install"), USAGE);
    assert_eq!(err("install a --registry"), USAGE);
    assert_eq!(err("install a --what"), USAGE);
    assert!(err("install a --force").starts_with("--force is not for install or update"));
    assert!(err("update --ref main").starts_with("--ref is not for install or update"));
    assert_eq!(err("install ../x"), "../x is not a plugin name");
}

#[test]
fn the_registry_option_picks_a_folder_or_a_url() {
    assert_eq!(source(None).describe(), engine::INDEX_URL);
    assert_eq!(
        source(Some("https://example.com/p")).describe(),
        "https://example.com/p/"
    );
    assert_eq!(
        source(Some("https://example.com/p/")).describe(),
        "https://example.com/p/"
    );
    assert_eq!(source(Some("mirror")).describe(), "mirror");
}
