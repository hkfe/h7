//! Settings, coercions and set checks.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_plugins_host::manifest::{Origin, check_set, effective_settings, parse, validate_value};

fn manifest(name: &str, version: &str, extra: &str) -> h7_plugins_host::manifest::Manifest {
    let text = format!(
        "schema = 2\nname = \"{name}\"\nversion = \"{version}\"\ndescription = \"t\"\n[h7]\napi = \"^1\"\n{extra}\n"
    );
    parse(&text, "plugin.toml").unwrap_or_else(|p| panic!("{name}: {p:?}"))
}

fn config(text: &str) -> toml::Table {
    toml::from_str(text).unwrap()
}

const SETTINGS: &str = r#"
[settings.every_s]
type = "float"
default = 4
min = 0
max = 3600
[settings.client_id]
type = "string"
optional = true
pattern = "^[0-9]*$"
[settings.words]
type = "list"
item = "string"
optional = true
[settings.count]
type = "int"
default = 6
renamed_from = "every"
"#;

#[test]
fn defaults_apply_and_optional_reads_nil() {
    let m = manifest("working", "0.1.0", SETTINGS);
    let e = effective_settings(&m, &config(""));
    assert_eq!(e.values["every_s"], Some(toml::Value::Float(4.0)));
    assert_eq!(e.values["client_id"], None);
    assert_eq!(e.values["words"], None);
    assert!(e.problems.is_empty(), "{:?}", e.problems);
}

#[test]
fn values_coerce() {
    let m = manifest("working", "0.1.0", SETTINGS);
    let e = effective_settings(
        &m,
        &config("[plugins.working]\nevery_s = 2.5\nclient_id = 123456\nwords = \"hi\"\n"),
    );
    assert_eq!(e.values["every_s"], Some(toml::Value::Float(2.5)));
    assert_eq!(
        e.values["client_id"],
        Some(toml::Value::String("123456".into()))
    );
    assert_eq!(
        e.values["words"],
        Some(toml::Value::Array(vec![toml::Value::String("hi".into())]))
    );
    let e = effective_settings(&m, &config("[plugins.working]\nevery_s = 3\n"));
    assert_eq!(e.values["every_s"], Some(toml::Value::Float(3.0)));
}

#[test]
fn an_optional_empty_string_reads_nil() {
    let m = manifest("discord", "0.1.0", SETTINGS);
    let e = effective_settings(&m, &config("[plugins.discord]\nclient_id = \"\"\n"));
    assert_eq!(e.values["client_id"], None);
}

#[test]
fn invalid_values_fall_back_with_a_problem() {
    let m = manifest("working", "0.1.0", SETTINGS);
    let e = effective_settings(
        &m,
        &config("[plugins.working]\nevery_s = 9999\nclient_id = \"abc\"\n"),
    );
    assert_eq!(e.values["every_s"], Some(toml::Value::Float(4.0)));
    assert_eq!(e.values["client_id"], None);
    let codes: Vec<&str> = e.problems.iter().map(|p| p.code.as_str()).collect();
    assert_eq!(
        codes,
        ["h7/plugin_setting_invalid", "h7/plugin_setting_invalid"]
    );
    assert_eq!(e.problems[0].key, ["plugins", "working", "every_s"]);
}

#[test]
fn unknown_keys_suggest_the_right_one() {
    let m = manifest("working", "0.1.0", SETTINGS);
    let e = effective_settings(&m, &config("[plugins.working]\nevery_ss = 2\n"));
    assert_eq!(e.problems.len(), 1);
    assert_eq!(e.problems[0].code.as_str(), "h7/plugin_setting_unknown");
    assert!(
        e.problems[0].message.contains("did you mean every_s?"),
        "{}",
        e.problems[0].message
    );
}

