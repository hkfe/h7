#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use h7_services_gen::types::parse_type;
use h7_services_gen::validate::{is_pascal, is_snake, placeholders, validate};
use h7_services_gen::{Diag, GenError, ir, load};

fn problems(files: &[(&str, &str)]) -> Vec<String> {
    let parsed: Vec<_> = files
        .iter()
        .map(|(n, t)| load::parse_str(n, t).unwrap())
        .collect();
    match ir::lower(&parsed) {
        Err(d) => d.iter().map(ToString::to_string).collect(),
        Ok(ir) => validate(&ir).iter().map(ToString::to_string).collect(),
    }
}

const HEAD: &str = "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\ndoc = \"t\"\n";

fn one(body: &str) -> Vec<String> {
    problems(&[("t.toml", &format!("{HEAD}{body}"))])
}

#[track_caller]
fn has(problems: &[String], path: &str, words: &str) {
    assert!(
        problems
            .iter()
            .any(|p| p.contains(&format!(": {path}: ")) && p.contains(words)),
        "no problem at {path} saying {words:?} in {problems:#?}"
    );
}

#[test]
fn the_sample_is_valid() {
    assert_eq!(validate(&common::sample_ir()), vec![]);
}

#[test]
fn names() {
    let p = problems(&[(
        "t.toml",
        "[service]\nname = \"tee\"\nkey = \"T\"\nversion = \"one\"\ndoc = \"\"\n",
    )]);
    has(&p, "service.name", "PascalCase");
    has(&p, "service.key", "snake_case");
    has(&p, "service.version", "semver");
    has(
        &one("[types.item]\nfields = {}\n"),
        "types.item",
        "PascalCase",
    );
    has(&one("[calls.GetIt]\n"), "calls.GetIt", "snake_case");
    has(
        &one("[types.A.fields]\nBad = { n = 1, type = \"string\" }\n"),
        "types.A.fields.Bad",
        "snake_case",
    );
    has(
        &one("[types.A.fields]\nself = { n = 1, type = \"string\" }\n"),
        "types.A.fields.self",
        "not self",
    );
    has(
        &one("[enums.E]\nvalues = { a = 0 }\n"),
        "enums.E.values.a",
        "0 is reserved",
    );
    has(
        &one("[enums.E]\nvalues = { a = 1, b = 1 }\n"),
        "enums.E.values.b",
        "used twice",
    );
    let dup = problems(&[
        (
            "a.toml",
            "[service]\nname = \"T\"\nkey = \"a\"\nversion = \"1.0.0\"\ndoc = \"\"\n",
        ),
        (
            "b.toml",
            "[service]\nname = \"T\"\nkey = \"b\"\nversion = \"1.0.0\"\ndoc = \"\"\n",
        ),
    ]);
    has(&dup, "service.name", "already");
    has(
        &problems(&[(
            "c.toml",
            "[service]\nname = \"C\"\nkey = \"common\"\nversion = \"1.0.0\"\ndoc = \"\"\n",
        )]),
        "service.key",
        "common",
    );
}

#[test]
fn numbers() {
    let p = one(
        "[types.A.fields]\nx = { n = 1, type = \"string\" }\ny = { n = 1, type = \"string\" }\nz = { n = 19001, type = \"string\" }\nw = { n = 0, type = \"string\" }\n",
    );
    has(&p, "types.A.fields.y", "also `x`");
    has(&p, "types.A.fields.z", "19000..=19999");
    has(&p, "types.A.fields.w", "outside");
}

#[test]
fn field_numbers_end_at_the_protobuf_maximum() {
    let field = |n: u32| {
        one(&format!(
            "[types.A.fields]\nx = {{ n = {n}, type = \"string\" }}\n"
        ))
    };
    for n in [1, 536_870_911] {
        assert_eq!(field(n), Vec::<String>::new(), "{n}");
    }
    has(
        &field(536_870_912),
        "types.A.fields.x",
        "outside 1..=536870911",
    );
}

#[test]
fn references() {
    let p = one(
        "[types.A.fields]\nb = { n = 1, type = \"B\" }\nc = { n = 2, type = \"zz.C\" }\nr = { n = 3, type = \"GetRequest\" }\n[calls.get]\n",
    );
    has(&p, "types.A.fields.b", "not a type or enum");
    has(&p, "types.A.fields.c", "no service has key `zz`");
    has(&p, "types.A.fields.r", "not a type or enum");
}

