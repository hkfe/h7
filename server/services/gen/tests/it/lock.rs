#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use std::collections::BTreeMap;

use h7_services_gen::lock::{self, Lock};
use h7_services_gen::{GenError, ir, load};

const HEAD: &str = "[service]\nname = \"T\"\nkey = \"t\"\nversion = \"1.0.0\"\ndoc = \"t\"\n";
const V1: &str =
    "[types.A.fields]\nx = { n = 1, type = \"string\" }\ny = { n = 2, type = \"u32\" }\n";

fn ir_of(body: &str) -> ir::Ir {
    let f = load::parse_str("t.toml", &format!("{HEAD}{body}")).unwrap();
    ir::lower(&[f]).unwrap()
}

fn v1() -> Lock {
    lock::check(&ir_of(V1), &Lock::default()).unwrap()
}

fn map(pairs: &[(&str, u32)]) -> BTreeMap<String, u32> {
    pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect()
}

#[test]
fn a_fresh_lock_records_every_number() {
    let a = &v1().messages["h7.svc.t.A"];
    assert_eq!(a.live, map(&[("x", 1), ("y", 2)]));
    assert!(a.retired.is_empty());
    assert_eq!(a.types["x"], "string");
    assert_eq!(a.types["y"], "u32");
}

#[test]
fn field_types_are_locked() {
    let with_y = |t: &str| {
        format!(
            "[types.A.fields]\nx = {{ n = 1, type = \"string\" }}\ny = {{ n = 2, type = \"{t}\" }}\n"
        )
    };
    for bad in ["u64", "list<u32>", "string"] {
        let d = lock::check(&ir_of(&with_y(bad)), &v1()).unwrap_err();
        assert_eq!(d[0].path, "types.A.fields.y");
        assert!(d[0].message.contains("was `u32`"), "{}", d[0]);
    }
    let optional = lock::check(&ir_of(&with_y("u32?")), &v1()).unwrap();
    assert_eq!(optional.messages["h7.svc.t.A"].types["y"], "u32?");
    let d = lock::check(&ir_of(&with_y("u32")), &optional).unwrap_err();
    assert!(d[0].message.contains("was `u32?`"), "{}", d[0]);
}

#[test]
fn removing_a_field_retires_its_number() {
    let only_x = "[types.A.fields]\nx = { n = 1, type = \"string\" }\n";
    let l2 = lock::check(&ir_of(only_x), &v1()).unwrap();
    assert_eq!(l2.messages["h7.svc.t.A"].retired, map(&[("y", 2)]));
    let mut ir = ir_of(only_x);
    lock::apply(&mut ir, &l2);
    assert_eq!(ir.services[0].message("A").unwrap().reserved, vec![2]);
    assert_eq!(lock::check(&ir_of(only_x), &l2).unwrap(), l2);
}

#[test]
fn renumbering_is_refused() {
    let d = lock::check(
        &ir_of(
            "[types.A.fields]\nx = { n = 3, type = \"string\" }\ny = { n = 2, type = \"u32\" }\n",
        ),
        &v1(),
    )
    .unwrap_err();
    assert!(d[0].message.contains("was number 1"), "{}", d[0]);
}

#[test]
fn new_fields_of_locked_messages_are_optional() {
    let add = |t: &str| format!("{V1}w = {{ n = 3, type = \"{t}\" }}\n");
    let d = lock::check(&ir_of(&add("string")), &v1()).unwrap_err();
    assert!(d[0].message.contains("must be optional"), "{}", d[0]);
    assert!(lock::check(&ir_of(&add("string?")), &v1()).is_ok());
    assert!(lock::check(&ir_of(&add("list<string>")), &v1()).is_ok());
    assert!(
        lock::check(
            &ir_of(&format!(
                "{V1}[types.B.fields]\nq = {{ n = 1, type = \"string\" }}\n"
            )),
            &v1()
        )
        .is_ok()
    );
}

#[test]
fn retired_names_come_back_only_with_their_number() {
    let only_x = "[types.A.fields]\nx = { n = 1, type = \"string\" }\n";
    let l2 = lock::check(&ir_of(only_x), &v1()).unwrap();
    let back = lock::check(
        &ir_of(
            "[types.A.fields]\nx = { n = 1, type = \"string\" }\ny = { n = 2, type = \"u32?\" }\n",
        ),
        &l2,
    )
    .unwrap();
    assert_eq!(back.messages["h7.svc.t.A"].live, map(&[("x", 1), ("y", 2)]));
    assert!(back.messages["h7.svc.t.A"].retired.is_empty());
    let d = lock::check(
        &ir_of(
            "[types.A.fields]\nx = { n = 1, type = \"string\" }\ny = { n = 5, type = \"u32?\" }\n",
        ),
        &l2,
    )
    .unwrap_err();
    assert!(d[0].message.contains("retired as number 2"), "{}", d[0]);
}

