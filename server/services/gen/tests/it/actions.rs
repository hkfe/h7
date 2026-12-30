//! Client actions (`[actions.<name>]`) and the generated capabilities: the
//! schema rules, and that the Rust and TS registries list the same things.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_gen::emit::{rust_registry, ts};
use h7_services_gen::ir::{self, Ir};
use h7_services_gen::{Diag, load, validate};

fn head(name: &str, key: &str, version: &str) -> String {
    format!(
        "[service]\nname = \"{name}\"\nkey = \"{key}\"\nversion = \"{version}\"\ndoc = \"{name}.\"\n"
    )
}

fn lowered(files: &[(&str, String)]) -> Result<Ir, Vec<Diag>> {
    let parsed: Vec<_> = files
        .iter()
        .map(|(n, t)| load::parse_str(n, t).unwrap())
        .collect();
    ir::lower(&parsed)
}

/// Every problem the generator reports: the lowering's, else validation's.
fn problems(ir: Result<Ir, Vec<Diag>>) -> Vec<Diag> {
    match ir {
        Ok(ir) => validate::validate(&ir),
        Err(d) => d,
    }
}

fn valid(files: &[(&str, String)]) -> Ir {
    let ir = lowered(files).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(validate::validate(&ir), vec![]);
    ir
}

/// The same `t` service declared again in `u.toml`: two services that
/// both give the action id `t.send`. Lowering refuses a repeated key before
/// validation sees it, so the IR is built by hand.
fn duplicate_id() -> Result<Ir, Vec<Diag>> {
    let mut ir = lowered(&[(
        "t.toml",
        format!(
            "{}[actions.send]\nlabel = \"Send\"\n",
            head("T", "t", "1.0.0")
        ),
    )])?;
    let mut again = ir.services[0].clone();
    again.file = "u.toml".to_string();
    again.name = "U".to_string();
    ir.services.push(again);
    Ok(ir)
}

/// Why, the schema as the generator sees it, and one problem it must report.
type Case = (&'static str, Result<Ir, Vec<Diag>>, Diag);

#[test]
fn bad_unlabelled_and_duplicate_actions_are_refused() {
    let t = |actions: &str| -> Result<Ir, Vec<Diag>> {
        lowered(&[("t.toml", format!("{}{actions}", head("T", "t", "1.0.0")))])
    };
    let cases: Vec<Case> = vec![
        (
            "a name that is not snake_case",
            t("[actions.SendNow]\nlabel = \"Send now\"\n"),
            Diag::new("t.toml", "actions.SendNow", "action names are snake_case"),
        ),
        (
            "no label",
            t("[actions.send]\ndoc = \"Sends it.\"\n"),
            Diag::new(
                "t.toml",
                "actions.send.label",
                "an action needs a label: what clients show for it",
            ),
        ),
        (
            "a blank label",
            t("[actions.send]\nlabel = \"  \"\n"),
            Diag::new(
                "t.toml",
                "actions.send.label",
                "an action needs a label: what clients show for it",
            ),
        ),
        (
            "a blank default key",
            t("[actions.send]\nlabel = \"Send\"\nkeys = [\"ctrl+s\", \" \"]\n"),
            Diag::new(
                "t.toml",
                "actions.send.keys",
                "a default key cannot be blank",
            ),
        ),
        (
            "an id another service already declares",
            duplicate_id(),
            Diag::new(
                "u.toml",
                "actions.send",
                "action id `t.send` is already declared in `t.toml`",
            ),
        ),
        (
            "actions in a file without [service]",
            lowered(&[("e.toml", "[actions.send]\nlabel = \"Send\"\n".to_string())]),
            Diag::new(
                "e.toml",
                "actions",
                "a file without [service] holds only [errors]",
            ),
        ),
    ];
    for (why, ir, want) in cases {
        let got = problems(ir);
        assert!(got.contains(&want), "{why}: want {want:?} in {got:?}");
    }
}

#[test]
fn a_labelled_snake_case_action_is_accepted() {
    let ir = valid(&[(
        "t.toml",
        format!(
            "{}[actions.send_now]\nlabel = \"Send now\"\n",
            head("T", "t", "1.0.0")
        ),
    )]);
    let ids: Vec<&str> = ir.actions().iter().map(|(_, a)| a.id.as_str()).collect();
    assert_eq!(ids, ["t.send_now"]);
}

/// Two services with actions, declared out of id order.
fn two_services() -> Ir {
    valid(&[
        (
            "b.toml",
            format!(
                "{}[actions.go]\nlabel = \"Go\"\n[actions.back]\nlabel = \"Back\"\ndoc = \"Goes back.\"\n",
                head("Bee", "bee", "2.1.0")
            ),
        ),
        (
            "a.toml",
            format!(
                "{}[actions.go]\nlabel = \"Go\"\n",
                head("Ant", "ant", "0.3.0")
            ),
        ),
        ("c.toml", head("Cat", "cat", "1.0.0")),
    ])
}

/// The quoted value after `marker` on each line that has it.
fn quoted_after<'a>(text: &'a str, marker: &str) -> Vec<&'a str> {
    text.lines()
        .filter_map(|l| {
            let rest = &l[l.find(marker)? + marker.len()..];
            rest.split('"').next()
        })
        .collect()
}

