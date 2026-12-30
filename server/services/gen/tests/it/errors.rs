#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Error codes in the schema (error codes spec 6 and 7): areas, the class
//! keys and their rules, and `errors.lock`.

use crate::common;

use h7_errors_model::{Class, ErrorDecl, Fixer, Retry, Severity, Show, rules};
use h7_services_gen::emit::rust::RustOptions;
use h7_services_gen::errlock::{self, Entry, ErrorsLock};
use h7_services_gen::generate::{self, Options};
use h7_services_gen::ir::{self, Ir};
use h7_services_gen::{GenError, build, load, validate};

/// Every problem the files have, lowered and validated, as text.
fn problems(files: &[(&str, &str)]) -> Vec<String> {
    let parsed: Vec<_> = files
        .iter()
        .map(|(n, t)| load::parse_str(n, t).unwrap())
        .collect();
    match ir::lower(&parsed) {
        Err(d) => d.iter().map(ToString::to_string).collect(),
        Ok(ir) => validate::validate(&ir)
            .iter()
            .map(ToString::to_string)
            .collect(),
    }
}

fn lowered(files: &[(&str, &str)]) -> Ir {
    let parsed: Vec<_> = files
        .iter()
        .map(|(n, t)| load::parse_str(n, t).unwrap())
        .collect();
    let ir = ir::lower(&parsed).unwrap_or_else(|d| panic!("{d:?}"));
    assert_eq!(validate::validate(&ir), vec![]);
    ir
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

const AREA: &str =
    "[area]\nname = \"demo\"\nprefix = \"demo_\"\ndoc = \"Demo codes.\"\nowner = \"server/demo\"\n";

/// The problems of `errors/demo.toml` holding the code `h7/demo_x` with
/// a title, a doc and `keys`.
fn demo(keys: &str) -> Vec<String> {
    let text = format!("{AREA}[errors.demo_x]\ntitle = \"t\"\ndoc = \"d\"\n{keys}\n");
    problems(&[("errors/demo.toml", &text)])
}

fn service(body: &str) -> String {
    format!("{}{body}", common::service_head("T", "t"))
}

/// (rule, keys, the key at fault, what the problem says). Every rule of
/// spec 6.7 a core code can break.
const RULES: &[(u8, &str, &str, &str)] = &[
    (
        1,
        "next = \"n\"\nclass = \"h7\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"",
        "fixer",
        "class `h7` needs fixer `h7`",
    ),
    (
        2,
        "next = \"n\"\nclass = \"transient\"\nseverity = \"warn\"\nfixer = \"person\"\nretry = \"no\"",
        "fixer",
        "class `transient` needs fixer `none`",
    ),
    (
        2,
        "next = \"n\"\nclass = \"transient\"\nseverity = \"warn\"\nfixer = \"none\"\nretry = \"no\"",
        "retry",
        "class `transient` needs retry `yes` or `auto`",
    ),
    (
        3,
        "class = \"info\"\nseverity = \"error\"\nfixer = \"none\"\nretry = \"no\"",
        "severity",
        "class `info` needs severity `info` or `warn`",
    ),
    (
        3,
        "class = \"info\"\nseverity = \"info\"\nfixer = \"none\"\nretry = \"yes\"",
        "retry",
        "class `info` needs retry `no`",
    ),
    (
        4,
        "next = \"n\"\nclass = \"setup\"\nseverity = \"fatal\"\nfixer = \"person\"\nretry = \"yes\"",
        "retry",
        "severity `fatal` needs retry `no`",
    ),
    (
        5,
        "class = \"plugin\"\nseverity = \"error\"\nfixer = \"author\"\nretry = \"no\"",
        "fix",
        "fixer `author` needs a `fix`",
    ),
    (
        5,
        "fix = \"f\"\nclass = \"network\"\nseverity = \"error\"\nfixer = \"author\"\nretry = \"no\"",
        "fixer",
        "fixer `author` cannot go with class `network`",
    ),
    (
        6,
        "next = \"start {nope}\"\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"",
        "next",
        "`{nope}` in `next` names no field",
    ),
    (
        6,
        "next = \"n\"\nonce = [\"nope\"]\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"",
        "once",
        "`once` names `nope`, which is not a field",
    ),
    (
        6,
        "next = \"a {b\"\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"",
        "next",
        "`next` has a `{` without `}`",
    ),
    (
        7,
        "next = \"n\"\nshow = \"log\"\nclass = \"setup\"\nseverity = \"fatal\"\nfixer = \"person\"\nretry = \"no\"",
        "show",
        "show `log` cannot go with severity `fatal`",
    ),
    (
        9,
        "next = \"n\"\nlink = \"fatal\"\nclass = \"setup\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"",
        "link",
        "`link` is only for codes of the wire, sdk and core areas",
    ),
    (
        10,
        "next = \"n\"\ncaller_fault = true\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"",
        "caller_fault",
        "`caller_fault` needs class `input` or `grant`",
    ),
];

#[test]
fn each_rule_is_refused_with_its_message() {
    for (rule, keys, key, words) in RULES {
        let p = demo(keys);
        has(&p, &format!("errors.demo_x.{key}"), words);
        has(
            &p,
            &format!("errors.demo_x.{key}"),
            &format!("(error codes rule {rule})"),
        );
    }
}

#[test]
fn a_link_needs_retry_no_even_in_its_own_areas() {
    let text = "[area]\nname = \"wire\"\nprefix = \"wire_\"\ndoc = \"d\"\nowner = \"o\"\n[errors.wire_x]\ntitle = \"t\"\ndoc = \"d\"\nnext = \"n\"\nlink = \"fatal\"\nclass = \"setup\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"yes\"\n";
    let p = problems(&[("errors/wire.toml", text)]);
    has(&p, "errors.wire_x.retry", "`link` needs retry `no`");
    assert!(
        !p.iter().any(|x| x.contains("only for codes of the wire")),
        "{p:#?}"
    );
}

/// The plugin host applies the same rules to plugin codes, which may not
/// claim what only H7 may do.
#[test]
fn a_plugin_code_cannot_speak_for_h7() {
    let fields: &[&str] = &[];
    let decl = ErrorDecl {
        code: "git-sync/no_remote",
        area: "git-sync",
        class: Class::H7,
        severity: Severity::Fatal,
        fixer: Fixer::H7,
        retry: Retry::No,
        show: Show::Message,
        caller_fault: true,
        link: Some(h7_errors_model::Link::Fatal),
        message: "",
        next: "",
        fix: "",
        fields,
        once: fields,
    };
    assert!(decl.is_plugin());
    let broken: Vec<(u8, &str)> = rules::check(&decl)
        .iter()
        .map(|b| (b.rule, b.key))
        .collect();
    for want in [
        (1, "class"),
        (8, "fixer"),
        (8, "severity"),
        (8, "caller_fault"),
        (8, "link"),
        (9, "link"),
        (10, "caller_fault"),
    ] {
        assert!(broken.contains(&want), "{want:?} not in {broken:?}");
    }
}

#[test]
fn a_sound_code_passes_every_rule() {
    let p = demo(
        "message = \"{name} stopped\"\nnext = \"start {name} again\"\nonce = [\"name\"]\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"",
    );
    assert_eq!(p, Vec::<String>::new());
}

#[test]
fn class_keys_are_words_it_knows_and_go_together() {
    has(
        &demo(
            "next = \"n\"\nclass = \"oops\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"",
        ),
        "errors.demo_x.class",
        "`oops` is not one of: input, grant, config",
    );
    has(
        &demo("next = \"n\"\nclass = \"state\""),
        "errors.demo_x",
        "the class keys go together",
    );
    has(
        &demo("next = \"n\""),
        "errors.demo_x",
        "a code needs `class`, `severity`, `fixer` and `retry`",
    );
    let untitled = "[errors.demo_x]\ndoc = \"d\"\nnext = \"n\"\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"\n";
    has(
        &problems(&[("errors/demo.toml", &format!("{AREA}{untitled}"))]),
        "errors.demo_x.title",
        "needs a `title`",
    );
}

#[test]
fn a_service_code_without_class_keys_is_refused() {
    let p = problems(&[(
        "t.toml",
        &service("[errors.t_gone]\nmessage = \"m\"\nnext = \"n\"\n"),
    )]);
    has(
        &p,
        "errors.t_gone",
        "a code needs `class`, `severity`, `fixer` and `retry`",
    );
    let ir = t_ir("[errors.t_gone]\nmessage = \"m\"\nnext = \"n\"\n");
    assert_eq!(ir.code("h7/t_gone").unwrap().area.as_deref(), Some("t"));
    assert_eq!(ir.unclassified(), 0);
}

#[test]
fn a_service_code_uses_its_typed_fields_in_every_hole() {
    let ok = service(
        "[errors.t_gone]\ntitle = \"t\"\ndoc = \"d\"\nmessage = \"no {id}\"\nnext = \"n\"\nfix = \"f\"\nonce = [\"id\"]\nfields = { id = { n = 1, type = \"string\" } }\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"\n",
    );
    assert_eq!(problems(&[("t.toml", &ok)]), Vec::<String>::new());
    let bad = service(
        "[errors.t_gone]\ntitle = \"t\"\ndoc = \"d\"\nmessage = \"m\"\nnext = \"open {name}\"\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"\n",
    );
    has(
        &problems(&[("t.toml", &bad)]),
        "errors.t_gone.next",
        "`{name}` in `next` names no field",
    );
}

#[test]
fn the_loader_reads_area_files_under_their_folder() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("t.toml"), service("")).unwrap();
    std::fs::create_dir(dir.path().join("errors")).unwrap();
    std::fs::write(dir.path().join("errors").join("t.toml"), "").unwrap();
    let files = load::load_dir(dir.path()).unwrap();
    let names: Vec<_> = files.iter().map(|(n, _)| n.as_str()).collect();
    assert_eq!(names, ["t.toml", "errors/t.toml"]);
}