#[test]
fn cycles_need_a_list() {
    let p = one(
        "[types.A.fields]\nb = { n = 1, type = \"B?\" }\n[types.B.fields]\na = { n = 1, type = \"A?\" }\n",
    );
    has(&p, "types.A", "holds itself");
    assert_eq!(
        one("[types.A.fields]\nkids = { n = 1, type = \"list<A>\" }\n"),
        Vec::<String>::new()
    );
}

#[test]
fn generated_names_collide() {
    has(
        &one("[types.GetRequest]\nfields = {}\n[calls.get]\n"),
        "calls.get.args",
        "already makes",
    );
}

#[test]
fn secrets_sit_only_in_vault_call_args() {
    let secret = "{ k = { n = 1, type = \"string\", secret = true } }";
    has(
        &one(&format!(
            "[events.e]\nvisibility = \"replicated\"\nfields = {secret}\n"
        )),
        "events.e.fields.k",
        "never hold a secret",
    );
    has(
        &one(&format!(
            "[events.e]\nvisibility = \"server-only\"\nfields = {secret}\n"
        )),
        "events.e.fields.k",
        "never hold a secret",
    );
    has(
        &one(&format!("[calls.c]\nreturns = {secret}\n")),
        "calls.c.returns.k",
        "reply",
    );
    has(
        &one(&format!("[calls.c]\nargs = {secret}\n")),
        "calls.c.args.k",
        "vault = true",
    );
    has(
        &one(&format!(
            "[remotes.r]\nkind = \"event\"\ndirection = \"both\"\nrate = \"1/s\"\nargs = {secret}\n"
        )),
        "remotes.r.args.k",
        "remote",
    );
    has(
        &one(&format!(
            "[errors.e]\nmessage = \"x\"\nnext = \"y\"\nfields = {secret}\n"
        )),
        "errors.e.fields.k",
        "never hold a secret",
    );
    has(
        &one(&format!(
            "[types.K]\nfields = {secret}\n[nodes.N]\npath = \"t/x\"\nvisibility = \"server-only\"\nprops = {{ k = {{ n = 1, type = \"K\", visibility = \"server-only\" }} }}\n"
        )),
        "nodes.N.props.k",
        "never hold a secret",
    );
    has(
        &one(&format!(
            "[types.K]\nfields = {secret}\n[events.e]\nvisibility = \"server-only\"\nfields = {{ k = {{ n = 1, type = \"list<K>\" }} }}\n"
        )),
        "events.e.fields.k",
        "never hold a secret",
    );
    assert_eq!(
        one(&format!("[calls.c]\nvault = true\nargs = {secret}\n")),
        Vec::<String>::new()
    );
    assert_eq!(
        one(&format!(
            "[types.K]\nfields = {secret}\n[calls.c]\nvault = true\nargs = {{ k = {{ n = 1, type = \"K\" }} }}\n"
        )),
        Vec::<String>::new()
    );
}

#[test]
fn node_properties_cannot_be_marked_secret() {
    let body = "[nodes.N]\npath = \"t/x\"\nvisibility = \"server-only\"\nprops = { k = { n = 1, type = \"string\", visibility = \"server-only\", secret = true } }\n";
    assert!(load::parse_str("t.toml", &format!("{HEAD}{body}")).is_err());
}

#[test]
fn server_only_nodes_hold_server_only_props() {
    has(
        &one(
            "[nodes.N]\npath = \"t/x\"\nvisibility = \"server-only\"\nprops = { a = { n = 1, type = \"string\", visibility = \"replicated\" } }\n",
        ),
        "nodes.N.props.a",
        "server-only",
    );
}

#[test]
fn node_paths_and_children() {
    let p = one("[nodes.N]\npath = \"t\"\nvisibility = \"replicated\"\nchildren = [\"M\"]\n");
    has(&p, "nodes.N.path", "kind/id");
    has(&p, "nodes.N.children", "`M`");
    has(
        &one("[nodes.N]\npath = \"node/x\"\nvisibility = \"replicated\"\n"),
        "nodes.N.path",
        "reserved address kind",
    );
}

