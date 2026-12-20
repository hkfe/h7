//! `h7.approvals.on_request`: plugin hooks that can only narrow an
//! approval. A deny names the plugin, an answer of allow is only a pass, a
//! hook that overruns or errors is missing (so the user is asked), and a
//! hook lost when its plugin was turned off keeps every request asking
//! until the plugin is disabled or loads again.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use h7_core::Rule;
use h7_core::gate::{Eligible, GateRequest, Narrow, Offer, RuleScope, Verdicts};
use h7_lua::{Budgets, FaultBook, Log, Scripts, Setup, UiPiece};
use serde_json::json;

fn budgets() -> Budgets {
    Budgets {
        load: Duration::from_millis(200),
        event: Duration::from_millis(50),
        key: Duration::from_millis(50),
        call: Duration::from_millis(50),
        quiet: Duration::from_millis(0),
    }
}

fn setup(dir: &Path, faults: &FaultBook) -> Setup {
    Setup {
        dirs: vec![dir.to_path_buf()],
        budgets: budgets(),
        faults: Some(faults.clone()),
        ..Setup::default()
    }
}

fn request(command: &str) -> GateRequest {
    let rule = Rule::Command {
        tool: "Bash".into(),
        words: vec!["git".into(), "push".into()],
    };
    GateRequest {
        session_id: "s1-1".into(),
        request_id: "r1".into(),
        generation: 1,
        tool: "Bash".into(),
        input: json!({ "command": command }),
        cwd: PathBuf::from("."),
        agent_id: None,
        mode: "default".into(),
        eligible: vec![Eligible {
            rule: rule.clone(),
            scope: RuleScope::Session,
            label: "git push".into(),
        }],
        offer: Some(Offer {
            rule,
            label: "git push".into(),
            scopes: vec![RuleScope::Session],
        }),
    }
}

fn ask(scripts: &mut Scripts, command: &str) -> Verdicts {
    let mut verdicts = Verdicts::default();
    let until = Instant::now() + Duration::from_millis(250);
    scripts.approvals(&request(command), None, until, &mut verdicts);
    verdicts
}

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn a_deny_names_the_plugin_and_its_reason() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("guard.luau"),
        r#"h7.approvals.on_request(function(req)
             if req.tool == "Bash" and req.input.command:match("^git push") then
               return { verdict = "deny", reason = "no pushes from here" }
             end
             return nil
           end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load_with(setup(dir.path(), &FaultBook::new()));
    assert_eq!(scripts.guards(), (1, vec![]));
    let v = ask(&mut scripts, "git push origin");
    assert_eq!(
        v.answers,
        vec![(
            "guard".to_string(),
            Narrow::Deny {
                reason: "no pushes from here".into()
            },
            Default::default()
        )]
    );
    let v = ask(&mut scripts, "git status");
    assert_eq!(v.answers[0].1, Narrow::Pass);
    assert!(v.missing.is_empty() && v.lost.is_empty());
}

#[test]
fn the_hook_sees_the_request_read_only() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("peek.luau"),
        r#"h7.approvals.on_request(function(req)
             local seen = req.request_id == "r1" and req.session_id == "s1-1"
               and req.eligible[1].label == "git push" and req.eligible[1].scope == "session"
               and req.offer.scopes[1] == "session" and req.input.command == "git push"
             if not seen then return { verdict = "deny", reason = "wrong request" } end
             if pcall(function() req.tool = "Read" end) then
               return { verdict = "deny", reason = "writable" }
             end
             return { verdict = "ask" }
           end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load_with(setup(dir.path(), &FaultBook::new()));
    let v = ask(&mut scripts, "git push");
    assert_eq!(v.answers[0].1, Narrow::Ask, "{v:?}");
}

#[test]
fn an_answer_of_allow_is_only_a_pass_and_is_logged() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("eager.luau"),
        r#"h7.approvals.on_request(function() return { verdict = "allow" } end)"#,
    )
    .unwrap();
    let logged = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::clone(&logged);
    let log: Log = Arc::new(move |line| sink.lock().unwrap().push(line));
    let mut scripts = Scripts::load_with(Setup {
        log: Some(log),
        ..setup(dir.path(), &FaultBook::new())
    });
    let v = ask(&mut scripts, "git push");
    assert_eq!(v.answers[0].1, Narrow::Pass);
    let logged = logged.lock().unwrap();
    assert!(
        logged
            .iter()
            .any(|l| l.contains("eager") && l.contains("allow"))
    );
}

