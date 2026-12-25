//! Budgets and the fault book: a plugin that loops forever is stopped,
//! even under `pcall`, and the right plugin is blamed; one that keeps
//! failing is turned off once, until its files change.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime};

use h7_lua::{Budgets, FaultBook, Level, Origin, PluginId, Scripts, Setup, UiPiece};
use serde_json::json;

/// How soon an endless entry on a 50 ms budget is stopped: by 50 ms of
/// CPU time, which a loaded machine stretches on the wall clock, or by
/// the 2 s wall ceiling at the latest. Only a gate that never trips is
/// past it.
const STOPPED_BY: Duration = Duration::from_secs(5);

fn budgets() -> Budgets {
    Budgets {
        load: Duration::from_millis(50),
        event: Duration::from_millis(50),
        key: Duration::from_millis(50),
        call: Duration::from_millis(50),
        quiet: Duration::from_millis(0),
    }
}

fn load(dir: &Path, budgets: Budgets, faults: &FaultBook) -> Scripts {
    Scripts::load_with(Setup {
        dirs: vec![dir.to_path_buf()],
        budgets,
        faults: Some(faults.clone()),
        ..Setup::default()
    })
}

fn tick(scripts: &mut Scripts) -> Vec<String> {
    scripts.dispatch(&json!({"kind": "tick"}), None);
    notices(scripts)
}

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn home(name: &str) -> PluginId {
    PluginId {
        name: name.into(),
        origin: Origin::Home,
    }
}

fn turned_off(notices: &[String]) -> usize {
    notices.iter().filter(|n| n.contains("turned off")).count()
}

/// Gives `path` a later change time, as an edit would.
fn touch(path: &Path) {
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    let later = SystemTime::now() + Duration::from_secs(5);
    file.set_modified(later).unwrap();
}

#[test]
fn an_endless_handler_is_stopped_and_others_still_run() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("a.luau"),
        r#"h7.on("tick", function() while true do end end)"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("b.luau"),
        r#"h7.on("tick", function(_, ctx) ctx.notify("b ran") end)"#,
    )
    .unwrap();
    let faults = FaultBook::new();
    let mut scripts = load(dir.path(), budgets(), &faults);
    let begun = Instant::now();
    let shown = tick(&mut scripts);
    assert!(
        begun.elapsed() < STOPPED_BY,
        "{:?}",
        begun.elapsed()
    );
    assert!(
        shown
            .iter()
            .any(|n| n.contains("a.luau") && n.contains("took longer than 50 ms")),
        "{shown:?}"
    );
    assert!(shown.iter().any(|n| n == "b ran"), "{shown:?}");
}

/// A plain `string.find` or `string.split` used to search in (text length
/// x needle length) with no check of the clock: this tick took 700 ms on
/// a 200 ms budget. The shared stdlib hardening makes it linear.
#[test]
fn a_worst_case_plain_search_ends_within_the_budget() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("a.luau"),
        r#"local H = string.rep("a", 400000)
           local N = string.rep("a", 200000) .. "b"
           h7.on("tick", function(_, ctx)
             local found = string.find(H, N, 1, true) or string.find(H, N) or H:find(N, 1.5, true)
             ctx.notify("found " .. tostring(found) .. " in " .. #H:split(N))
           end)"#,
    )
    .unwrap();
    let faults = FaultBook::new();
    let mut scripts = load(dir.path(), Budgets::default(), &faults);
    let shown = tick(&mut scripts);
    assert_eq!(shown, vec!["found nil in 1".to_string()]);
}

#[test]
fn pcall_cannot_swallow_the_interrupt() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("a.luau"),
        r#"h7.on("tick", function()
             while true do pcall(function() while true do end end) end
           end)"#,
    )
    .unwrap();
    let faults = FaultBook::new();
    let mut scripts = load(dir.path(), budgets(), &faults);
    let begun = Instant::now();
    let shown = tick(&mut scripts);
    assert!(
        begun.elapsed() < STOPPED_BY,
        "{:?}",
        begun.elapsed()
    );
    assert!(shown.iter().any(|n| n.contains("took longer")), "{shown:?}");
}