#[test]
fn an_area_file_adds_its_area_and_codes() {
    let text = format!(
        "{AREA}[errors.demo_x]\ntitle = \"t\"\ndoc = \"d\"\nnext = \"n\"\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"\n"
    );
    let ir = lowered(&[("t.toml", &service("")), ("errors/demo.toml", &text)]);
    let area = ir.area("demo").unwrap();
    assert_eq!(
        (area.prefix.as_str(), area.owner.as_str(), area.service),
        ("demo_", "server/demo", false)
    );
    let e = ir.code("h7/demo_x").unwrap();
    assert_eq!(e.area.as_deref(), Some("demo"));
    assert_eq!(e.service, None);
    assert!(e.in_area_file());
    // The service emitters read `errors`, which an area's codes never join.
    assert!(ir.error("h7/demo_x").is_none());
    let t = ir.area("t").unwrap();
    assert_eq!((t.prefix.as_str(), t.service), ("t_", true));
}

#[test]
fn a_service_area_file_adds_to_the_service() {
    let codes = "[errors.t_late]\ntitle = \"t\"\ndoc = \"d\"\nnext = \"n\"\nclass = \"transient\"\nseverity = \"warn\"\nfixer = \"none\"\nretry = \"auto\"\n";
    let ir = lowered(&[("t.toml", &service("")), ("errors/t.toml", codes)]);
    let e = ir.code("h7/t_late").unwrap();
    assert_eq!(e.area.as_deref(), Some("t"));
    assert_eq!(e.service, None);
    assert_eq!(ir.areas.len(), 1);
}

