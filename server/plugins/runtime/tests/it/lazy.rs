//! Lazy loading by trigger (design spec 7.3): each kind of `[load] on`
//! trigger loads a waiting plugin once; eager plugins load at start;
//! a forced scope makes it eager; with no `[load] on` the triggers come
//! from its commands, keys and tools (plugin API v3 12); a plugin with no
//! trigger is a library that `Plugins:Get` loads; lasting calls are
//! refused while a lazy plugin loads (`h7/lazy_lasting`).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;

use h7_plugins_runtime::rt::lazy::{
    Cause, Eager, FOLD_CASE, Happening, LASTING, LASTING_BARS, Lazy, Load, Trigger, derived,
    is_lasting, plan, repo_root,
};

fn lazy(on: &[&str]) -> Load {
    plan("p", on, false, None).unwrap()
}

/// A registry with one waiting plugin `p` loaded by `on`.
fn one(on: &str) -> Lazy {
    let mut lazy_ = Lazy::default();
    lazy_.add("p", lazy(&[on]));
    assert!(lazy_.start().is_empty());
    lazy_
}

/// `p` loads on `happening` and only once; `other` does not load it.
fn loads_once(on: &str, happening: Happening<'_>, other: Happening<'_>) {
    let mut l = one(on);
    assert_eq!(l.fire(&other), Vec::<String>::new(), "{on}");
    assert_eq!(l.fire(&happening), ["p"], "{on}");
    assert_eq!(
        l.cause("p"),
        Some(&Cause::Trigger(Trigger::parse(on).unwrap()))
    );
    assert!(l.is_loading("p"));
    assert_eq!(l.fire(&happening), Vec::<String>::new(), "{on} twice");
    l.done("p");
    assert!(l.is_loaded("p"));
    assert_eq!(l.fire(&happening), Vec::<String>::new(), "{on} after load");
}

#[test]
fn a_command_trigger_loads_on_its_command() {
    loads_once(
        "command:wt",
        Happening::Command("wt"),
        Happening::Command("w"),
    );
}

#[test]
fn a_key_trigger_loads_on_its_action() {
    loads_once(
        "key:p.threads",
        Happening::Key("p.threads"),
        Happening::Key("p.thread"),
    );
    loads_once(
        "key:p.composer.send",
        Happening::Key("p.composer.send"),
        Happening::Key("p.composer.sen"),
    );
}

#[test]
fn a_key_trigger_loads_only_on_its_own_plugins_action() {
    let mut l = Lazy::default();
    for name in ["a", "agent", "agents"] {
        let on = format!("key:{name}.threads");
        l.add(name, plan(name, &[&on], false, None).unwrap());
    }
    assert_eq!(l.fire(&Happening::Key("agents.threads")), ["agents"]);
    assert_eq!(l.waiting().collect::<Vec<_>>(), ["a", "agent"]);
}

#[test]
fn a_key_trigger_naming_another_plugins_action_is_refused() {
    for bad in [
        "key:threads",
        "key:agents.threads",
        "key:pp.threads",
        "key:p.",
        "key:p",
    ] {
        let err = plan("p", &[bad], false, None).unwrap_err().to_string();
        assert!(
            err.contains(bad) && err.contains("key:p.<name>"),
            "{bad}: {err}"
        );
    }
    // Trigger::parse alone has no owner, so it still reads them.
    assert!(Trigger::parse("key:agents.threads").is_ok());
}

#[test]
fn an_event_trigger_loads_on_its_signal() {
    loads_once(
        "event:Sessions.TurnEnded",
        Happening::Event("Sessions.TurnEnded"),
        Happening::Event("Sessions.TurnStarted"),
    );
}

#[test]
fn a_file_trigger_loads_when_a_folder_with_it_at_the_root_opens() {
    let yes = tempfile::tempdir().unwrap();
    fs::write(yes.path().join("Cargo.toml"), "").unwrap();
    let no = tempfile::tempdir().unwrap();
    fs::create_dir_all(no.path().join("sub")).unwrap();
    fs::write(no.path().join("sub").join("Cargo.toml"), "").unwrap();
    loads_once(
        "file:Cargo.toml",
        Happening::Opened(yes.path()),
        Happening::Opened(no.path()),
    );
    loads_once(
        "file:*.toml",
        Happening::Opened(yes.path()),
        Happening::Opened(no.path()),
    );
}