#[test]
fn legacy_and_renamed_keys_are_read() {
    let m = manifest("working", "0.1.0", SETTINGS);
    let e = effective_settings(&m, &config("[working]\nevery_s = 7\n"));
    assert_eq!(e.values["every_s"], Some(toml::Value::Float(7.0)));
    assert_eq!(e.problems[0].code.as_str(), "h7/plugin_setting_legacy");
    let e = effective_settings(&m, &config("[plugins.working]\nevery = 9\n"));
    assert_eq!(e.values["count"], Some(toml::Value::Integer(9)));
    assert!(e.problems.is_empty(), "{:?}", e.problems);
    // The new table wins over the legacy one.
    let e = effective_settings(
        &m,
        &config("[working]\nevery_s = 7\n[plugins.working]\nevery_s = 8\n"),
    );
    assert_eq!(e.values["every_s"], Some(toml::Value::Float(8.0)));
}

#[test]
fn every_default_checks_against_its_setting() {
    let m = manifest("working", "0.1.0", SETTINGS);
    for s in &m.settings {
        if let Some(d) = &s.default {
            assert_eq!(validate_value(s, d).as_ref(), Ok(d), "{}", s.key);
        }
    }
}

fn api() -> semver::Version {
    semver::Version::new(1, 0, 0)
}

fn h7() -> semver::Version {
    semver::Version::parse("0.3.0-dev").unwrap()
}

fn codes(check: &h7_plugins_host::manifest::SetCheck, name: &str) -> Vec<String> {
    check
        .blocked
        .get(name)
        .map(|p| p.iter().map(|p| p.code.to_string()).collect())
        .unwrap_or_default()
}

#[test]
fn dependencies_load_first() {
    let a = manifest("a", "1.0.0", "[dependencies]\nb = \"^1\"\n");
    let b = manifest(
        "b",
        "1.2.0",
        "[dependencies]\nc = { version = \"^0.1\", optional = true }\n",
    );
    let c = manifest("c", "0.1.5", "");
    let o = Origin::Home;
    let check = check_set(&[(&a, &o), (&b, &o), (&c, &o)], &api(), &h7());
    assert!(check.blocked.is_empty(), "{:?}", check.blocked);
    assert_eq!(check.order, ["c", "b", "a"]);
}

#[test]
fn missing_and_mismatched_dependencies_block_their_dependents() {
    let a = manifest("a", "1.0.0", "[dependencies]\nb = \"^2\"\n");
    let b = manifest("b", "1.0.0", "");
    let c = manifest("c", "1.0.0", "[dependencies]\na = \"*\"\n");
    let d = manifest(
        "d",
        "1.0.0",
        "[dependencies]\nnope = \"*\"\nmaybe = { version = \"*\", optional = true }\n",
    );
    let o = Origin::Home;
    let check = check_set(&[(&a, &o), (&b, &o), (&c, &o), (&d, &o)], &api(), &h7());
    assert_eq!(codes(&check, "a"), ["h7/plugin_dep_version"]);
    assert_eq!(codes(&check, "c"), ["h7/plugin_dep_blocked"]);
    assert_eq!(codes(&check, "d"), ["h7/plugin_dep_missing"]);
    assert_eq!(check.order, ["b"]);
}

#[test]
fn cycles_are_blocked() {
    let a = manifest("a", "1.0.0", "[dependencies]\nb = \"*\"\n");
    let b = manifest("b", "1.0.0", "[dependencies]\nc = \"*\"\n");
    let c = manifest("c", "1.0.0", "[dependencies]\na = \"*\"\n");
    let d = manifest("d", "1.0.0", "[dependencies]\na = \"*\"\n");
    let e = manifest("e", "1.0.0", "");
    let o = Origin::Home;
    let check = check_set(
        &[(&a, &o), (&b, &o), (&c, &o), (&d, &o), (&e, &o)],
        &api(),
        &h7(),
    );
    for n in ["a", "b", "c"] {
        assert_eq!(codes(&check, n), ["h7/plugin_dep_cycle"], "{n}");
    }
    assert_eq!(codes(&check, "d"), ["h7/plugin_dep_blocked"]);
    assert_eq!(check.order, ["e"]);
}