#[test]
fn removed_messages_keep_their_numbers() {
    let l2 = lock::check(&ir_of(""), &v1()).unwrap();
    let a = &l2.messages["h7.svc.t.A"];
    assert!(a.live.is_empty());
    assert_eq!(a.retired, map(&[("x", 1), ("y", 2)]));
}

#[test]
fn the_lock_round_trips_as_toml() {
    let l = v1();
    let text = lock::render(&l).unwrap();
    assert!(text.starts_with(lock::LOCK_HEADER));
    assert_eq!(lock::parse("fields.lock", &text).unwrap(), l);
    assert_eq!(
        lock::read(std::path::Path::new("no/such/fields.lock")).unwrap(),
        Lock::default()
    );
}

#[test]
fn the_sample_lock_is_current() {
    let ir = common::sample_ir();
    let fresh = lock::check(&ir, &Lock::default()).unwrap();
    common::golden(
        "fixtures/sample/fields.lock",
        &lock::render(&fresh).unwrap(),
    );
    let on_disk = lock::read(&common::fixtures().join("sample/fields.lock")).unwrap();
    assert_eq!(lock::check(&ir, &on_disk).unwrap(), on_disk);
}

#[test]
fn retired_fields_come_back_optional() {
    let only_x = "[types.A.fields]\nx = { n = 1, type = \"string\" }\n";
    let l2 = lock::check(&ir_of(only_x), &v1()).unwrap();
    let d = lock::check(&ir_of(V1), &l2).unwrap_err();
    assert_eq!(d[0].path, "types.A.fields.y");
    assert!(d[0].message.contains("must be optional"), "{}", d[0]);
}

#[test]
fn enum_values_retire_and_are_reserved() {
    let l1 = lock::check(
        &ir_of("[enums.E]\nvalues = { a = 1, b = 2 }\n[enums.F]\nvalues = { p = 1 }\n"),
        &Lock::default(),
    )
    .unwrap();
    let only_a = "[enums.E]\nvalues = { a = 1 }\n";
    let l2 = lock::check(&ir_of(only_a), &l1).unwrap();
    assert_eq!(l2.enums["h7.svc.t.E"].retired, map(&[("b", 2)]));
    let f = &l2.enums["h7.svc.t.F"];
    assert!(f.live.is_empty());
    assert_eq!(f.retired, map(&[("p", 1)]));
    let mut ir = ir_of(only_a);
    lock::apply(&mut ir, &l2);
    assert_eq!(ir.services[0].enum_("E").unwrap().reserved, vec![2]);
}

#[test]
fn an_unknown_lock_key_is_a_toml_error() {
    let e = lock::parse(
        "fields.lock",
        "[messages.\"h7.svc.t.A\"]\nnumbers = { x = 1 }\n",
    )
    .unwrap_err();
    assert!(
        matches!(e, h7_services_gen::error::GenError::Toml { .. }),
        "{e:?}"
    );
}

/// Each row: schema versions locked in turn, then one that takes a number
/// an earlier version used. The refusal names the field that takes it.
#[test]
fn a_retired_number_is_never_reused() {
    let rows: [(&[&str], &str, &str, &str); 4] = [
        (
            &[V1],
            "[types.A.fields]\nx = { n = 1, type = \"string\" }\nz = { n = 2, type = \"string?\" }\n",
            "types.A.fields.z",
            "was used by `y`",
        ),
        (
            &[V1, ""],
            "[types.A.fields]\nq = { n = 1, type = \"string\" }\n",
            "types.A.fields.q",
            "was used by `x`",
        ),
        (
            &["[enums.E]\nvalues = { a = 1, b = 2 }\n"],
            "[enums.E]\nvalues = { a = 1, c = 2 }\n",
            "enums.E.values.c",
            "was used by `b`",
        ),
        (
            &["[enums.E]\nvalues = { a = 1 }\n", ""],
            "[enums.E]\nvalues = { c = 1 }\n",
            "enums.E.values.c",
            "was used by `a`",
        ),
    ];
    for (history, reuse, path, phrase) in rows {
        let mut l = Lock::default();
        for v in history {
            l = lock::check(&ir_of(v), &l).unwrap();
        }
        let d = lock::check(&ir_of(reuse), &l).unwrap_err();
        assert!(
            d.iter()
                .any(|x| x.path == path && x.message.contains(phrase)),
            "{path}: {d:#?}"
        );
    }
}

