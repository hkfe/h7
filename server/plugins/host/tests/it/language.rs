#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_errors::{Class, Fixer, Retry, Severity};
use h7_plugins_host::catalog::Uses;
use h7_plugins_host::codes;
use h7_plugins_host::language::{SelfInfo, language};
use h7_plugins_host::manifest::{parse, parse_dir};
use h7_plugins_runtime::rt::{Budgets, Entry, Vm, VmConfig};

#[test]
fn h7_self_array_and_error_are_filled() {
    let m = parse(
        "schema = 4\nname = \"p\"\nversion = \"1.2.0\"\ndescription = \"d\"\n\
         [errors.not_found]\ntitle = \"Not found\"\nmessage = \"no {what}\"\n\
         next = \"check the name\"\nclass = \"input\"\nseverity = \"warn\"\n\
         fixer = \"person\"\nfields = [\"what\"]\n\
         [errors.n]\ntitle = \"N\"\nmessage = \"n={n}\"\nfix = \"f\"\nclass = \"plugin\"\n\
         severity = \"error\"\nfields = [\"n\"]\n",
        "plugin.toml",
    )
    .unwrap();
    let me = SelfInfo::of(&m, true, &Uses::default());
    let config = VmConfig::new(Budgets::default()).with_language(language(me, m.errors.clone()));
    let mut vm = Vm::new("p", config).unwrap();
    let (name, tier, code, msg): (String, String, String, String) = vm
        .run(Entry::Event, |lua| {
            lua.load(
                "local e = h7:Error('not_found', { what = 'file' }) return h7.Self.Name, h7.Self.Tier, e.code, e.message",
            )
            .eval()
        })
        .unwrap();
    assert_eq!(
        (name.as_str(), tier.as_str(), code.as_str(), msg.as_str()),
        ("p", "unverified", "p/not_found", "no file")
    );
    let is_table: bool = vm
        .run(Entry::Event, |lua| {
            lua.load("return type(h7:Array({})) == 'table' and h7.null ~= nil")
                .eval()
        })
        .unwrap();
    assert!(is_table);
    // A whole number fills as 3, not 3.0.
    let n: String = vm
        .run(Entry::Event, |lua| {
            lua.load("return h7:Error('n', { n = 3 }).message").eval()
        })
        .unwrap();
    assert_eq!(n, "n=3");
}

fn coded() -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins/coded")
}

#[test]
fn a_plugin_api_3_manifest_declares_classified_codes() {
    let m = parse_dir(&coded()).unwrap();
    let doc = &m.errors["no_remote"];
    assert_eq!(doc.title, "The remote is missing");
    assert_eq!(
        (doc.class, doc.severity, doc.fixer),
        (Class::State, Severity::Warn, Fixer::Person)
    );
    assert_eq!(doc.fields, ["remote"]);
    assert_eq!(doc.once, ["remote"]);
    // Defaults: its author fixes it; a plugin's `auto` reads as `yes`.
    let doc = &m.errors["push_failed"];
    assert_eq!((doc.fixer, doc.retry), (Fixer::Author, Retry::Yes));
}

#[test]
fn h7_error_and_h7_is_use_the_manifest() {
    let m = parse_dir(&coded()).unwrap();
    let me = SelfInfo::of(&m, true, &Uses::default());
    let config = VmConfig::new(Budgets::default()).with_language(language(me, m.errors.clone()));
    let mut vm = Vm::new("coded", config).unwrap();
    let (code, message, class, same, old): (String, String, String, bool, bool) = vm
        .run(Entry::Event, |lua| {
            lua.load(
                "local e = h7:Error('no_remote', { remote = 'origin' }) \
                 return e.code, e.message, e.class, h7:Is(e, 'coded/no_remote'), \
                 h7:Is({ code = 'coded/remote_missing' }, 'no_remote')",
            )
            .eval()
        })
        .unwrap();
    assert_eq!(code, "coded/no_remote");
    assert_eq!(message, "No remote named origin");
    assert_eq!(class, "state");
    assert!(same && old);
}

#[test]
fn the_code_layer_answers_for_a_loaded_plugin() {
    let m = parse_dir(&coded()).unwrap();
    codes::fill("coded-layer", &m.errors);
    let spec = codes::get("coded-layer/no_remote").unwrap();
    assert_eq!(spec.class, Class::State);
    assert!(codes::get("h7/busy").is_none());
    assert!(
        codes::list()
            .iter()
            .any(|(c, _)| c == "coded-layer/push_failed")
    );
    // Its rename, as another plugin's h7:Is follows it.
    assert_eq!(
        codes::successor("coded-layer/remote_missing").as_deref(),
        Some("coded-layer/no_remote")
    );
    assert!(codes::successor("coded-layer/no_remote").is_none());
    assert!(codes::successor("h7/task_failed").is_none());
    codes::clear("coded-layer");
    assert!(codes::get("coded-layer/no_remote").is_none());
    assert!(codes::successor("coded-layer/remote_missing").is_none());
}