#[test]
fn an_optional_cycle_still_loads() {
    let a = manifest(
        "a",
        "1.0.0",
        "[dependencies]\nb = { version = \"*\", optional = true }\n",
    );
    let b = manifest(
        "b",
        "1.0.0",
        "[dependencies]\na = { version = \"*\", optional = true }\n",
    );
    let o = Origin::Home;
    let check = check_set(&[(&a, &o), (&b, &o)], &api(), &h7());
    assert!(check.blocked.is_empty());
    assert_eq!(check.order.len(), 2);
}

#[test]
fn conflicts_block_the_later_name() {
    let a = manifest(
        "a",
        "1.0.0",
        "[conflicts]\nb = { version = \"^1\", reason = \"both set the activity\" }\n",
    );
    let b = manifest("b", "1.0.0", "");
    let c = manifest("c", "1.0.0", "[conflicts]\nb = \"^2\"\n");
    let o = Origin::Home;
    let check = check_set(&[(&a, &o), (&b, &o), (&c, &o)], &api(), &h7());
    assert_eq!(codes(&check, "b"), ["h7/plugin_conflict"]);
    assert!(
        check.blocked["b"][0]
            .message
            .contains("both set the activity")
    );
    assert_eq!(check.order, ["a", "c"]);
    // Declared on the later name, the later name still loses.
    let z = manifest("z", "1.0.0", "[conflicts]\na = \"*\"\n");
    let check = check_set(&[(&a, &o), (&z, &o)], &api(), &h7());
    assert_eq!(codes(&check, "z"), ["h7/plugin_conflict"]);
}

#[test]
fn api_and_h7_versions() {
    let a = manifest("a", "1.0.0", "").clone();
    let mut b = manifest("b", "1.0.0", "");
    b.h7.api = semver::VersionReq::parse("^2").unwrap();
    let mut c = manifest("c", "1.0.0", "");
    c.h7.min = Some(semver::Version::new(0, 3, 0));
    let mut d = manifest("d", "1.0.0", "");
    d.h7.min = Some(semver::Version::new(0, 4, 0));
    let o = Origin::Home;
    let check = check_set(&[(&a, &o), (&b, &o), (&c, &o), (&d, &o)], &api(), &h7());
    assert_eq!(codes(&check, "b"), ["h7/plugin_api_mismatch"]);
    assert_eq!(codes(&check, "d"), ["h7/plugin_needs_newer_h7"]);
    assert_eq!(check.order, ["a", "c"]);
}

#[test]
fn a_schema_4_plugin_for_another_api_blocks_only_what_requires_it() {
    // Schema 4 sets the API by its schema: this runtime (API 1) refuses it.
    let newer = parse(
        "schema = 4\nname = \"newer\"\nversion = \"2.0.0\"\ndescription = \"t\"\n",
        "plugin.toml",
    )
    .unwrap();
    let optional = manifest(
        "optional",
        "1.0.0",
        "[dependencies]\nnewer = { version = \"^1\", optional = true }\n",
    );
    let required = manifest("required", "1.0.0", "[dependencies]\nnewer = \"^1\"\n");
    let o = Origin::Home;
    let check = check_set(
        &[(&newer, &o), (&optional, &o), (&required, &o)],
        &api(),
        &h7(),
    );
    assert_eq!(codes(&check, "newer"), ["h7/plugin_api_mismatch"]);
    assert_eq!(check.blocked["newer"][0].key, ["schema"]);
    assert!(
        !check.blocked.contains_key("optional"),
        "{:?}",
        check.blocked
    );
    assert_eq!(codes(&check, "required"), ["h7/plugin_dep_blocked"]);
    assert_eq!(check.order, ["optional"]);
}

#[test]
fn a_plugin_api_2_manifest_is_refused_with_the_migrate_step() {
    // Schema 3 is plugin API 2: an API 3 runtime refuses it, and says how
    // to move it (contract spec 7.7).
    let old = parse(
        "schema = 3\nname = \"old\"\nversion = \"1.0.0\"\ndescription = \"t\"\n",
        "plugin.toml",
    )
    .unwrap();
    let check = check_set(
        &[(&old, &Origin::Home)],
        &semver::Version::new(3, 0, 0),
        &h7(),
    );
    assert_eq!(codes(&check, "old"), ["h7/plugin_api_old"]);
    let p = &check.blocked["old"][0];
    assert_eq!(p.key, ["schema"]);
    assert!(
        p.message.contains("h7-server plugin migrate"),
        "{}",
        p.message
    );
}