#[test]
fn area_files_are_refused_when_they_do_not_fit() {
    let code = "[errors.x_y]\ntitle = \"t\"\ndoc = \"d\"\nnext = \"n\"\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"\n";
    has(
        &problems(&[("errors/nowhere.toml", code)]),
        "area",
        "`nowhere` is no service key",
    );
    has(
        &problems(&[("errors/other.toml", &format!("{AREA}{code}"))]),
        "area.name",
        "must match the file's name, errors/other.toml",
    );
    has(
        &problems(&[(
            "t.toml",
            &format!("{}{AREA}", common::service_head("T", "t")),
        )]),
        "area",
        "only a file under errors/ has [area]",
    );
    has(
        &problems(&[(
            "errors/demo.toml",
            &format!("{AREA}{}", common::service_head("D", "d")),
        )]),
        "service",
        "holds only [area] and [errors]",
    );
    has(
        &problems(&[(
            "errors/demo.toml",
            &format!("{AREA}{code}fields = {{ y = {{ n = 1, type = \"string\" }} }}\n"),
        )]),
        "errors.x_y.fields",
        "no typed fields",
    );
    has(
        &problems(&[
            ("t.toml", &service("")),
            (
                "errors/t.toml",
                &format!(
                    "[area]\nname = \"t\"\nprefix = \"t_\"\ndoc = \"d\"\nowner = \"o\"\n{code}"
                ),
            ),
        ]),
        "area.name",
        "is a service's area",
    );
    has(
        &problems(&[(
            "errors/demo.toml",
            "[area]\nname = \"demo\"\nprefix = \"Demo\"\ndoc = \"\"\nowner = \"o\"\n",
        )]),
        "area.prefix",
        "not empty or a snake_case word and `_`",
    );
}