/// A field naming the type keeps its type text (`x: Foo`) while its wire
/// type would change from a message to a varint, so the switch itself is
/// refused.
#[test]
fn a_name_never_switches_between_message_and_enum() {
    let ty = "[types.Foo.fields]\na = { n = 1, type = \"string\" }\n";
    let en = "[enums.Foo]\nvalues = { one = 1 }\n";
    let holder = "[types.A.fields]\nx = { n = 1, type = \"Foo\" }\n";
    for (from, to, path, phrase) in [
        (ty, en, "enums.Foo", "was a message"),
        (en, ty, "types.Foo.fields", "was an enum"),
    ] {
        let l1 = lock::check(&ir_of(&format!("{from}{holder}")), &Lock::default()).unwrap();
        let d = lock::check(&ir_of(&format!("{to}{holder}")), &l1).unwrap_err();
        assert!(
            d.iter()
                .any(|x| x.path == path && x.message.contains(phrase)),
            "{from} -> {to}: {d:#?}"
        );
    }
}

/// A lock broken by a bad merge or a hand edit is refused before the schema
/// is read: trusting it could hand out a number again. Each row: lock text,
/// schema, the lock entry named, and why.
#[test]
fn a_broken_lock_is_refused() {
    let rows = [
        (
            "[messages.\"h7.svc.t.A\"]\nlive = { x = 1, w = 3 }\nretired = { z = 3 }\ntypes = { x = \"string\", w = \"string?\", z = \"string?\" }\n",
            "[types.A.fields]\nx = { n = 1, type = \"string\" }\nw = { n = 3, type = \"string?\" }\n",
            "messages.h7.svc.t.A",
            "number 3 is held by `w` and retired `z`",
        ),
        (
            "[enums.\"h7.svc.t.E\"]\nlive = { a = 1 }\nretired = { a = 2 }\n",
            "[enums.E]\nvalues = { a = 1 }\n",
            "enums.h7.svc.t.E",
            "`a` is both live and retired",
        ),
        (
            "[messages.\"h7.svc.t.A\"]\nlive = { x = 1, y = 2 }\ntypes = { x = \"string\" }\n",
            V1,
            "messages.h7.svc.t.A",
            "`y` has no type",
        ),
        // A deleted number line leaves its type behind.
        (
            "[messages.\"h7.svc.t.A\"]\ntypes = { x = \"u32\" }\n",
            "[types.A.fields]\nz = { n = 1, type = \"string?\" }\n",
            "messages.h7.svc.t.A",
            "`x` has a type but no number",
        ),
        (
            "[messages.\"h7.svc.t.Foo\"]\n[enums.\"h7.svc.t.Foo\"]\n",
            "",
            "messages.h7.svc.t.Foo",
            "both a message and an enum",
        ),
    ];
    for (text, schema, path, phrase) in rows {
        let bad = lock::parse("fields.lock", text).unwrap();
        let d = lock::check(&ir_of(schema), &bad).unwrap_err();
        assert!(
            d.iter()
                .any(|x| x.file == "fields.lock" && x.path == path && x.message.contains(phrase)),
            "{phrase}: {d:#?}"
        );
        // The lock is refused before the schema is read.
        assert!(d.iter().all(|x| x.file == "fields.lock"), "{d:#?}");
    }
}

#[test]
fn only_a_missing_lock_reads_as_empty() {
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(
        lock::read(&dir.path().join("fields.lock")).unwrap(),
        Lock::default()
    );
    // A folder is not a missing file: reading it is an error, not an empty lock.
    let e = lock::read(dir.path()).unwrap_err();
    assert!(matches!(e, GenError::Io { .. }), "{e:?}");
}

/// The contract's fields on messages that were already locked (spec
/// contract 5.2), as `(message, field)`.
const CONTRACT_FIELDS: &[(&str, &str)] = &[
    ("h7.svc.commands.RunRequest", "caller"),
    ("h7.svc.commands.RunReply", "reply"),
    ("h7.svc.plugin.CommandRequest", "caller"),
    ("h7.svc.plugin.CommandRequest", "request"),
    ("h7.svc.plugin.CommandReply", "reply"),
    ("h7.svc.plugin.KeyRequest", "caller"),
    ("h7.svc.plugin.KeyRequest", "request"),
    ("h7.svc.plugin.KeyReply", "reply"),
    ("h7.svc.plugin.UiEventRequest", "caller"),
    ("h7.svc.gateway.ServerEvent", "intent"),
    ("h7.svc.tree.PromptNode", "form"),
    ("h7.svc.tree.PromptNode", "client"),
    ("h7.svc.tree.PromptNode", "choices_detail"),
    ("h7.svc.tree.PromptView", "form"),
    ("h7.svc.tree.PromptView", "client"),
    ("h7.svc.tree.PromptView", "choices_detail"),
    ("h7.svc.plugins.MountNode", "client"),
    ("h7.svc.plugins.MountView", "client"),
];