#[test]
fn the_later_of_two_same_names_loads() {
    let home = manifest("a", "1.0.0", "");
    let dev = manifest("a", "2.0.0", "");
    let user = manifest("u", "1.0.0", "[dependencies]\na = \"^2\"\n");
    let check = check_set(
        &[
            (&home, &Origin::Home),
            (&dev, &Origin::Dev("x".into())),
            (&user, &Origin::Home),
        ],
        &api(),
        &h7(),
    );
    assert!(check.blocked.is_empty(), "{:?}", check.blocked);
}

#[test]
fn lazy_lasting_finds_top_level_calls() {
    let code = "local M = {}\nh7.theme({})\nfunction M.x()\n  h7.theme({})\nend\nh7.key(\"idle\", f)\nh7.key(\"ctrl+b\", f)\nreturn M\n";
    let found = h7_plugins_host::manifest::lazy_lasting(code);
    assert_eq!(found.iter().map(|(l, _)| *l).collect::<Vec<_>>(), [2, 6]);
}

/// Every code the host reports about plugins is in the core registry
/// (`core_errors.toml` is gone, error codes plan E-11), by its old name
/// while the alias lasts.
#[test]
fn the_core_registry_has_every_code_used() {
    for code in [
        "manifest_invalid",
        "name_legacy",
        "api_mismatch",
        "h7_too_old",
        "dep_missing",
        "dep_version",
        "export_missing",
        "export_version",
        "dep_cycle",
        "dep_blocked",
        "conflict",
        "setting_invalid",
        "setting_unknown",
        "legacy_setting",
        "config_private",
        "config_invalid",
        "header_mismatch",
        "load_failed",
        "lazy_undeclared",
        "lazy_lasting",
        "undeclared_code",
        "stale_form",
        "txn_recovered",
        "trust_lost",
        "layout",
        "raw_colour",
        "service_undeclared",
        "service_unused",
        "scope_denied",
        "setting_getter",
        "store_undeclared",
        "store_migration",
        "binding_undeclared",
        "docs",
        "types",
        "style",
        "lint",
        "needs_migrate",
    ] {
        let spec = h7_errors::global()
            .by_text(&format!("h7/{code}"))
            .unwrap_or_else(|| panic!("h7/{code} is not in the registry"));
        assert!(!spec.title.is_empty(), "{code}");
        assert!(!spec.next.is_empty() || !spec.fix.is_empty(), "{code}");
    }
}

#[test]
fn a_required_dependency_loads_first_even_in_an_optional_cycle() {
    let a = manifest("a", "1.0.0", "[dependencies]\nb = \"*\"\n");
    let b = manifest(
        "b",
        "1.0.0",
        "[dependencies]\na = { version = \"*\", optional = true }\n",
    );
    let o = Origin::Home;
    let check = check_set(&[(&a, &o), (&b, &o)], &api(), &h7());
    assert!(check.blocked.is_empty());
    assert_eq!(check.order, ["b", "a"]);
}

#[test]
fn a_blocked_plugin_neither_wins_nor_loses_a_conflict() {
    let mut a = manifest("a", "1.0.0", "[conflicts]\nb = \"*\"\n");
    a.h7.api = semver::VersionReq::parse("^2").unwrap();
    let b = manifest("b", "1.0.0", "");
    let o = Origin::Home;
    let check = check_set(&[(&a, &o), (&b, &o)], &api(), &h7());
    assert_eq!(codes(&check, "a"), ["h7/plugin_api_mismatch"]);
    assert_eq!(codes(&check, "b"), Vec::<String>::new());
    assert_eq!(check.order, ["b"]);
    // A chain a - b - c: b loses to a, so c no longer conflicts.
    let a = manifest("a", "1.0.0", "[conflicts]\nb = \"*\"\n");
    let c = manifest("c", "1.0.0", "[conflicts]\nb = \"*\"\n");
    let check = check_set(&[(&a, &o), (&b, &o), (&c, &o)], &api(), &h7());
    assert_eq!(codes(&check, "b"), ["h7/plugin_conflict"]);
    assert_eq!(check.order, ["a", "c"]);
    // A conflict's loser takes its dependents with it.
    let d = manifest("d", "1.0.0", "[dependencies]\nb = \"*\"\n");
    let check = check_set(&[(&a, &o), (&b, &o), (&d, &o)], &api(), &h7());
    assert_eq!(codes(&check, "d"), ["h7/plugin_dep_blocked"]);
}