#[test]
fn remotes() {
    has(
        &one("[remotes.r]\nkind = \"unreliable\"\ndirection = \"both\"\nrate = \"1/s\"\n"),
        "remotes.r.coalesce",
        "needs coalesce",
    );
    has(
        &one(
            "[remotes.r]\nkind = \"event\"\ndirection = \"both\"\nrate = \"1/s\"\ncoalesce = \"drop\"\n",
        ),
        "remotes.r.coalesce",
        "only an unreliable",
    );
    has(
        &one("[remotes.r]\nkind = \"function\"\ndirection = \"both\"\nrate = \"1/s\"\n"),
        "remotes.r.direction",
        "leave out direction",
    );
    has(
        &one("[remotes.r]\nkind = \"event\"\nrate = \"1/s\"\n"),
        "remotes.r.direction",
        "needs direction",
    );
    has(
        &one("[remotes.r]\nkind = \"event\"\ndirection = \"both\"\nrate = \"fast\"\n"),
        "remotes.r.rate",
        "N/s",
    );
    has(
        &one(
            "[remotes.r]\nkind = \"event\"\ndirection = \"both\"\nrate = \"1/s\"\nreturns = { a = { n = 1, type = \"u32\" } }\n",
        ),
        "remotes.r.returns",
        "one-way",
    );
}

#[test]
fn tools() {
    // Both halves of `area:name` are checked; the name may be dotted.
    let call = |tool: &str| one(&format!("[calls.c]\nrequires = {{ tool = \"{tool}\" }}\n"));
    for bad in ["Bad Tool", "Bad:name", "area:Bad", "area:ok.Bad"] {
        has(&call(bad), "calls.c.requires.tool", "is not area:name");
    }
    // The area is a schema service (here `t`), so `area:ok.fine` would not do.
    assert_eq!(call("t:ok.fine"), Vec::<String>::new());
    has(
        &one(
            "[remotes.r]\nkind = \"event\"\ndirection = \"both\"\nrate = \"1/s\"\nrequires = { tool = \"t\" }\n",
        ),
        "remotes.r.requires.tool",
        "area:name",
    );
}

#[test]
fn errors() {
    has(
        &one("[errors.e]\ncode = \"E1\"\nmessage = \"x\"\nnext = \"y\"\n"),
        "errors.e.code",
        "h7/snake_case",
    );
    has(
        &one("[errors.e]\nmessage = \"no {nope}\"\nnext = \"y\"\n"),
        "errors.e.message",
        "names no field",
    );
    has(
        &one(
            "[errors.e]\nmessage = \"no {id}\"\nnext = \"y\"\nfields = { id = { n = 1, type = \"string?\" } }\n",
        ),
        "errors.e.message",
        "required",
    );
    has(
        &one(
            "[errors.e]\nmessage = \"x\"\nnext = \"y\"\nfields = { item = { n = 1, type = \"list<string>\" } }\n",
        ),
        "errors.e.fields.item",
        "scalars",
    );
    has(
        &one(
            "[errors.e]\nmessage = \"x\"\nnext = \"y\"\nfields = { source = { n = 1, type = \"string\" } }\n",
        ),
        "errors.e.fields.source",
        "cannot name",
    );
    has(
        &one("[errors.e]\nmessage = \"x\"\nnext = \" \"\n"),
        "errors.e",
        "next step",
    );
    let p = one("[calls.c]\nerrors = [\"h7/missing\", \"h7/missing\"]\n");
    has(&p, "calls.c.errors", "not declared");
    has(&p, "calls.c.errors", "listed twice");
    // A core code is declared once, in errors/core.toml (errors.rs tests it).
    has(
        &one("[calls.c]\nerrors = [\"h7/busy\"]\n"),
        "calls.c.errors",
        "not declared",
    );
    let twice = problems(&[
        ("a.toml", "[errors.e]\nmessage = \"x\"\nnext = \"y\"\n"),
        ("b.toml", "[errors.e]\nmessage = \"x\"\nnext = \"y\"\n"),
    ]);
    has(&twice, "errors.e.code", "declared twice");
}

#[test]
fn placeholder_grammar() {
    assert_eq!(placeholders("no {id} in {place}").unwrap(), ["id", "place"]);
    assert!(placeholders("a } b").is_err());
    assert!(placeholders("a { b").is_err());
    assert!(placeholders("{Id}").is_err());
}

#[track_caller]
fn says(problems: &[String], words: &str) {
    assert!(
        problems.iter().any(|p| p.contains(words)),
        "no problem saying {words:?} in {problems:#?}"
    );
}

