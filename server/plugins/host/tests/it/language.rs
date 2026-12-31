#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_plugins_host::catalog::Uses;
use h7_plugins_host::language::{SelfInfo, language};
use h7_plugins_host::manifest::parse;
use h7_plugins_runtime::rt::{Budgets, Entry, Vm, VmConfig};

#[test]
fn h7_self_array_and_error_are_filled() {
    let m = parse(
        "schema = 4\nname = \"p\"\nversion = \"1.2.0\"\ndescription = \"d\"\n[errors.not_found]\nmessage = \"no {what}\"\n[errors.n]\nmessage = \"n={n}\"\n",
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