#[test]
fn an_optional_text_set_to_empty_reads_nil_despite_a_default() {
    let m = manifest(
        "x",
        "0.1.0",
        "[settings.base]\ntype = \"string\"\noptional = true\nmin_len = 1\ndefault = \"main\"\n",
    );
    let e = effective_settings(&m, &config("[plugins.x]\nbase = \"\"\n"));
    assert_eq!(e.values["base"], None);
    assert!(e.problems.is_empty(), "{:?}", e.problems);
    let e = effective_settings(&m, &config(""));
    assert_eq!(e.values["base"], Some(toml::Value::String("main".into())));
}

#[test]
fn secrets_are_never_read_from_config_or_repeated() {
    let m = manifest(
        "x",
        "0.1.0",
        "[permissions]\nnetwork = { hosts = [\"api.github.com\"] }\n[settings.token]\ntype = \"string\"\noptional = true\nsecret = true\npattern = \"^ghp_\"\nhosts = [\"https://api.github.com:443\"]\n",
    );
    let e = effective_settings(
        &m,
        &config(
            "[plugins.x]\ntoken = \"sentinel-secret-value\"\n[x]\ntoken = \"sentinel-secret-value\"\n",
        ),
    );
    assert_eq!(e.values["token"], None);
    assert_eq!(e.problems.len(), 1);
    assert!(!format!("{:?}", e.problems).contains("sentinel"));
}

#[test]
fn folders_need_a_manifest_or_an_entry_point() {
    let dir = tempfile::tempdir().unwrap();
    assert!(h7_plugins_host::manifest::parse_dir(&dir.path().join("missing")).is_err());
    let empty = dir.path().join("empty");
    std::fs::create_dir(&empty).unwrap();
    assert!(h7_plugins_host::manifest::parse_dir(&empty).is_err());
    let builtin = dir.path().join("builtin.luau");
    std::fs::write(&builtin, "return {}").unwrap();
    assert!(h7_plugins_host::manifest::parse_loose(&builtin).is_err());
    let hello = dir.path().join("hello.luau");
    std::fs::write(&hello, "--! permissions: model\nreturn {}").unwrap();
    assert!(
        h7_plugins_host::manifest::parse_loose(&hello)
            .unwrap()
            .permissions
            .has("model")
    );
    assert!(h7_plugins_host::manifest::parse_loose(&dir.path().join("gone.luau")).is_err());
}

#[test]
fn lazy_lasting_skips_comments() {
    assert!(
        h7_plugins_host::manifest::lazy_lasting("-- example = h7.theme({})\n--h7.theme({})\n")
            .is_empty()
    );
}

#[test]
fn a_huge_manifest_is_refused_and_a_wide_one_stays_small() {
    let huge = format!("name = \"x\"\n[x-pad]\nv = \"{}\"\n", "a".repeat(300 << 10));
    assert!(parse(&huge, "plugin.toml").is_err());
    // A long key with many items: the place index stays bounded.
    let key = "k".repeat(2000);
    let items = vec!["1"; 20_000].join(",");
    let wide = format!("name = \"x\"\n[x-pad]\n{key} = [{items}]\n");
    assert!(parse(&wide, "plugin.toml").is_ok());
}