#[test]
fn names_that_generate_the_same_identifier() {
    says(
        &one(
            "[types.A.fields]\nfoo_1 = { n = 1, type = \"string\" }\nfoo1 = { n = 2, type = \"string\" }\n",
        ),
        "both become `Foo1`",
    );
    says(
        &one("[enums.E]\nvalues = { a_1 = 1, a1 = 2 }\n"),
        "both become `A1`",
    );
    let p = one(
        "[errors.x_1]\nmessage = \"x\"\nnext = \"y\"\n[errors.x1]\nmessage = \"x\"\nnext = \"y\"\n[calls.c]\nerrors = [\"h7/x_1\", \"h7/x1\"]\n",
    );
    says(&p, "both become `X1`");
    has(
        &one("[errors.other]\nmessage = \"x\"\nnext = \"y\"\n[calls.c]\nerrors = [\"h7/other\"]\n"),
        "errors.other",
        "catch-all",
    );
}

#[test]
fn every_rule_has_a_test() {
    has(
        &one("[enums.e]\nvalues = { a = 1 }\n"),
        "enums.e",
        "PascalCase",
    );
    has(
        &one("[nodes.n]\npath = \"t/x\"\nvisibility = \"replicated\"\n"),
        "nodes.n",
        "PascalCase",
    );
    has(
        &one("[events.E]\nvisibility = \"server-only\"\n"),
        "events.E",
        "snake_case",
    );
    has(
        &one("[remotes.R]\nkind = \"event\"\ndirection = \"both\"\nrate = \"1/s\"\n"),
        "remotes.R",
        "snake_case",
    );
    has(
        &one("[errors.E]\nmessage = \"x\"\nnext = \"y\"\n"),
        "errors.E",
        "snake_case",
    );
    has(
        &one("[types.A]\nfields = {}\n[enums.A]\nvalues = { a = 1 }\n"),
        "enums.A",
        "share",
    );
    has(
        &one(
            "[errors.e]\nmessage = \"x\"\nnext = \"y\"\nfields = { type = { n = 1, type = \"string\" } }\n",
        ),
        "errors.e.fields.type",
        "cannot name",
    );
    has(
        &one(
            "[errors.e]\nmessage = \"no {b}\"\nnext = \"y\"\nfields = { b = { n = 1, type = \"bytes\" } }\n",
        ),
        "errors.e.message",
        "not bytes",
    );
    has(
        &one("[errors.e]\nmessage = \" \"\nnext = \"y\"\n"),
        "errors.e",
        "a message and a next step",
    );
    has(
        &one("[nodes.N]\npath = \"T/x\"\nvisibility = \"replicated\"\n"),
        "nodes.N.path",
        "kind/id",
    );
    has(
        &one("[nodes.N]\npath = \"t/{Bad}\"\nvisibility = \"replicated\"\n"),
        "nodes.N.path",
        "kind/id",
    );
}

#[test]
fn node_paths_are_unambiguous() {
    has(
        &one("[nodes.N]\npath = \"t/{id}/u/{id}\"\nvisibility = \"replicated\"\n"),
        "nodes.N.path",
        "appears twice",
    );
    says(
        &one(
            "[nodes.M]\npath = \"t/{id}\"\nvisibility = \"replicated\"\n[nodes.N]\npath = \"t/{key}\"\nvisibility = \"replicated\"\n",
        ),
        "matches the same addresses as node",
    );
    let two = problems(&[
        (
            "a.toml",
            "[service]\nname = \"A\"\nkey = \"a\"\nversion = \"1.0.0\"\ndoc = \"\"\n[nodes.N]\npath = \"x/{id}\"\nvisibility = \"replicated\"\n",
        ),
        (
            "b.toml",
            "[service]\nname = \"B\"\nkey = \"b\"\nversion = \"1.0.0\"\ndoc = \"\"\n[nodes.N]\npath = \"x/{id}\"\nvisibility = \"replicated\"\n",
        ),
    ]);
    has(&two, "nodes.N.path", "node `a.N`");
}

#[test]
fn a_call_and_a_remote_do_not_share_a_tool() {
    let remote = "[remotes.ping]\nkind = \"event\"\ndirection = \"both\"\nrate = \"1/s\"\n";
    has(
        &one(&format!("[calls.ping]\n{remote}")),
        "remotes.ping.requires.tool",
        "same tool `t:ping`",
    );
    assert_eq!(
        one(&format!(
            "[calls.ping]\nrequires = {{ tool = \"t:call_ping\" }}\n{remote}"
        )),
        Vec::<String>::new()
    );
}

