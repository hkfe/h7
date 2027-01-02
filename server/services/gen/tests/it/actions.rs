//! Client actions (`[actions.<name>]`), client commands
//! (`[client_commands.<name>]`) and the generated capabilities: the schema
//! rules, and that the Rust and TS registries list the same things.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_gen::emit::{docs, rust_registry, ts};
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

/// A service with one action, `t.go`, and these client commands.
fn with_commands(commands: &str) -> Result<Ir, Vec<Diag>> {
    lowered(&[(
        "t.toml",
        format!(
            "{}[actions.go]\nlabel = \"Go\"\n{commands}",
            head("T", "t", "1.0.0")
        ),
    )])
}

/// The client command `quit` in a second service, `u`: two services that
/// both declare `/quit`.
fn duplicate_command() -> Result<Ir, Vec<Diag>> {
    lowered(&[
        (
            "t.toml",
            format!(
                "{}[actions.go]\nlabel = \"Go\"\n[client_commands.quit]\nlabel = \"Quit\"\naction = \"t.go\"\n",
                head("T", "t", "1.0.0")
            ),
        ),
        (
            "u.toml",
            format!(
                "{}[client_commands.quit]\nlabel = \"Quit\"\naction = \"t.go\"\n",
                head("U", "u", "1.0.0")
            ),
        ),
    ])
}