#[test]
fn diagnostics_escape_control_characters() {
    let text = "schema = 2\nname = \"x\"\nversion = \"0.1.0\"\ndescription = \"d\"\n\"bad\\nkey\\u001b[2J\" = 1\n[h7]\napi = \"^1\"\n";
    let problems = parse(text, "plugin.toml").unwrap_err();
    let shown = problems[0].to_string();
    assert!(
        !shown.contains('\n') && !shown.contains('\u{1b}'),
        "{shown}"
    );
}

#[test]
fn a_schema_2_plugin_can_ask_for_every_permission_the_api_checks() {
    // `h7.history` needs `history`: a schema-2 plugin declares it here,
    // its `--!` line no longer counts.
    let m = manifest(
        "usage",
        "1.0.0",
        "[permissions]\nhistory = \"reads token counts from your chats\"",
    );
    assert!(m.permissions.has("history"));
    assert_eq!(
        m.permissions.why("history"),
        Some("reads token counts from your chats")
    );
    let m = manifest(
        "notifications",
        "1.0.0",
        "[permissions]\nnotify = \"tells you when a thread needs you\"",
    );
    assert!(m.permissions.has("notify"));
}

/// The problems of a schema-4 manifest with one `[errors.x]` table.
fn error_problems(keys: &str) -> Vec<String> {
    let text = format!(
        "schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"t\"\n[errors.x]\n{keys}"
    );
    match parse(&text, "plugin.toml") {
        Ok(_) => Vec::new(),
        Err(problems) => problems.iter().map(ToString::to_string).collect(),
    }
}

const SOUND: &str = "title = \"X\"\nmessage = \"{folder} broke\"\nnext = \"n\"\n\
                     class = \"input\"\nseverity = \"warn\"\nfixer = \"person\"\nfields = [\"folder\"]\n";

#[test]
fn a_plugin_api_3_code_passes_the_rules() {
    assert_eq!(error_problems(SOUND), Vec::<String>::new());
    let refused = |keys: &str, why: &str| {
        let problems = error_problems(keys);
        assert!(
            problems
                .iter()
                .any(|p| p.contains("h7/manifest_invalid") && p.contains(why)),
            "{keys}: {problems:?}"
        );
    };
    // Rule 1: `h7` is for bugs in H7.
    refused(
        &SOUND.replace("\"input\"", "\"h7\""),
        "a plugin code cannot be class `h7`",
    );
    // Rule 8: only H7 may end a session or the process.
    refused(
        &SOUND.replace("\"warn\"", "\"fatal\""),
        "a plugin code cannot be `fatal`",
    );
    refused(
        &format!("{SOUND}caller_fault = true\n"),
        "cannot set `caller_fault`",
    );
    refused(&format!("{SOUND}link = \"fatal\"\n"), "cannot set `link`");
    // Rule 6: every hole is a field.
    refused(
        &SOUND.replace("fields = [\"folder\"]\n", ""),
        "`{folder}` in `message` names no field",
    );
    // The keys API 3 requires, and API 2's that it replaced.
    refused(
        &SOUND.replace("class = \"input\"\n", ""),
        "class is required",
    );
    refused(&SOUND.replace("title = \"X\"\n", ""), "title is required");
    refused(
        &format!("{SOUND}level = \"warn\"\n"),
        "writes severity instead of level",
    );
    refused(
        &SOUND.replace("\"input\"", "\"oops\""),
        "class \"oops\" is not one of input",
    );
    // The author fixes it by default, so it needs a fix.
    refused(
        &SOUND.replace("fixer = \"person\"\n", ""),
        "fixer `author` needs a `fix`",
    );
}

#[test]
fn a_problem_is_at_its_codes_key_path() {
    let text = "schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"t\"\n\
                [errors.x]\ntitle = \"X\"\nmessage = \"m\"\nclass = \"h7\"\nseverity = \"warn\"\n\
                fixer = \"h7\"\n";
    let problems = parse(text, "plugin.toml").unwrap_err();
    assert!(
        problems.iter().any(|p| p.key == ["errors", "x", "class"]),
        "{problems:?}"
    );
    assert!(
        problems.iter().any(|p| p.key == ["errors", "x", "fixer"]),
        "{problems:?}"
    );
}