/// The committed lock as it was before the contract: without the
/// contract's fields and the intents service.
fn lock_before_contract(schema: &std::path::Path) -> Lock {
    let mut lock = lock::read(&schema.join("fields.lock")).unwrap();
    for (message, field) in CONTRACT_FIELDS {
        if let Some(m) = lock.messages.get_mut(*message) {
            m.live.remove(*field);
            m.types.remove(*field);
        }
    }
    lock.messages
        .retain(|k, _| !k.starts_with("h7.svc.intents."));
    lock.enums.retain(|k, _| !k.starts_with("h7.svc.intents."));
    lock
}

/// The real schema with `commands.toml` rewritten by `edit`.
fn real_schema_ir(schema: &std::path::Path, edit: impl Fn(String) -> String) -> ir::Ir {
    let files: Vec<_> = load::load_dir(schema)
        .unwrap()
        .into_iter()
        .map(|(name, file)| {
            if name != "commands.toml" {
                return (name, file);
            }
            let text = std::fs::read_to_string(schema.join(&name)).unwrap();
            load::parse_str(&name, &edit(text)).unwrap()
        })
        .collect();
    ir::lower(&files).unwrap()
}

#[test]
fn the_contract_adds_only_optional_fields() {
    let schema = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
    let before = lock_before_contract(&schema);
    let ir = real_schema_ir(&schema, |t| t);
    lock::check(&ir, &before).unwrap_or_else(|d| panic!("{d:#?}"));
    // A required caller on commands.run would break every older peer.
    let required = real_schema_ir(&schema, |t| {
        let optional = "caller = { n = 4, type = \"intents.Caller?\"";
        assert!(t.contains(optional));
        t.replace(optional, "caller = { n = 4, type = \"intents.Caller\"")
    });
    let d = lock::check(&required, &before).unwrap_err();
    assert!(
        d.iter()
            .any(|d| d.path == "calls.run.args.caller" && d.message.contains("must be optional")),
        "{d:#?}"
    );
}

/// The routes fields on messages that were already locked (routes spec
/// 6.1), as `(message, field)`.
const ROUTE_FIELDS: &[(&str, &str)] = &[
    ("h7.svc.thread.TextEvent", "origin"),
    ("h7.svc.thread.ThinkingEvent", "origin"),
    ("h7.svc.thread.ToolCallEvent", "origin"),
    ("h7.svc.thread.ToolResultEvent", "origin"),
    ("h7.svc.thread.TurnStartedEvent", "route"),
    ("h7.svc.thread.TurnStartedEvent", "purpose"),
    ("h7.svc.thread.SessionStartedEvent", "backend"),
    ("h7.svc.thread.SessionStartedEvent", "account"),
    ("h7.svc.thread.SessionStartedEvent", "resumed"),
    ("h7.svc.tree.ThreadNode", "route"),
    ("h7.svc.tree.ThreadNode", "pending_route"),
    ("h7.svc.tree.ThreadNode", "history_tokens"),
    ("h7.svc.tree.ThreadView", "route"),
    ("h7.svc.tree.ThreadView", "pending_route"),
    ("h7.svc.tree.ThreadView", "history_tokens"),
    ("h7.svc.catalog.ProviderNode", "accounts"),
    ("h7.svc.catalog.ProviderView", "accounts"),
    ("h7.svc.catalog.ProviderSetEvent", "accounts"),
    ("h7.svc.catalog.SelectionNode", "account"),
    ("h7.svc.catalog.SelectionView", "account"),
    ("h7.svc.catalog.SelectedEvent", "account"),
    ("h7.svc.catalog.SelectRequest", "account"),
    ("h7.svc.catalog.SelectRequest", "caller"),
    ("h7.svc.catalog.SelectReply", "pending"),
    ("h7.svc.catalog.SelectReply", "asked"),
];