#[test]
fn recursive_pcall_is_stopped() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("a.luau"),
        r#"h7.on("tick", function()
             local function f() pcall(f) f() end
             f()
           end)"#,
    )
    .unwrap();
    let faults = FaultBook::new();
    let mut scripts = load(dir.path(), budgets(), &faults);
    let begun = Instant::now();
    let shown = tick(&mut scripts);
    assert!(
        begun.elapsed() < Duration::from_secs(5),
        "{:?}",
        begun.elapsed()
    );
    // One fault, for `a`: an error or an overrun.
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert!(shown[0].contains("a.luau"), "{shown:?}");
}

#[test]
fn an_endless_chunk_at_load_stops_and_others_load() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("x.luau"), "while true do end").unwrap();
    fs::write(
        dir.path().join("y.luau"),
        r#"h7.command("why", "Y", function() end)"#,
    )
    .unwrap();
    let faults = FaultBook::new();
    let begun = Instant::now();
    let mut scripts = load(dir.path(), budgets(), &faults);
    assert!(
        begun.elapsed() < STOPPED_BY,
        "{:?}",
        begun.elapsed()
    );
    assert!(scripts.loaded().contains("y.luau"));
    assert!(!scripts.loaded().contains("x.luau"));
    let shown = notices(&mut scripts);
    let about_x: Vec<_> = shown.iter().filter(|n| n.contains("x.luau")).collect();
    assert_eq!(about_x.len(), 1, "{shown:?}");
    assert!(about_x[0].contains("took longer"), "{shown:?}");
    assert_eq!(scripts.commands()[0].name, "why");
}

#[test]
fn the_library_whose_loop_hangs_is_blamed() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("slowlib.luau"),
        "return { spin = function() while true do end end }",
    )
    .unwrap();
    fs::write(
        dir.path().join("p.luau"),
        r#"local slow = h7.require("slowlib")
           h7.on("tick", function() slow.spin() end)"#,
    )
    .unwrap();
    let faults = FaultBook::new();
    let mut scripts = load(dir.path(), budgets(), &faults);
    notices(&mut scripts);
    let mut shown = Vec::new();
    for _ in 0..3 {
        shown.extend(tick(&mut scripts));
    }
    assert_eq!(scripts.turned_off(), vec![home("slowlib")], "{shown:?}");
    assert!(faults.is_off(&home("slowlib")));
    assert!(!faults.is_off(&home("p")));
    assert_eq!(turned_off(&shown), 1, "{shown:?}");
}

#[test]
fn five_errors_in_a_minute_turn_a_plugin_off() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("bad.luau"),
        r#"h7.on("tick", function(_, ctx) ctx.notify("bad ran"); error("boom") end)"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("good.luau"),
        r#"h7.on("tick", function(_, ctx) ctx.notify("good ran") end)"#,
    )
    .unwrap();
    let faults = FaultBook::new();
    let mut scripts = load(dir.path(), budgets(), &faults);
    let mut shown = Vec::new();
    for _ in 0..5 {
        shown.extend(tick(&mut scripts));
    }
    assert_eq!(turned_off(&shown), 1, "{shown:?}");
    let notice = shown.iter().find(|n| n.contains("turned off")).unwrap();
    assert!(
        notice.contains("the bad plugin") && notice.contains("boom"),
        "{notice}"
    );
    // The 6th event does not call it; the others still hear it.
    let sixth = tick(&mut scripts);
    assert!(!sixth.iter().any(|n| n == "bad ran"), "{sixth:?}");
    assert!(sixth.iter().any(|n| n == "good ran"), "{sixth:?}");
    assert_eq!(turned_off(&sixth), 0);
}

#[test]
fn three_timeouts_turn_a_plugin_off() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("slow.luau"),
        r#"h7.on("tick", function() while true do end end)"#,
    )
    .unwrap();
    fs::write(
        dir.path().join("good.luau"),
        r#"h7.on("tick", function(_, ctx) ctx.notify("good ran") end)"#,
    )
    .unwrap();
    let faults = FaultBook::new();
    let mut scripts = load(dir.path(), budgets(), &faults);
    let mut shown = Vec::new();
    for _ in 0..3 {
        shown.extend(tick(&mut scripts));
    }
    assert_eq!(turned_off(&shown), 1, "{shown:?}");
    assert_eq!(scripts.turned_off(), vec![home("slow")]);
    let begun = Instant::now();
    let fourth = tick(&mut scripts);
    assert!(begun.elapsed() < Duration::from_millis(40), "it still ran");
    assert!(fourth.iter().any(|n| n == "good ran"), "{fourth:?}");
}