#[test]
fn a_file_trigger_also_looks_at_the_root_of_the_repo() {
    // A thread opens in repo/crates/app; Cargo.toml is at the repo root.
    let repo = tempfile::tempdir().unwrap();
    fs::create_dir(repo.path().join(".git")).unwrap();
    fs::write(repo.path().join("Cargo.toml"), "").unwrap();
    let app = repo.path().join("crates").join("app");
    fs::create_dir_all(&app).unwrap();
    assert_eq!(repo_root(&app).as_deref(), Some(repo.path()));
    let outside = tempfile::tempdir().unwrap();
    loads_once(
        "file:Cargo.toml",
        Happening::Opened(&app),
        Happening::Opened(outside.path()),
    );
    // A worktree's .git is a file.
    let worktree = tempfile::tempdir().unwrap();
    fs::write(worktree.path().join(".git"), "gitdir: elsewhere").unwrap();
    fs::write(worktree.path().join("go.mod"), "").unwrap();
    let sub = worktree.path().join("cmd");
    fs::create_dir(&sub).unwrap();
    let mut l = one("file:go.mod");
    assert_eq!(l.fire(&Happening::Opened(&sub)), ["p"]);
}

#[test]
fn file_triggers_follow_one_case_rule_literal_or_glob() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Cargo.toml"), "").unwrap();
    for on in ["file:cargo.toml", "file:*.TOML", "file:CARGO.tom?"] {
        let mut l = one(on);
        let loaded = !l.fire(&Happening::Opened(dir.path())).is_empty();
        assert_eq!(loaded, FOLD_CASE, "{on}");
    }
    let mut l = one("folder:**/h7*");
    let loaded = !l
        .fire(&Happening::Opened(Path::new("/Users/me/H7")))
        .is_empty();
    assert_eq!(loaded, FOLD_CASE);
}

#[test]
fn a_failed_load_is_failed_not_loading() {
    let mut l = one("command:x");
    l.add("lib", lazy(&[]));
    assert_eq!(l.fire(&Happening::Command("x")), ["p"]);
    assert!(l.get("lib", "p"));
    for name in ["p", "lib"] {
        l.fail(name, "init threw: boom");
        assert!(!l.is_loading(name) && !l.is_loaded(name), "{name}");
        assert_eq!(l.failure(name), Some("init threw: boom"));
        // Lasting calls are no longer refused as if it were loading.
        l.lasting(name, "Theme:Register", None).unwrap();
    }
    assert_eq!(
        l.cause("p"),
        Some(&Cause::Trigger(Trigger::Command("x".into())))
    );
    assert_eq!(l.cause("lib"), Some(&Cause::Get { by: "p".into() }));
    // It does not load again, by trigger or by `Plugins:Get`.
    assert!(l.fire(&Happening::Command("x")).is_empty());
    assert!(!l.get("lib", "p"));
    assert_eq!(l.waiting().count(), 0);
    // `done` after a failure changes nothing; `fail` on a loaded or
    // unknown plugin changes nothing.
    l.done("p");
    assert_eq!(l.failure("p"), Some("init threw: boom"));
    let mut ok = one("command:y");
    ok.fire(&Happening::Command("y"));
    ok.done("p");
    ok.fail("p", "late");
    ok.fail("nobody", "x");
    assert!(ok.is_loaded("p") && ok.failure("p").is_none());
}

#[test]
fn a_folder_trigger_loads_when_a_matching_folder_opens() {
    loads_once(
        "folder:**/h7*",
        Happening::Opened(Path::new("/home/me/work/h7-ui")),
        Happening::Opened(Path::new("/home/me/work/other")),
    );
    loads_once(
        "folder:**/h7*",
        Happening::Opened(Path::new(r"C:\Users\me\h7")),
        Happening::Opened(Path::new(r"C:\Users\h7me\x")),
    );
    // No slash: the folder's own name.
    loads_once(
        "folder:h7?",
        Happening::Opened(Path::new("/a/h7x")),
        Happening::Opened(Path::new("/h7x/a")),
    );
    // A trailing separator on the glob is dropped, as on the folder.
    loads_once(
        "folder:**/h7/",
        Happening::Opened(Path::new("/home/me/h7/")),
        Happening::Opened(Path::new("/home/me/h7x")),
    );
    loads_once(
        r"folder:**\h7\",
        Happening::Opened(Path::new(r"C:\Users\me\h7")),
        Happening::Opened(Path::new(r"C:\Users\me\h8")),
    );
    // `*` stays inside one part, `**` crosses parts.
    loads_once(
        "folder:/src/*/app",
        Happening::Opened(Path::new("/src/one/app")),
        Happening::Opened(Path::new("/src/one/two/app")),
    );
}