fn svc(name: &str, key: &str, body: &str) -> String {
    format!(
        "[service]\nname = \"{name}\"\nkey = \"{key}\"\nversion = \"1.0.0\"\ndoc = \"d\"\n{body}"
    )
}

#[test]
fn keys_that_break_the_generated_rust_are_refused() {
    for key in [
        "type", "match", "self", "pb", "rt", "registry", "errors", "luau",
    ] {
        has(
            &problems(&[("t.toml", &svc("T", key, ""))]),
            "service.key",
            "pick another key",
        );
    }
    assert_eq!(
        problems(&[("t.toml", &svc("T", "default", ""))]),
        Vec::<String>::new()
    );
}

#[test]
fn names_protobuf_would_define_twice_are_refused() {
    has(
        &one("[types.T]\nfields = { a = { n = 1, type = \"string\" } }\n"),
        "types.T.fields",
        "the service's name",
    );
    has(
        &one("[enums.T]\nvalues = { a = 1 }\n"),
        "enums.T",
        "the service's name",
    );
    has(
        &one("[enums.E]\nvalues = { unspecified = 1 }\n"),
        "enums.E.values.unspecified",
        "generated value 0",
    );
}

#[test]
fn members_and_statics_of_generated_code_are_unique() {
    let event = |name: &str| {
        format!(
            "[events.{name}]\nvisibility = \"replicated\"\nfields = {{ id = {{ n = 1, type = \"string\" }} }}\n"
        )
    };
    has(
        &one(&format!("[calls.renamed]\n{}", event("renamed"))),
        "events.renamed",
        "both become `Renamed`",
    );
    has(
        &one(&format!("[calls.on_renamed]\n{}", event("renamed"))),
        "events.renamed",
        "TS client member `onRenamed`",
    );
    has(
        &one("[calls.transport]\n"),
        "calls.transport",
        "TS client member",
    );
    has(
        &one(
            "[calls.fire_typing]\n[remotes.typing]\nkind = \"event\"\ndirection = \"client-to-server\"\nrate = \"5/s\"\n",
        ),
        "remotes.typing",
        "TS client member `fireTyping`",
    );
    has(
        &one(&format!("[calls.event_x]\n{}", event("x"))),
        "events.x",
        "registry static `T_EVENT_X`",
    );
    let across = problems(&[
        ("a.toml", &svc("A", "a", &event("x"))),
        ("b.toml", &svc("B", "a_event", "[calls.x]\n")),
    ]);
    has(&across, "calls.x", "registry static `A_EVENT_X`");
}

#[test]
fn flat_luau_type_names_are_unique_across_services() {
    let ty =
        |name: &str| format!("[types.{name}]\nfields = {{ a = {{ n = 1, type = \"string\" }} }}\n");
    let p = problems(&[
        ("a.toml", &svc("Sample", "sample", &ty("ItemX"))),
        ("b.toml", &svc("SampleItem", "sample_item", &ty("X"))),
    ]);
    has(&p, "types.X.fields", "Luau type `SampleItemX`");
}

#[test]
fn rust_keywords_with_no_raw_form_are_refused() {
    let mut rows: Vec<(String, String)> = Vec::new();
    for kw in ["self", "super", "crate"] {
        rows.push((format!("[calls.{kw}]\n"), format!("calls.{kw}")));
        rows.push((
            format!("[events.{kw}]\nvisibility = \"replicated\"\n"),
            format!("events.{kw}"),
        ));
        rows.push((
            format!("[remotes.{kw}]\nkind = \"function\"\nrate = \"1/s\"\n"),
            format!("remotes.{kw}"),
        ));
    }
    rows.push((
        "[calls.get]\nerrors = [\"h7/self\"]\n[errors.self]\nmessage = \"m\"\nnext = \"n\"\n"
            .into(),
        "errors.self".into(),
    ));
    rows.push(("[types.Self]\n".into(), "types.Self".into()));
    rows.push((
        "[enums.Self]\nvalues = { a = 1 }\n".into(),
        "enums.Self".into(),
    ));
    for (body, path) in rows {
        has(&one(&body), &path, "Rust keyword");
    }
}