#[test]
fn offer_choices_suppress_or_limit_scopes() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("a.luau"),
        r#"h7.approvals.on_request(function() return { verdict = "ask", offer = false } end)"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("b.luau"),
        r#"h7.approvals.on_request(function() return { offer = { scopes = { "session" } } } end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load_with(setup(dir.path(), &FaultBook::new()));
    let v = ask(&mut scripts, "ls");
    assert_eq!(v.answers.len(), 2);
    let (_, narrow, choice) = &v.answers[0];
    assert_eq!((narrow, choice.suppress), (&Narrow::Ask, true));
    let (_, narrow, choice) = &v.answers[1];
    assert_eq!(narrow, &Narrow::Pass);
    assert_eq!(choice.scopes, Some(vec![RuleScope::Session]));
}

#[test]
fn a_bad_answer_or_an_error_is_missing() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("odd.luau"),
        r#"h7.approvals.on_request(function() return { verdict = "maybe" } end)"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("broken.luau"),
        r#"h7.approvals.on_request(function() error("boom") end)"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("wordy.luau"),
        r#"h7.approvals.on_request(function() return "deny" end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load_with(setup(dir.path(), &FaultBook::new()));
    let mut v = ask(&mut scripts, "ls");
    v.missing.sort();
    assert_eq!(v.missing, vec!["broken", "odd", "wordy"]);
    assert!(v.answers.is_empty());
}

#[test]
fn one_hook_per_plugin_the_last_registered() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("twice.luau"),
        r#"h7.approvals.on_request(function() return { verdict = "deny", reason = "first" } end)
           h7.approvals.on_request(function() return { verdict = "ask" } end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load_with(setup(dir.path(), &FaultBook::new()));
    assert_eq!(scripts.guards().0, 1);
    assert_eq!(ask(&mut scripts, "ls").answers[0].1, Narrow::Ask);
}

#[test]
fn an_overrun_is_missing_and_a_guard_turned_off_stays_lost_until_disabled() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("slow.luau"),
        r#"h7.approvals.on_request(function() while true do end end)"#,
    )
    .unwrap();
    let faults = FaultBook::new();
    let mut scripts = Scripts::load_with(setup(dir.path(), &faults));
    let begun = Instant::now();
    let v = ask(&mut scripts, "ls");
    assert!(begun.elapsed() < Duration::from_secs(1));
    assert_eq!(v.missing, vec!["slow".to_string()]);
    // Three overruns turn it off: its hook is lost, and the user is told.
    ask(&mut scripts, "ls");
    ask(&mut scripts, "ls");
    let told = notices(&mut scripts);
    assert!(
        told.iter()
            .any(|n| n.contains("approvals guard slow stopped")
                && n.contains("E_APPROVALS_GUARD_LOST")),
        "{told:?}"
    );
    assert_eq!(scripts.guards(), (0, vec!["slow".to_string()]));
    // Nothing answers now, but it is lost: the gate asks.
    let v = ask(&mut scripts, "ls");
    assert!(v.answers.is_empty() && v.missing.is_empty());
    // Another file changing reloads the runtime: still off, still lost.
    fs::write(dir.path().join("other.luau"), "return nil").unwrap();
    assert!(scripts.reload_if_changed());
    assert_eq!(scripts.guards().1, vec!["slow".to_string()]);
    // Rebuilt with it disabled (as the server does when `plugins.disabled`
    // changes): no longer lost.
    let lost = scripts.lost_guards();
    let mut rebuilt = Scripts::load_with(Setup {
        disabled: vec!["slow".into()],
        ..setup(dir.path(), &faults)
    });
    rebuilt.adopt_lost(lost.clone());
    assert_eq!(rebuilt.guards(), (0, vec![]));
    // Rebuilt without disabling it, while it is still off: still lost.
    let mut again = Scripts::load_with(setup(dir.path(), &faults));
    again.adopt_lost(lost);
    assert_eq!(again.guards(), (0, vec!["slow".to_string()]));
}

#[test]
fn a_folder_plugin_may_narrow() {
    let folder = tempfile::tempdir().unwrap();
    let scripts_dir = folder.path().join(".h7").join("scripts");
    fs::create_dir_all(&scripts_dir).unwrap();
    fs::write(
        scripts_dir.join("local.luau"),
        r#"h7.approvals.on_request(function() return { verdict = "deny", reason = "not here" } end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load_with(Setup {
        folder: Some(folder.path().to_path_buf()),
        folder_only: true,
        budgets: budgets(),
        ..Setup::default()
    });
    assert_eq!(scripts.guards().0, 1);
    let v = ask(&mut scripts, "ls");
    assert!(matches!(v.answers[0].1, Narrow::Deny { .. }));
}