#[test]
fn a_row_trigger_loads_on_its_row_kind() {
    loads_once(
        "row:tool:agent",
        Happening::Row("tool:agent"),
        Happening::Row("tool:bash"),
    );
}

#[test]
fn a_tool_trigger_loads_on_its_first_call() {
    loads_once(
        "tool:status",
        Happening::Tool {
            plugin: "p",
            tool: "status",
        },
        Happening::Tool {
            plugin: "p",
            tool: "stat",
        },
    );
}

#[test]
fn a_tool_trigger_loads_only_on_its_own_plugins_tool() {
    let mut l = Lazy::default();
    l.add("a", lazy(&["tool:status"]));
    l.add("b", lazy(&["tool:status"]));
    let called = |plugin| Happening::Tool {
        plugin,
        tool: "status",
    };
    assert!(l.fire(&called("c")).is_empty());
    assert_eq!(l.fire(&called("b")), ["b"]);
    assert_eq!(l.waiting().collect::<Vec<_>>(), ["a"]);
    assert_eq!(l.fire(&called("a")), ["a"]);
}

#[test]
fn a_kind_matches_only_its_own_happening() {
    let mut l = one("command:x");
    assert!(l.fire(&Happening::Key("x")).is_empty());
    assert!(
        l.fire(&Happening::Tool {
            plugin: "p",
            tool: "x"
        })
        .is_empty()
    );
    assert!(l.fire(&Happening::Event("x")).is_empty());
    assert!(l.fire(&Happening::Row("x")).is_empty());
    assert_eq!(l.fire(&Happening::Command("x")), ["p"]);
}

#[test]
fn any_one_of_several_triggers_loads_and_the_first_is_recorded() {
    let mut l = Lazy::default();
    l.add("p", lazy(&["command:a", "tool:b"]));
    assert_eq!(
        l.fire(&Happening::Tool {
            plugin: "p",
            tool: "b"
        }),
        ["p"]
    );
    assert_eq!(
        l.cause("p"),
        Some(&Cause::Trigger(Trigger::Tool("b".into())))
    );
    assert!(l.fire(&Happening::Command("a")).is_empty());
}

#[test]
fn one_happening_loads_every_plugin_it_triggers() {
    let mut l = Lazy::default();
    l.add("b", lazy(&["command:x"]));
    l.add("a", lazy(&["command:x"]));
    l.add("c", lazy(&["command:y"]));
    assert_eq!(l.fire(&Happening::Command("x")), ["a", "b"]);
    assert_eq!(l.waiting().collect::<Vec<_>>(), ["c"]);
}

#[test]
fn eager_plugins_load_at_start_and_lazy_ones_wait() {
    let mut l = Lazy::default();
    l.add("e", plan("p", &[], true, None).unwrap());
    l.add("z", lazy(&["command:z"]));
    assert_eq!(l.waiting().collect::<Vec<_>>(), ["e", "z"]);
    assert_eq!(l.start(), ["e"]);
    assert_eq!(l.cause("e"), Some(&Cause::Start));
    assert_eq!(l.start(), Vec::<String>::new());
    assert_eq!(l.waiting().collect::<Vec<_>>(), ["z"]);
}

#[test]
fn eager_wins_over_triggers() {
    assert_eq!(
        plan("p", &["command:x"], true, None).unwrap(),
        Load::Eager(Eager::Declared)
    );
}