fn ts_file(ir: &Ir, path: &str) -> String {
    ts::emit(ir)
        .into_iter()
        .find(|f| f.path == path)
        .unwrap_or_else(|| panic!("no {path}"))
        .contents
}

#[test]
fn action_ids_are_key_dot_name_and_match_in_rust_and_ts() {
    let ir = two_services();
    let rust = rust_registry::emit(&ir);
    let rust_ids = quoted_after(&rust, "ActionInfo { id: \"");
    let ts = ts_file(&ir, "ts/actions.ts");
    let ts_ids: Vec<&str> = ts
        .lines()
        .filter(|l| l.contains("{ service: "))
        .filter_map(|l| l.trim_start().strip_prefix('"')?.split('"').next())
        .collect();
    assert_eq!(rust_ids, ["ant.go", "bee.back", "bee.go"]);
    assert_eq!(ts_ids, rust_ids);
    assert!(ts.contains("export type ActionId = keyof typeof ACTIONS;"));
    assert!(ts_file(&ir, "ts/index.ts").contains("export * from \"./actions.js\";\n"));
}

#[test]
fn capabilities_list_one_major_per_service_in_rust_and_ts() {
    let ir = two_services();
    let want = ["ant.v0", "bee.v2", "cat.v1"];
    assert_eq!(ir.capabilities(), want);
    let rust = rust_registry::emit(&ir);
    let block = &rust[rust.find("pub static CAPABILITIES").unwrap()..];
    let block = &block[..block.find("];").unwrap()];
    assert_eq!(quoted_after(block, "        \""), want);
    let ts = ts_file(&ir, "ts/capabilities.ts");
    assert_eq!(quoted_after(&ts, "  \""), want);
    assert!(ts_file(&ir, "ts/index.ts").contains("export * from \"./capabilities.js\";\n"));
}

#[test]
fn default_keys_reach_the_rust_registry() {
    let ir = valid(&[(
        "t.toml",
        format!(
            "{}[actions.threads]\nlabel = \"Threads\"\nkeys = [\"ctrl+b\"]\n[actions.send]\nlabel = \"Send\"\n",
            head("T", "t", "1.0.0")
        ),
    )]);
    let rust = rust_registry::emit(&ir);
    let line = |id: &str| {
        rust.lines()
            .find(|l| l.contains(&format!("ActionInfo {{ id: \"{id}\"")))
            .unwrap_or_else(|| panic!("no {id}"))
            .to_owned()
    };
    assert!(line("t.threads").ends_with("keys: &[\"ctrl+b\"] },"));
    assert!(line("t.send").ends_with("keys: &[] },"));
}