#[test]
fn an_entry_names_only_areas_that_exist() {
    has(
        &problems(&[(
            "t.toml",
            &service("[errors.t_x]\nmessage = \"m\"\nnext = \"n\"\narea = \"nowhere\"\n"),
        )]),
        "errors.t_x.area",
        "`nowhere` is no area",
    );
    let ir = lowered(&[
        (
            "t.toml",
            &service(&classified(
                "[errors.demo_y]\nmessage = \"m\"\nnext = \"n\"\narea = \"demo\"\n",
            )),
        ),
        ("errors/demo.toml", AREA),
    ]);
    assert_eq!(ir.code("h7/demo_y").unwrap().area.as_deref(), Some("demo"));
}

#[test]
fn a_code_in_a_service_file_and_an_area_file_is_refused() {
    let classified = "title = \"t\"\ndoc = \"d\"\nnext = \"n\"\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"\n";
    let p = problems(&[
        (
            "t.toml",
            &service(&format!("[errors.t_x]\nmessage = \"m\"\n{classified}")),
        ),
        ("errors/t.toml", &format!("[errors.t_x]\n{classified}")),
    ]);
    has(&p, "errors.t_x.code", "`h7/t_x` is declared twice");
}

#[test]
fn replaces_names_only_names_that_are_gone() {
    let p = problems(&[(
        "t.toml",
        &service(
            "[errors.t_a]\nmessage = \"m\"\nnext = \"n\"\nreplaces = [\"h7/t_b\"]\n[errors.t_b]\nmessage = \"m\"\nnext = \"n\"\n[errors.t_c]\nmessage = \"m\"\nnext = \"n\"\nreplaces = [\"h7/t_old\", \"Bad\"]\n[errors.t_d]\nmessage = \"m\"\nnext = \"n\"\nreplaces = [\"h7/t_old\"]\nsince = \"soon\"\n",
        ),
    )]);
    has(&p, "errors.t_a.replaces", "`h7/t_b` is still declared");
    has(&p, "errors.t_c.replaces", "`Bad` is not h7/snake_case");
    has(
        &p,
        "errors.t_d.replaces",
        "`h7/t_old` is already replaced by `h7/t_c`",
    );
    has(&p, "errors.t_d.since", "`soon` is not semver");
}

/// The codes of the second namespace (error codes spec 5.1) are taken over
/// by `h7/` codes.
#[test]
fn replaces_takes_over_a_name_of_the_second_namespace() {
    let ir = t_ir("[errors.t_io]\nmessage = \"m\"\nnext = \"n\"\nreplaces = [\"h7::gen::io\"]\n");
    let lock = errlock::check(&ir, &ErrorsLock::new(), RELEASE).unwrap();
    assert_eq!(lock["h7::gen::io"].renamed.as_deref(), Some("h7/t_io"));
    for bad in ["h7::Gen::io", "h7::gen", "h7::gen::io::x"] {
        let p = problems(&[(
            "t.toml",
            &service(&classified(&format!(
                "[errors.t_io]\nmessage = \"m\"\nnext = \"n\"\nreplaces = [\"{bad}\"]\n"
            ))),
        )]);
        has(&p, "errors.t_io.replaces", "is not h7/snake_case");
    }
}

/// A call names any code of the `core` area without declaring it; a
/// service may not declare one again.
#[test]
fn a_call_names_core_codes_its_service_does_not_declare() {
    let core = std::fs::read_to_string(common::fixtures().join("sample/errors/core.toml")).unwrap();
    let call = service("[calls.c]\nerrors = [\"h7/busy\", \"h7/unavailable\"]\n");
    assert_eq!(
        problems(&[("t.toml", &call), ("errors/core.toml", &core)]),
        Vec::<String>::new()
    );
    has(
        &problems(&[("t.toml", &call)]),
        "calls.c.errors",
        "`h7/busy` is not declared in any schema file",
    );
    let again = service(&classified(
        "[errors.busy]\nmessage = \"m\"\nnext = \"n\"\n",
    ));
    has(
        &problems(&[("t.toml", &again), ("errors/core.toml", &core)]),
        "errors.busy.code",
        "`h7/busy` is declared twice",
    );
}