#[test]
fn a_forced_scope_makes_it_eager() {
    let load = plan("p", &["command:x"], false, Some(("Approvals", "narrow"))).unwrap();
    assert_eq!(
        load,
        Load::Eager(Eager::Forced {
            service: "Approvals",
            scope: "narrow"
        })
    );
    // Library too: a narrower is never missed.
    assert_eq!(
        plan("p", &[], false, Some(("Approvals", "narrow"))).unwrap(),
        load
    );
    let mut l = Lazy::default();
    l.add("p", load);
    assert_eq!(l.start(), ["p"]);
}

#[test]
fn no_forced_scope_keeps_it_lazy() {
    assert_eq!(
        plan("p", &["command:x"], false, None).unwrap(),
        Load::Lazy(vec![Trigger::Command("x".into())])
    );
}

#[test]
fn a_plugin_with_no_trigger_is_a_library_that_get_loads() {
    let mut l = Lazy::default();
    l.add("lib", lazy(&[]));
    assert_eq!(lazy(&[]), Load::Library);
    assert!(l.start().is_empty());
    assert!(l.fire(&Happening::Command("lib")).is_empty());
    assert!(l.get("lib", "user"));
    assert_eq!(l.cause("lib"), Some(&Cause::Get { by: "user".into() }));
    assert!(!l.get("lib", "user"), "already loading");
    l.done("lib");
    assert!(!l.get("lib", "other"), "already loaded");
    assert!(!l.get("nobody", "user"), "unknown");
}

#[test]
fn with_no_load_on_the_commands_keys_and_tools_are_the_triggers() {
    let on = derived(
        "p",
        ["wt", "usage"],
        ["jump"],
        ["status"],
        ["refresh"],
        ["tickets"],
    );
    assert_eq!(
        on,
        [
            "command:wt",
            "command:usage",
            "key:p.jump",
            "tool:status",
            "schedule:refresh",
            "context:tickets"
        ]
    );
    let on: Vec<&str> = on.iter().map(String::as_str).collect();
    assert_eq!(
        lazy(&on),
        Load::Lazy(vec![
            Trigger::Command("wt".into()),
            Trigger::Command("usage".into()),
            Trigger::Key("p.jump".into()),
            Trigger::Tool("status".into()),
            Trigger::Schedule("refresh".into()),
            Trigger::Context("tickets".into()),
        ])
    );
    let mut l = Lazy::default();
    l.add("p", lazy(&on));
    assert_eq!(l.fire(&Happening::Key("p.jump")), ["p"]);
    assert_eq!(
        l.cause("p"),
        Some(&Cause::Trigger(Trigger::Key("p.jump".into())))
    );
    // A plugin that declares none of them stays a library.
    let none = derived("p", [], [], [], [], []);
    assert!(none.is_empty());
    assert_eq!(lazy(&[]), Load::Library);
    // A forced scope still wins over derived triggers.
    assert_eq!(
        plan("p", &on, false, Some(("hooks", "check"))).unwrap(),
        Load::Eager(Eager::Forced {
            service: "hooks",
            scope: "check"
        })
    );
}

#[test]
fn get_also_loads_a_waiting_lazy_plugin() {
    let mut l = one("command:x");
    assert!(l.get("p", "q"));
    assert!(l.fire(&Happening::Command("x")).is_empty());
}

#[test]
fn bad_triggers_are_refused_at_the_word_that_is_wrong() {
    for (bad, says) in [
        ("wt", "kind:value"),
        ("command:", "empty"),
        ("cmd:wt", "cmd"),
        ("file:src/Cargo.toml", "one level"),
        ("file:..", "one level"),
        ("file:C:Cargo.toml", "one level"),
        ("folder:../x", ".."),
        ("command:/wt", "without its /"),
        ("folder:/", "needs a name"),
        (r"folder:\\", "needs a name"),
    ] {
        let err = Trigger::parse(bad).unwrap_err().to_string();
        assert!(err.contains(says), "{bad}: {err}");
        let err = plan("p", &[bad], false, None).unwrap_err().to_string();
        assert!(err.contains(bad), "{bad}: {err}");
    }
}

#[test]
fn triggers_print_as_written() {
    for on in [
        "command:wt",
        "key:agents.threads",
        "event:Sessions.TurnEnded",
        "file:Cargo.toml",
        "folder:**/h7*",
        "row:tool:agent",
        "tool:status",
    ] {
        assert_eq!(Trigger::parse(on).unwrap().to_string(), on);
    }
}