#[test]
fn a_turned_off_plugin_comes_back_when_its_file_changes() {
    let dir = tempfile::tempdir().unwrap();
    let bad = dir.path().join("bad.luau");
    fs::write(&bad, r#"h7.on("tick", function() error("boom") end)"#).unwrap();
    let faults = FaultBook::new();
    let mut scripts = load(dir.path(), budgets(), &faults);
    for _ in 0..5 {
        tick(&mut scripts);
    }
    assert!(faults.is_off(&home("bad")));
    fs::write(
        &bad,
        r#"h7.on("tick", function(_, ctx) ctx.notify("fixed") end)"#,
    )
    .unwrap();
    touch(&bad);
    assert!(scripts.reload_if_changed());
    assert!(!faults.is_off(&home("bad")));
    assert!(scripts.loaded().contains("bad.luau"));
    assert!(tick(&mut scripts).iter().any(|n| n == "fixed"));
}

#[test]
fn a_turned_off_plugin_stays_off_across_an_unrelated_reload() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("bad.luau"),
        r#"h7.on("tick", function(_, ctx) ctx.notify("bad ran"); error("boom") end)"#,
    )
    .unwrap();
    let other = dir.path().join("other.luau");
    fs::write(&other, "-- nothing").unwrap();
    let faults = FaultBook::new();
    let mut scripts = load(dir.path(), budgets(), &faults);
    for _ in 0..5 {
        tick(&mut scripts);
    }
    fs::write(&other, "-- something").unwrap();
    touch(&other);
    assert!(scripts.reload_if_changed());
    assert!(faults.is_off(&home("bad")));
    assert!(!scripts.loaded().contains("bad.luau"));
    assert_eq!(scripts.turned_off(), vec![home("bad")]);
    assert!(!tick(&mut scripts).iter().any(|n| n == "bad ran"));
    // A new runtime sharing the book (another folder) keeps it off too;
    // a fresh book (H7 restarted) loads it.
    let again = load(dir.path(), budgets(), &faults);
    assert!(!again.loaded().contains("bad.luau"));
    let restarted = load(dir.path(), budgets(), &FaultBook::new());
    assert!(restarted.loaded().contains("bad.luau"));
}

#[test]
fn error_notices_are_rate_limited() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("bad.luau"),
        r#"h7.on("tick", function() error("boom") end)"#,
    )
    .unwrap();
    let faults = FaultBook::new();
    let quiet = Budgets {
        quiet: Duration::from_millis(300),
        ..budgets()
    };
    let mut scripts = load(dir.path(), quiet, &faults);
    let mut shown = Vec::new();
    for _ in 0..4 {
        shown.extend(tick(&mut scripts));
    }
    assert_eq!(shown.len(), 1, "{shown:?}");
    std::thread::sleep(Duration::from_millis(400));
    // The 5th turns it off; its notice says how many were left out.
    let later = tick(&mut scripts);
    assert!(
        later.iter().any(|n| n.contains("boom (and 3 more)")),
        "{later:?}"
    );
    assert_eq!(turned_off(&later), 1, "{later:?}");
}

#[test]
fn a_turned_off_notice_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("bad.luau"),
        r#"h7.on("tick", function() error("boom") end)"#,
    )
    .unwrap();
    let faults = FaultBook::new();
    let mut scripts = load(dir.path(), budgets(), &faults);
    let mut off = None;
    for _ in 0..5 {
        scripts.dispatch(&json!({"kind": "tick"}), None);
        for ui in scripts.take_output() {
            if let UiPiece::Notice { text, level } = ui.piece
                && text.contains("turned off")
            {
                off = Some((level, ui.script));
            }
        }
    }
    assert_eq!(off, Some((Level::Error, "bad.luau".to_string())));
}