#[test]
fn enum_numbers_fit_in_int32() {
    has(
        &one("[enums.Phase]\nvalues = { a = 2147483648 }\n"),
        "enums.Phase.values.a",
        "above 2147483647",
    );
    assert_eq!(
        one("[enums.Phase]\nvalues = { a = 2147483647 }\n"),
        Vec::<String>::new()
    );
}

#[test]
fn services_never_import_each_other_in_a_cycle() {
    let p = problems(&[
        (
            "a.toml",
            &svc(
                "A",
                "a",
                "[types.X.fields]\ny = { n = 1, type = \"b.Y?\" }\n",
            ),
        ),
        (
            "b.toml",
            &svc(
                "B",
                "b",
                "[types.Y.fields]\nz = { n = 1, type = \"list<c.Z>\" }\n",
            ),
        ),
        (
            "c.toml",
            &svc(
                "C",
                "c",
                "[types.Z.fields]\nx = { n = 1, type = \"map<string, a.X>\" }\n",
            ),
        ),
    ]);
    // Every edge on the cycle is reported, each in its own file.
    for (file, path) in [
        ("a.toml", "types.X.fields.y"),
        ("b.toml", "types.Y.fields.z"),
        ("c.toml", "types.Z.fields.x"),
    ] {
        assert!(
            p.iter()
                .any(|p| p.starts_with(&format!("{file}: {path}: ")) && p.contains("cannot cycle")),
            "{file}: {path}: {p:#?}"
        );
    }
    let one_way = problems(&[
        (
            "a.toml",
            &svc(
                "A",
                "a",
                "[types.X.fields]\ny = { n = 1, type = \"b.Y?\" }\n",
            ),
        ),
        (
            "b.toml",
            &svc(
                "B",
                "b",
                "[types.Y.fields]\nz = { n = 1, type = \"string\" }\n",
            ),
        ),
    ]);
    assert_eq!(one_way, Vec::<String>::new());
}

#[test]
fn a_type_named_like_its_service_is_refused() {
    // Why the intents file is `Intents`: it defines the type `Intent`.
    let p = problems(&[(
        "intent.toml",
        &svc(
            "Intent",
            "intent",
            "[types.Intent.fields]\nid = { n = 1, type = \"string\" }\n",
        ),
    )]);
    has(&p, "types.Intent.fields", "the service's name");
    let ok = problems(&[(
        "intents.toml",
        &svc(
            "Intents",
            "intents",
            "[types.Intent.fields]\nid = { n = 1, type = \"string\" }\n",
        ),
    )]);
    assert_eq!(ok, Vec::<String>::new());
}

/// Two services: `a` with a node `Board` whose children are `children`,
/// `b` with a node `Pin`.
fn boards(children: &str) -> Vec<String> {
    problems(&[
        (
            "a.toml",
            &svc(
                "A",
                "a",
                &format!(
                    "[nodes.Board]\npath = \"board/{{id}}\"\nvisibility = \"replicated\"\nchildren = {children}\n"
                ),
            ),
        ),
        (
            "b.toml",
            &svc(
                "B",
                "b",
                "[nodes.Pin]\npath = \"pin/{id}\"\nvisibility = \"replicated\"\n",
            ),
        ),
    ])
}

#[test]
fn a_node_may_hold_another_services_node() {
    assert_eq!(boards("[\"b.Pin\"]"), Vec::<String>::new());
    has(
        &boards("[\"b.Note\"]"),
        "nodes.Board.children",
        "`Note` is not a node of `b`",
    );
    has(
        &boards("[\"c.Pin\"]"),
        "nodes.Board.children",
        "no service has key `c`",
    );
    // Unqualified still means this service's node.
    has(
        &boards("[\"Pin\"]"),
        "nodes.Board.children",
        "`Pin` is not a node of this service",
    );
}

#[test]
fn a_map_of_enums_is_never_named_with_a_keyword() {
    let holder = |name: &str, ty: &str| {
        one(&format!(
            "[enums.Phase]\nvalues = {{ a = 1 }}\n[types.Holder.fields]\n{name} = {{ n = 1, type = \"{ty}\" }}\n"
        ))
    };
    for kw in ["type", "match", "async", "gen", "try", "ref"] {
        has(
            &holder(kw, "map<string, Phase>"),
            &format!("types.Holder.fields.{kw}"),
            "map of enums",
        );
    }
    // Every other shape takes a keyword name.
    for ty in ["Phase", "Phase?", "list<Phase>", "map<string, string>"] {
        assert_eq!(holder("type", ty), Vec::<String>::new(), "{ty}");
    }
}