#[test]
fn lasting_calls_are_refused_while_a_lazy_plugin_loads() {
    let mut l = Lazy::default();
    l.add("lazy", lazy(&["command:x"]));
    l.add("eager", plan("p", &[], true, None).unwrap());
    l.add("lib", lazy(&[]));
    l.start();
    for call in LASTING {
        assert!(is_lasting(call, Some("top")));
        // Eager: fine while it loads.
        l.lasting("eager", call, Some("top")).unwrap();
    }
    l.fire(&Happening::Command("x"));
    l.get("lib", "lazy");
    for name in ["lazy", "lib"] {
        let err = (l.lasting(name, "Theme:Register", None))
            .unwrap_err()
            .to_string();
        assert!(err.contains("h7/lazy_lasting"), "{err}");
        assert!(
            err.contains(name) && err.contains("Theme:Register"),
            "{err}"
        );
        assert!(err.contains("eager = true"), "{err}");
    }
    // Not lasting: always fine.
    assert!(!is_lasting("UI:Notice", None));
    l.lasting("lazy", "UI:Notice", None).unwrap();
    // After the load the rule no longer applies.
    l.done("lazy");
    l.lasting("lazy", "Theme:Register", None).unwrap();
}

#[test]
fn only_top_and_status_segments_are_lasting() {
    assert_eq!(LASTING_BARS, ["top", "status"]);
    let mut l = Lazy::default();
    l.add("lazy", lazy(&["command:x"]));
    l.fire(&Happening::Command("x"));
    for bar in ["top", "status"] {
        let err = l.lasting("lazy", "UI:Segment", Some(bar)).unwrap_err();
        assert!(err.to_string().contains("h7/lazy_lasting"), "{bar}: {err}");
    }
    for bar in ["composer.left", "composer.right", "winbar"] {
        assert!(!is_lasting("UI:Segment", Some(bar)), "{bar}");
        l.lasting("lazy", "UI:Segment", Some(bar)).unwrap();
    }
}

#[test]
fn the_lasting_list_is_the_specs() {
    let mut list = LASTING.to_vec();
    list.sort_unstable();
    assert_eq!(
        list,
        [
            "Input:Idle",
            "Theme:Register",
            "Theme:SetMotion",
            "Theme:Use",
            "UI:Segment",
            "UI:SetWorkingWords",
        ]
    );
}

#[test]
fn a_job_coming_due_loads_only_its_own_plugin() {
    let mut l = Lazy::default();
    l.add("a", lazy(&["schedule:refresh"]));
    l.add("b", lazy(&["schedule:refresh"]));
    let due = |plugin| Happening::Schedule {
        plugin,
        job: "refresh",
    };
    assert_eq!(l.fire(&due("b")), ["b"]);
    assert_eq!(
        l.cause("b"),
        Some(&Cause::Trigger(Trigger::Schedule("refresh".into())))
    );
    assert!(l.fire(&due("b")).is_empty(), "already loading");
    assert!(
        l.fire(&Happening::Schedule {
            plugin: "a",
            job: "other"
        })
        .is_empty()
    );
    assert_eq!(
        Cause::Trigger(Trigger::Schedule("refresh".into())).to_string(),
        "schedule:refresh"
    );
}

#[test]
fn a_context_source_searched_loads_only_its_own_plugin() {
    let mut l = Lazy::default();
    l.add("a", lazy(&["context:tickets"]));
    l.add("b", lazy(&["context:tickets"]));
    let asked = |plugin| Happening::Context {
        plugin,
        source: "tickets",
    };
    assert_eq!(l.fire(&asked("b")), ["b"]);
    assert_eq!(
        l.cause("b"),
        Some(&Cause::Trigger(Trigger::Context("tickets".into())))
    );
    assert!(
        l.fire(&Happening::Context {
            plugin: "a",
            source: "docs"
        })
        .is_empty()
    );
    assert_eq!(
        Trigger::parse("context:tickets"),
        Ok(Trigger::Context("tickets".into()))
    );
    assert_eq!(
        Cause::Trigger(Trigger::Context("tickets".into())).to_string(),
        "context:tickets"
    );
}