/// The messages and enums the routes add.
const ROUTE_NEW: &[&str] = &[
    "h7.svc.thread.Route",
    "h7.svc.thread.SetRouteRequest",
    "h7.svc.thread.SetRouteReply",
    "h7.svc.thread.RouteRequestedEvent",
    "h7.svc.thread.RouteChangedEvent",
    "h7.svc.thread.ContextSummaryEvent",
    "h7.svc.thread.SeedSentEvent",
    "h7.svc.thread.ThreadRouteUnknownDetails",
    "h7.svc.thread.ThreadRouteDeniedDetails",
    "h7.svc.thread.ThreadRouteDeclinedDetails",
    "h7.svc.thread.RouteChange",
    "h7.svc.thread.TurnPurpose",
    "h7.svc.thread.SeedKind",
    "h7.svc.thread.SummaryMaker",
    "h7.svc.catalog.Account",
    "h7.svc.catalog.FollowRouteRequest",
    "h7.svc.catalog.FollowRouteReply",
];

#[test]
fn the_routes_add_only_optional_fields() {
    let schema = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
    let mut before = lock::read(&schema.join("fields.lock")).unwrap();
    for (message, field) in ROUTE_FIELDS {
        let m = before.messages.get_mut(*message).unwrap();
        assert!(m.live.remove(*field).is_some(), "{message}.{field}");
        m.types.remove(*field);
    }
    for name in ROUTE_NEW {
        let gone = before
            .messages
            .remove(*name)
            .or_else(|| before.enums.remove(*name));
        assert!(gone.is_some(), "{name}");
    }
    let ir = real_schema_ir(&schema, |t| t);
    let after = lock::check(&ir, &before).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(after, lock::read(&schema.join("fields.lock")).unwrap());
}

/// Plugin API v3 8.5: the event envelope and the Thread's `turn`.
#[test]
fn the_thread_event_adds_only_optional_fields() {
    let schema = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
    let mut before = lock::read(&schema.join("fields.lock")).unwrap();
    for message in ["h7.svc.tree.ThreadNode", "h7.svc.tree.ThreadView"] {
        let m = before.messages.get_mut(message).unwrap();
        assert!(m.live.remove("turn").is_some(), "{message}.turn");
        m.types.remove("turn");
    }
    assert!(
        before
            .messages
            .remove("h7.svc.threads.ThreadEvent")
            .is_some()
    );
    let ir = real_schema_ir(&schema, |t| t);
    let after = lock::check(&ir, &before).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(after, lock::read(&schema.join("fields.lock")).unwrap());
}

/// The `problem` field each carrier gains (error codes spec 9.2, 9.3).
const PROBLEM_FIELDS: &[&str] = &[
    "h7.svc.common.ServiceError",
    "h7.svc.gateway.Failure",
    "h7.svc.intents.Note",
    "h7.svc.intents.Reply",
    "h7.svc.notices.Notice",
    "h7.svc.notices.RaiseRequest",
    "h7.svc.plugins.PluginInfo",
    "h7.svc.plugins.PluginNode",
    "h7.svc.plugins.PluginView",
    "h7.svc.plugins.StoppedEvent",
    "h7.svc.thread.NoticeEvent",
    "h7.svc.tree.NoticeEvent",
    "h7.svc.tree.NoticeNode",
    "h7.svc.tree.NoticeView",
];

/// The messages and enums the `problems` service adds.
const PROBLEM_NEW: &[&str] = &[
    "h7.svc.problems.Problem",
    "h7.svc.problems.CodeInfo",
    "h7.svc.problems.ExplainRequest",
    "h7.svc.problems.ExplainReply",
    "h7.svc.problems.ListRequest",
    "h7.svc.problems.ListReply",
    "h7.svc.problems.ProblemsUnknownCodeDetails",
    "h7.svc.problems.ErrorClass",
    "h7.svc.problems.Severity",
    "h7.svc.problems.Fixer",
    "h7.svc.problems.Retry",
    "h7.svc.problems.Show",
];

#[test]
fn the_problems_envelope_adds_only_optional_fields() {
    let schema = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../schema");
    let mut before = lock::read(&schema.join("fields.lock")).unwrap();
    for message in PROBLEM_FIELDS {
        let m = before.messages.get_mut(*message).unwrap();
        assert!(m.live.remove("problem").is_some(), "{message}.problem");
        assert_eq!(
            m.types.remove("problem").as_deref(),
            Some("problems.Problem?"),
            "{message}.problem is optional"
        );
    }
    for name in PROBLEM_NEW {
        let gone = before
            .messages
            .remove(*name)
            .or_else(|| before.enums.remove(*name));
        assert!(gone.is_some(), "{name}");
    }
    let ir = real_schema_ir(&schema, |t| t);
    let after = lock::check(&ir, &before).unwrap_or_else(|d| panic!("{d:#?}"));
    assert_eq!(after, lock::read(&schema.join("fields.lock")).unwrap());
}