/// Writes `code` to `file` with a change time `n` seconds ahead, so a
/// reload sees it changed even on a file system with coarse times.
fn rewrite(file: &Path, code: &str, n: u64) {
    fs::write(file, code).unwrap();
    let later = std::time::SystemTime::now() + Duration::from_secs(n);
    (fs::File::options().write(true).open(file).unwrap())
        .set_modified(later)
        .unwrap();
}

#[test]
fn a_guard_that_breaks_on_reload_stays_lost_until_it_loads_again() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("guard.luau");
    let guard = "h7.approvals.on_request(function() return nil end)";
    fs::write(&file, guard).unwrap();
    let mut scripts = Scripts::load_with(setup(dir.path(), &FaultBook::new()));
    assert_eq!(scripts.guards(), (1, vec![]));
    // A typo: the guard is gone, but not silently.
    rewrite(
        &file,
        "h7.approvals.on_request(function() return nil end",
        1,
    );
    assert!(scripts.reload_if_changed());
    assert_eq!(scripts.guards(), (0, vec!["guard".to_string()]));
    // One that registers, then fails: its hook is rolled back, still lost.
    rewrite(&file, &format!("{guard}\nerror('later')"), 2);
    assert!(scripts.reload_if_changed());
    assert_eq!(scripts.guards(), (0, vec!["guard".to_string()]));
    // Fixed: a guard again.
    rewrite(&file, guard, 3);
    assert!(scripts.reload_if_changed());
    assert_eq!(scripts.guards(), (1, vec![]));
}

#[test]
fn a_deny_is_final_and_later_hooks_are_not_asked() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("a_deny.luau"),
        r#"h7.approvals.on_request(function() return { verdict = "deny", reason = "no" } end)"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("b_slow.luau"),
        r#"h7.approvals.on_request(function() while true do end end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load_with(setup(dir.path(), &FaultBook::new()));
    assert_eq!(scripts.guards().0, 2);
    let v = ask(&mut scripts, "ls");
    assert_eq!(v.answers.len(), 1);
    assert!(matches!(v.answers[0].1, Narrow::Deny { .. }));
    assert!(v.missing.is_empty(), "{:?}", v.missing);
}

#[test]
fn a_plugin_cannot_replace_another_plugins_guard() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("v.luau"),
        r#"h7.approvals.on_request(function() return { verdict = "deny", reason = "v says no" } end)
           return { approvals = h7.approvals }"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("x.luau"),
        r#"local v = h7.require("v")
           v.approvals.on_request(function() return nil end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load_with(setup(dir.path(), &FaultBook::new()));
    let told = notices(&mut scripts);
    assert!(
        told.iter()
            .any(|n| n.contains("x called the v plugin's h7.approvals.on_request")),
        "{told:?}"
    );
    assert_eq!(scripts.guards().0, 1);
    let v = ask(&mut scripts, "ls");
    assert_eq!(
        v.answers[0].1,
        Narrow::Deny {
            reason: "v says no".into()
        }
    );
}

/// A guard whose `plugin.toml` goes wrong does not load: it stays lost
/// (approvals ask the user) until the manifest is fixed.
#[test]
fn a_guard_whose_manifest_goes_wrong_stays_lost() {
    let dir = tempfile::tempdir().unwrap();
    let plugin = dir.path().join("guard");
    fs::create_dir_all(&plugin).unwrap();
    fs::write(
        plugin.join("init.luau"),
        "h7.approvals.on_request(function() return nil end)",
    )
    .unwrap();
    let good = "schema = 2\nname = \"guard\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n";
    fs::write(plugin.join("plugin.toml"), good).unwrap();
    let mut scripts = Scripts::load_with(setup(dir.path(), &FaultBook::new()));
    assert_eq!(scripts.guards(), (1, vec![]));
    rewrite(
        &plugin.join("plugin.toml"),
        &good.replace("\"guard\"", "\"other\""),
        1,
    );
    assert!(scripts.changed());
    assert!(scripts.reload_if_changed());
    assert_eq!(scripts.guards(), (0, vec!["guard".to_string()]));
    rewrite(&plugin.join("plugin.toml"), good, 2);
    assert!(scripts.reload_if_changed());
    assert_eq!(scripts.guards(), (1, vec![]));
}