#[test]
fn name_cases_hold_at_their_boundaries() {
    // (name, is PascalCase, is snake_case)
    let table: &[(&str, bool, bool)] = &[
        ("FooBar", true, false),
        ("Foo2", true, false),
        ("Foo", true, false),
        ("foo_bar", false, true),
        ("foo2", false, true),
        ("", false, false),
        ("Foo_bar", false, false),
        ("fooBar", false, false),
        ("FOO", false, false),
        ("foo-bar", false, false),
        ("foo__bar", false, false),
        ("foo_", false, false),
        ("2foo", false, false),
    ];
    for (name, pascal, snake) in table {
        assert_eq!(
            (is_pascal(name), is_snake(name)),
            (*pascal, *snake),
            "{name:?}"
        );
    }
    has(
        &problems(&[("t.toml", &svc("", "t", ""))]),
        "service.name",
        "PascalCase",
    );
}

#[test]
fn half_braced_node_ids_are_not_placeholders() {
    let p = one(
        "[nodes.A]\npath = \"x/{a\"\nvisibility = \"server-only\"\n[nodes.B]\npath = \"x/{b\"\nvisibility = \"server-only\"\n",
    );
    has(&p, "nodes.A.path", "kind/id pairs");
    has(&p, "nodes.B.path", "kind/id pairs");
    assert!(
        !p.iter().any(|p| p.contains("matches the same addresses")),
        "`{{a` and `{{b` are different ids, not placeholders: {p:#?}"
    );
}

#[test]
fn an_enum_and_a_message_sharing_a_name_are_reported_once() {
    let p = one(
        "[types.Foo]\nfields = { a = { n = 1, type = \"string\" } }\n[enums.Foo]\nvalues = { a = 1 }\n",
    );
    let shared: Vec<_> = p
        .iter()
        .filter(|p| p.contains("an enum and a message share this name"))
        .collect();
    assert_eq!(shared.len(), 1, "{p:#?}");
    assert!(
        !p.iter().any(|p| p.contains("Luau type")),
        "the Luau rule is only for names across services: {p:#?}"
    );
}

#[test]
fn qualified_type_names_need_two_identifiers_and_a_capital() {
    // (type text, parses)
    let table = [
        ("other.Foo", true),
        ("other.Foo-x", false),
        ("9x.Foo", false),
        ("other.foo", false),
        ("other.", false),
        (".Foo", false),
    ];
    for (text, ok) in table {
        assert_eq!(parse_type(text).is_ok(), ok, "{text:?}");
    }
}

#[test]
fn a_schema_error_lists_every_problem() {
    let e = GenError::Schema(vec![
        Diag::new("a.toml", "types.A", "first"),
        Diag::new("b.toml", "calls.c", "second"),
    ]);
    let text = e.to_string();
    assert!(text.contains("2 problem(s)"), "{text}");
    for line in ["a.toml: types.A: first", "b.toml: calls.c: second"] {
        assert!(
            text.lines().any(|l| l.trim() == line),
            "{line} missing: {text}"
        );
    }
}

#[test]
fn a_summary_is_one_line_on_a_logged_event_naming_shown_fields() {
    let event = |log: bool, summary: &str| {
        one(&format!(
            "[enums.Phase]\nvalues = {{ idle = 1 }}\n[events.e]\nvisibility = \"replicated\"\nlog = {log}\nsummary = {summary:?}\nfields = {{ id = {{ n = 1, type = \"string\" }}, phase = {{ n = 2, type = \"Phase?\" }}, data = {{ n = 3, type = \"bytes\" }}, tags = {{ n = 4, type = \"list<string>\" }} }}\n"
        ))
    };
    assert_eq!(event(true, "Item {id} is {phase}"), Vec::<String>::new());
    has(
        &event(false, "Item {id}"),
        "events.e.summary",
        "only a logged event",
    );
    has(&event(true, "Item\n{id}"), "events.e.summary", "one line");
    has(&event(true, " "), "events.e.summary", "one line");
    has(
        &event(true, "Item {nope}"),
        "events.e.summary",
        "names no field",
    );
    has(&event(true, "Item {data}"), "events.e.summary", "not bytes");
    has(&event(true, "Item {tags}"), "events.e.summary", "not bytes");
    has(&event(true, "Item {id"), "events.e.summary", "without");
}