#[test]
fn the_sample_keeps_its_service_errors_apart_from_its_area_codes() {
    let ir = common::sample_ir();
    let service: Vec<&str> = ir.errors.iter().map(|e| e.code.as_str()).collect();
    assert_eq!(service, ["h7/conflict", "h7/sample_missing"]);
    let area: Vec<&str> = ir.area_errors.iter().map(|e| e.code.as_str()).collect();
    assert_eq!(
        area,
        [
            "h7/bad_argument",
            "h7/bad_request",
            "h7/busy",
            "h7/cancelled",
            "h7/demo_busy",
            "h7/demo_gone",
            "h7/denied",
            "h7/internal",
            "h7/unavailable",
            "h7/unknown_method",
        ]
    );
    assert_eq!(ir.core_errors().count(), 8);
    assert_eq!(ir.unclassified(), 0);
}

// errors.lock

const RELEASE: &str = "0.6.0";

fn live(since: &str) -> Entry {
    Entry {
        since: since.to_string(),
        ..Entry::default()
    }
}

fn lock_of(entries: &[(&str, Entry)]) -> ErrorsLock {
    entries
        .iter()
        .map(|(c, e)| (c.to_string(), e.clone()))
        .collect()
}

/// The class keys, title and doc every code needs, for tests about
/// something else.
const KEYS: &str = "title = \"t\"\ndoc = \"d\"\nclass = \"state\"\nseverity = \"error\"\nfixer = \"person\"\nretry = \"no\"\n";

/// `errors` with [`KEYS`] after each `next = "n"` line.
fn classified(errors: &str) -> String {
    errors.replace("next = \"n\"\n", &format!("next = \"n\"\n{KEYS}"))
}

fn t_ir(errors: &str) -> Ir {
    lowered(&[("t.toml", &service(&classified(errors)))])
}

#[test]
fn the_sample_errors_lock_is_current() {
    let ir = common::sample_ir();
    let path = common::fixtures().join("sample/errors.lock");
    let on_disk = errlock::read(&path).ok().flatten().unwrap_or_default();
    let fresh = errlock::check(&ir, &on_disk, RELEASE).unwrap();
    common::golden("fixtures/sample/errors.lock", &errlock::render(&fresh));
    assert_eq!(fresh, on_disk);
    assert_eq!(
        on_disk["h7/demo_lost"].renamed.as_deref(),
        Some("h7/demo_gone")
    );
}

#[test]
fn a_new_code_enters_the_lock_with_this_release() {
    let ir = t_ir("[errors.t_x]\nmessage = \"m\"\nnext = \"n\"\n");
    let next = errlock::check(&ir, &ErrorsLock::new(), RELEASE).unwrap();
    assert_eq!(next, lock_of(&[("h7/t_x", live("0.6.0"))]));
}

#[test]
fn a_code_removed_from_the_schema_fails() {
    let ir = t_ir("");
    let d = errlock::check(&ir, &lock_of(&[("h7/t_gone", live("0.6.0"))]), RELEASE).unwrap_err();
    assert_eq!(d[0].path, "h7/t_gone");
    assert!(d[0].message.contains("no file declares it"), "{}", d[0]);
    // Marked retired, it stays in the lock and passes.
    let retired = Entry {
        retired: Some("0.6.0".to_string()),
        ..live("0.5.0")
    };
    let lock = lock_of(&[("h7/t_gone", retired)]);
    assert_eq!(errlock::check(&ir, &lock, RELEASE).unwrap(), lock);
}