#[test]
fn a_client_command_that_collides_or_is_incomplete_is_refused() {
    let cases: Vec<Case> = vec![
        (
            "a server built-in's name",
            with_commands("[client_commands.help]\nlabel = \"Help\"\naction = \"t.go\"\n"),
            Diag::new(
                "t.toml",
                "client_commands.help",
                "/help is a server built-in command; a client command cannot take its name",
            ),
        ),
        (
            "a built-in the catalog backs",
            with_commands("[client_commands.model]\nlabel = \"Model\"\naction = \"t.go\"\n"),
            Diag::new(
                "t.toml",
                "client_commands.model",
                "/model is a server built-in command; a client command cannot take its name",
            ),
        ),
        (
            "a name that is not snake_case",
            with_commands("[client_commands.Clear]\nlabel = \"Clear\"\naction = \"t.go\"\n"),
            Diag::new(
                "t.toml",
                "client_commands.Clear",
                "client command names are snake_case",
            ),
        ),
        (
            "no label",
            with_commands("[client_commands.clear]\naction = \"t.go\"\n"),
            Diag::new(
                "t.toml",
                "client_commands.clear.label",
                "a client command needs a label: what clients show for it",
            ),
        ),
        (
            "no action",
            with_commands("[client_commands.clear]\nlabel = \"Clear\"\n"),
            Diag::new(
                "t.toml",
                "client_commands.clear.action",
                "a client command needs an action: the id of the client action it runs",
            ),
        ),
        (
            "an action no service declares",
            with_commands("[client_commands.clear]\nlabel = \"Clear\"\naction = \"t.gone\"\n"),
            Diag::new(
                "t.toml",
                "client_commands.clear.action",
                "`t.gone` is not a declared client action",
            ),
        ),
        (
            "a name another service already declares",
            duplicate_command(),
            Diag::new(
                "u.toml",
                "client_commands.quit",
                "client command `/quit` is already declared in `t.toml`",
            ),
        ),
        (
            "client commands in a file without [service]",
            lowered(&[(
                "e.toml",
                "[client_commands.clear]\nlabel = \"Clear\"\naction = \"t.go\"\n".to_string(),
            )]),
            Diag::new(
                "e.toml",
                "client_commands",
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
fn client_commands_reach_the_rust_and_ts_registries_and_the_docs_by_name() {
    // `quit` stays a server command for one release beside the client one.
    let ir = valid(&[(
        "t.toml",
        format!(
            "{}[actions.go]\nlabel = \"Go\"\n[actions.leave]\nlabel = \"Leave\"\n\
             [client_commands.resume]\nlabel = \"Resume\"\ndoc = \"Opens a chat.\"\naction = \"t.go\"\n\
             [client_commands.quit]\nlabel = \"Quit\"\naction = \"t.leave\"\n",
            head("T", "t", "1.0.0")
        ),
    )]);
    let names: Vec<&str> = ir
        .client_commands()
        .iter()
        .map(|(_, c)| c.name.as_str())
        .collect();
    assert_eq!(names, ["quit", "resume"]);
    let rust = rust_registry::emit(&ir);
    assert_eq!(
        quoted_after(&rust, "ClientCommandInfo { name: \""),
        ["quit", "resume"]
    );
    assert!(rust.contains(
        "ClientCommandInfo { name: \"resume\", service: \"t\", label: \"Resume\", doc: \"Opens a chat.\", action: \"t.go\" },"
    ));
    let ts = ts_file(&ir, "ts/actions.ts");
    assert!(ts.contains(
        "  \"quit\": { service: \"t\", label: \"Quit\", doc: \"\", action: \"t.leave\" },\n  \"resume\": "
    ));
    assert!(ts.contains("export type ClientCommand = keyof typeof CLIENT_COMMANDS;"));
    let page = docs::emit(&ir)
        .into_iter()
        .find(|f| f.path.ends_with("t.md"))
        .unwrap_or_else(|| panic!("no page for t"))
        .contents;
    assert!(page.contains("## Client commands"), "{page}");
    assert!(
        page.contains("| `/resume` | Resume | `t.go` | Opens a chat. |"),
        "{page}"
    );
}

#[test]
fn the_real_schema_has_the_four_client_commands() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
    let ir = ir::lower(&load::load_dir(&dir).unwrap()).unwrap();
    let commands: Vec<(&str, &str)> = ir
        .client_commands()
        .iter()
        .map(|(_, c)| (c.name.as_str(), c.action.as_str()))
        .collect();
    assert_eq!(
        commands,
        [
            ("clear", "actions.new_chat"),
            ("quit", "actions.quit"),
            ("resume", "actions.recent_chats"),
            ("settings", "actions.open_settings"),
        ]
    );
}

#[test]
fn a_bad_or_second_reserved_list_is_refused() {
    let t = |reserved: &str| -> Result<Ir, Vec<Diag>> {
        lowered(&[("t.toml", format!("{}{reserved}", head("T", "t", "1.0.0")))])
    };
    let cases: Vec<Case> = vec![
        (
            "a chord",
            t("[reserved]\ncore = [\"ctrl+g x\"]\n"),
            Diag::new(
                "t.toml",
                "reserved.core",
                "`ctrl+g x` is not one key: write it as the keymap does, such as ctrl+c",
            ),
        ),
        (
            "a plain character",
            t("[reserved]\ninput = [\"j\"]\n"),
            Diag::new(
                "t.toml",
                "reserved.input",
                "`j` is a plain character: every one is reserved outside a surface already",
            ),
        ),
        (
            "upper case",
            t("[reserved]\ncore = [\"Ctrl+C\"]\n"),
            Diag::new("t.toml", "reserved.core", "`Ctrl+C` is not lower case"),
        ),
        (
            "listed twice",
            t("[reserved]\ncore = [\"ctrl+c\"]\ninput = [\"ctrl+c\"]\n"),
            Diag::new("t.toml", "reserved.input", "`ctrl+c` is listed twice"),
        ),
        (
            "two files",
            lowered(&[
                (
                    "t.toml",
                    format!(
                        "{}[reserved]\ncore = [\"ctrl+c\"]\n",
                        head("T", "t", "1.0.0")
                    ),
                ),
                (
                    "u.toml",
                    format!(
                        "{}[reserved]\ncore = [\"ctrl+d\"]\n",
                        head("U", "u", "1.0.0")
                    ),
                ),
            ]),
            Diag::new(
                "u.toml",
                "reserved",
                "[reserved] is already declared in `t.toml`: H7 keeps one list",
            ),
        ),
    ];
    for (why, ir, want) in cases {
        let got = problems(ir);
        assert!(got.contains(&want), "{why}: {got:?}");
    }
}

#[test]
fn the_reserved_keys_reach_the_rust_and_ts_registries_and_the_docs() {
    let ir = valid(&[(
        "t.toml",
        format!(
            "{}[reserved]\ncore = [\"ctrl+c\", \"alt+o\"]\ninput = [\"enter\"]\n",
            head("T", "t", "1.0.0")
        ),
    )]);
    let rust = rust_registry::emit(&ir);
    assert!(
        rust.contains("pub static RESERVED_CORE_KEYS: &[&str] = &[\"ctrl+c\", \"alt+o\"];"),
        "{rust}"
    );
    assert!(
        rust.contains("pub static RESERVED_INPUT_KEYS: &[&str] = &[\"enter\"];"),
        "{rust}"
    );
    let ts = ts_file(&ir, "ts/actions.ts");
    assert!(
        ts.contains("  core: [\"ctrl+c\", \"alt+o\"],\n  input: [\"enter\"],\n"),
        "{ts}"
    );
    let page = docs::emit(&ir)
        .into_iter()
        .find(|f| f.path.ends_with("t.md"))
        .unwrap_or_else(|| panic!("no page for t"))
        .contents;
    assert!(
        page.contains("- In every mode: `ctrl+c`, `alt+o`."),
        "{page}"
    );
}

#[test]
fn the_real_schema_keeps_one_reserved_list_in_actions() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
    let ir = ir::lower(&load::load_dir(&dir).unwrap()).unwrap();
    let (s, r) = ir.reserved().unwrap_or_else(|| panic!("no [reserved]"));
    assert_eq!(s.key, "actions");
    assert!(r.core.iter().any(|k| k == "ctrl+c"), "{r:?}");
    assert!(r.input.iter().any(|k| k == "enter"), "{r:?}");
}