#[test]
fn replaces_records_the_old_name_as_renamed() {
    let ir = t_ir(
        "[errors.t_new]\nmessage = \"m\"\nnext = \"n\"\nreplaces = [\"h7/t_old\", \"h7/t_older\"]\n",
    );
    let lock = lock_of(&[("h7/t_old", live("0.5.0"))]);
    let next = errlock::check(&ir, &lock, RELEASE).unwrap();
    let renamed = |since: &str| Entry {
        since: since.to_string(),
        renamed: Some("h7/t_new".to_string()),
        alias_until: Some("0.7.0".to_string()),
        ..Entry::default()
    };
    // A locked code keeps its `since`; a name the lock never had gets this release.
    assert_eq!(next["h7/t_old"], renamed("0.5.0"));
    assert_eq!(next["h7/t_older"], renamed("0.6.0"));
    assert_eq!(next["h7/t_new"], live("0.6.0"));
    // Once recorded, it is current.
    assert_eq!(errlock::check(&ir, &next, RELEASE).unwrap(), next);
}

#[test]
fn a_renamed_or_retired_name_is_never_used_again() {
    let ir = t_ir("[errors.t_x]\nmessage = \"m\"\nnext = \"n\"\n");
    let retired = Entry {
        retired: Some("0.6.0".to_string()),
        ..live("0.5.0")
    };
    let d = errlock::check(&ir, &lock_of(&[("h7/t_x", retired)]), RELEASE).unwrap_err();
    assert!(d[0].message.contains("was retired in 0.6.0"), "{}", d[0]);
    let renamed = Entry {
        renamed: Some("h7/t_y".to_string()),
        alias_until: Some("0.7.0".to_string()),
        ..live("0.6.0")
    };
    let d = errlock::check(&ir, &lock_of(&[("h7/t_x", renamed)]), RELEASE).unwrap_err();
    assert!(
        d.iter()
            .any(|x| x.message.contains("was renamed to `h7/t_y`")),
        "{d:?}"
    );
    // A retired name is not taken over either.
    let ir = t_ir("[errors.t_y]\nmessage = \"m\"\nnext = \"n\"\nreplaces = [\"h7/t_x\"]\n");
    let retired = Entry {
        retired: Some("0.6.0".to_string()),
        ..live("0.5.0")
    };
    let d = errlock::check(&ir, &lock_of(&[("h7/t_x", retired)]), RELEASE).unwrap_err();
    assert!(
        d[0].message.contains("a retired name is not taken over"),
        "{}",
        d[0]
    );
}

#[test]
fn a_new_code_follows_its_area_prefix_and_a_locked_one_is_grandfathered() {
    let ir = t_ir("[errors.odd_name]\nmessage = \"m\"\nnext = \"n\"\n");
    let d = errlock::check(&ir, &ErrorsLock::new(), RELEASE).unwrap_err();
    assert_eq!(d[0].path, "errors.odd_name");
    assert!(d[0].message.contains("starts with `t_`"), "{}", d[0]);
    let lock = lock_of(&[("h7/odd_name", live("0.5.0"))]);
    assert_eq!(errlock::check(&ir, &lock, RELEASE).unwrap(), lock);
}

#[test]
fn the_lock_round_trips_as_toml() {
    let lock = lock_of(&[
        ("h7/a", live("0.6.0")),
        (
            "h7/b",
            Entry {
                retired: Some("0.6.0".to_string()),
                replaced_by: Some("h7/a".to_string()),
                doc: Some("0.5 API: said \"no\"\\twice.\nEnd.".to_string()),
                ..live("0.5.0")
            },
        ),
    ]);
    let text = errlock::render(&lock);
    assert!(text.starts_with(errlock::HEADER));
    assert!(
        text.contains("\"h7/a\" = { since = \"0.6.0\" }\n"),
        "{text}"
    );
    assert_eq!(errlock::parse("errors.lock", &text).unwrap(), lock);
    assert_eq!(
        errlock::read(std::path::Path::new("no/such/errors.lock")).unwrap(),
        None
    );
}

#[test]
fn releases() {
    assert_eq!(errlock::release_of("0.6.0-dev"), "0.6.0");
    assert_eq!(errlock::release_of("1.2.3"), "1.2.3");
    assert_eq!(errlock::next_minor("0.6.0"), "0.7.0");
    assert_eq!(errlock::next_minor("1.4.2"), "1.5.0");
}

#[test]
fn write_lock_writes_the_errors_lock_and_a_stale_one_fails_the_build() {
    let dir = tempfile::tempdir().unwrap();
    let schema = dir.path().to_path_buf();
    std::fs::write(
        schema.join("t.toml"),
        service(&classified("[errors.t_x]\nmessage = \"m\"\nnext = \"n\"\n")),
    )
    .unwrap();
    let o = Options {
        schema: schema.clone(),
        lock: schema.join("fields.lock"),
        out: schema.join("out"),
        write_lock: true,
        check: false,
        rust: RustOptions {
            luau: false,
            codes: false,
        },
        errors_page: None,
    };
    generate::run(&o).unwrap();
    let written = errlock::read(&schema.join("errors.lock")).unwrap().unwrap();
    assert_eq!(written["h7/t_x"], live(&errlock::release()));
    // A code the lock has not seen fails the build until --write-lock.
    std::fs::write(
        schema.join("t.toml"),
        service(&classified("[errors.t_x]\nmessage = \"m\"\nnext = \"n\"\n[errors.t_y]\nmessage = \"m\"\nnext = \"n\"\n")),
    )
    .unwrap();
    let err = build::load_checked(&schema, &o.lock).unwrap_err();
    assert!(matches!(err, GenError::Lock(_)), "{err:?}");
    assert!(
        err.to_string().contains("errors.lock is out of date"),
        "{err}"
    );
    generate::run(&o).unwrap();
    let ir = build::load_checked(&schema, &o.lock).unwrap();
    // The lock fills `since` where the schema leaves it out.
    assert_eq!(
        ir.code("h7/t_y").unwrap().since.as_deref(),
        Some(errlock::release().as_str())
    );
}

/// A schema with no errors.lock yet, and service codes without their
/// service's prefix: its first `--write-lock` grandfathers them, and still
/// writes fields.lock.
#[test]
fn the_first_write_lock_grandfathers_every_code() {
    let dir = tempfile::tempdir().unwrap();
    let schema = dir.path().to_path_buf();
    std::fs::write(
        schema.join("t.toml"),
        service(&classified(
            "[errors.odd_name]\nmessage = \"m\"\nnext = \"n\"\n",
        )),
    )
    .unwrap();
    let o = Options {
        schema: schema.clone(),
        lock: schema.join("fields.lock"),
        out: schema.join("out"),
        write_lock: true,
        check: false,
        rust: RustOptions {
            luau: false,
            codes: false,
        },
        errors_page: None,
    };
    generate::run(&o).unwrap();
    assert!(schema.join("fields.lock").exists());
    let written = errlock::read(&schema.join("errors.lock")).unwrap().unwrap();
    assert_eq!(written["h7/odd_name"], live(&errlock::release()));
    build::load_checked(&schema, &o.lock).unwrap();
    // Against the lock on disk, a new code follows the prefix rule again.
    std::fs::write(
        schema.join("t.toml"),
        service(&classified("[errors.odd_name]\nmessage = \"m\"\nnext = \"n\"\n[errors.odder]\nmessage = \"m\"\nnext = \"n\"\n")),
    )
    .unwrap();
    let err = generate::run(&o).unwrap_err();
    assert!(err.to_string().contains("starts with `t_`"), "{err}");
}

#[test]
fn raise_site_holes_are_listed_per_area() {
    // An area the table does not list gets the default holes.
    assert_eq!(ir::raise_site_fields("demo"), ir::DEFAULT_RAISE_SITE_FIELDS);
    // A backend's raise site passes the CLI's hint.
    assert_eq!(ir::raise_site_fields("backend"), ["hint"]);
    let mut areas: Vec<&str> = ir::RAISE_SITE_FIELDS.iter().map(|(a, _)| *a).collect();
    let n = areas.len();
    areas.sort_unstable();
    areas.dedup();
    assert_eq!(areas.len(), n, "an area is listed twice");
}

/// The generator writes `h7-errors`' generated files, so it depends only on
/// the model crate and builds while those files are stale or missing.
#[test]
fn the_generator_never_depends_on_h7_errors() {
    let text = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"),
    )
    .unwrap();
    let manifest: toml::Table = toml::from_str(&text).unwrap();
    let mut names = Vec::new();
    for table in ["dependencies", "dev-dependencies", "build-dependencies"] {
        if let Some(deps) = manifest.get(table).and_then(toml::Value::as_table) {
            names.extend(deps.keys().cloned());
        }
    }
    assert!(names.iter().any(|n| n == "h7-errors-model"), "{names:?}");
    assert!(!names.iter().any(|n| n == "h7-errors"), "{names:?}");
}
