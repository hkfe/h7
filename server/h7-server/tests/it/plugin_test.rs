#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `h7-server plugin test`: the harness runs a plugin's specs against the
//! real plugin host with fake services and the test clock. The fixture
//! plugins are in tests/fixtures/plugin_test.

use std::path::PathBuf;

use h7_server::plugin_test::{Report, SCRATCH_THREAD, TestError, dry_run, run};

fn fixture(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/plugin_test")
        .join(name)
}

fn names(report: &Report) -> Vec<&str> {
    report.tests.iter().map(|t| t.name.as_str()).collect()
}

#[test]
fn every_harness_feature_works_on_a_real_plugin() {
    let report = run(&fixture("probe"), None).unwrap();
    assert_eq!(report.failed, 0, "{}", report.text());
    assert_eq!(
        names(&report),
        [
            "probe > modules > requires the plugin's own modules",
            "probe > modules > has no H7 outside H7Test",
            "probe > commands > runs a command and reads the result through an export",
            "probe > commands > shows the plugin running",
            "probe > panels > shows the panel the plugin sets",
            "probe > mounts > reads a mount as clients see it, and its tree after a change",
            "probe > accents > reads a palette by tone",
            "probe > accents > reads words",
            "probe > accents > shows the accent the plugin offers",
            "probe > settings > reads the default when nothing is saved",
            "probe > settings > reads a setting saved before it starts",
            "probe > settings > gets a setting saved while it runs and is told",
            "probe > settings > keeps the default for a bad saved value and logs why",
            "probe > settings > lists its settings as Options with the saved values",
            "probe > services > answers a call with the stub and records it",
            "probe > services > fails a call the stub fails",
            "probe > services > fails the spec at a call nothing stubs",
            "probe > services > refuses a call the manifest does not grant",
            "probe > services > refuses nothing the manifest grants",
            "probe > services > delivers an event the plugin listens to",
            "probe > gates > refuses a workspace call outside every workspace",
            "probe > gates > runs a workspace call in the spec's workspace",
            "probe > gates > declines a consent the spec does not give",
            "probe > gates > runs a call the spec consents to",
            "probe > gates > refuses a write in a read-only workspace",
            "probe > gates > fails the spec at a refusal it does not expect",
            "probe > gates > fails ExpectRefusal when no refusal comes",
            "probe > gates > fails ExpectRefusal at a refusal with another code",
            "probe > time > fires a timer only when the test moves the clock",
            "probe > time > gives the plugin the test clock",
        ]
    );
}

/// `h:Emit(thread, kind, body)` drives `Threads.Events` through the real
/// plugin host (plugin API v3 8.5): the host filters, stamps and delivers.
#[test]
fn emit_drives_typed_thread_events() {
    let report = run(&fixture("events"), None).unwrap();
    assert_eq!(report.failed, 0, "{}", report.text());
    assert_eq!(
        names(&report),
        [
            "events > thread events > delivers the kinds it asked for, typed",
            "events > thread events > stamps the turn and the backend across a swap",
            "events > thread events > keeps to one thread when asked",
        ]
    );
}

#[test]
fn the_window_drivers_go_through_the_real_intent_and_ui_event_paths() {
    let report = run(&fixture("intents"), None).unwrap();
    assert_eq!(report.failed, 0, "{}", report.text());
    assert_eq!(
        names(&report),
        [
            "intents > replies > keeps a handler's return value as its reply to the window",
            "intents > replies > keeps a later reply with the request it answers",
            "intents > replies > keeps the plugin's own code on a failed reply",
            "intents > replies > runs a key for the window",
            "intents > intents > lists the view a command opens, for its window",
            "intents > UI events > presses a panel button as the window that shows it",
            "intents > UI events > types into an input and submits it",
            "intents > UI events > runs a button's handler for the pressing window",
            "intents > UI events > fails an event no node answers",
            "intents > asks > answers an ask as the person",
            "intents > asks > answers a multi with a list of ids",
            "intents > asks > refuses an answer off the ask's pattern, as the server does",
            "intents > asks > pages a long list from the plugin's Source",
            "intents > asks > ends an ask as declined when its window's session ends",
            "intents > views > runs OnClose when the person closes a panel",
            "intents > views > closes a view as Intents gives it",
            "intents > views > drops the window's mounts when its session ends",
            "intents > views > runs the next command in a new window",
            "intents > completion > completes a command's argument from the plugin's completer",
            "intents > completion > gives the thread the window shows",
            "intents > completion > completes nothing for a command with no completer",
            "intents > completion > fails when the completer fails",
        ]
    );
}

#[test]
fn the_hook_driver_returns_each_verdict_the_handler_gives() {
    let report = run(&fixture("guard"), None).unwrap();
    assert_eq!(report.failed, 0, "{}", report.text());
    assert_eq!(
        names(&report),
        [
            "guard > hooks > returns pass and ask as the handler does",
            "guard > hooks > returns a deny with its reason",
            "guard > hooks > returns the offer choice with the verdict",
            "guard > hooks > returns a continue from another point",
            "guard > hooks > fails with the fault's code",
            "guard > hooks > fails for a point the plugin does not hold",
        ]
    );
}

/// `h:Health()` runs the plugin's health() and gives its items with the
/// class of each code (plugin API v3 16.3).
#[test]
fn the_health_driver_gives_the_items_with_their_class() {
    let report = run(&fixture("healthy"), None).unwrap();
    assert_eq!(report.failed, 0, "{}", report.text());
    assert_eq!(
        names(&report),
        ["healthy > health > gives its items with the class of each code"]
    );
}

/// `h:CallTool(name, input, thread?)` runs a tool through the host's
/// tool registry, as the tools service's runner does (plugin API v3
/// 14.1), and gives what the model reads.
#[test]
fn the_tool_driver_gives_what_the_model_reads() {
    let report = run(&fixture("toolbox"), None).unwrap();
    assert_eq!(report.failed, 0, "{}", report.text());
    assert_eq!(
        names(&report),
        [
            "toolbox > tools > returns the handler's text with the thread it is called for",
            "toolbox > tools > sends Json as JSON text",
            "toolbox > tools > gives an Error as the handler words it",
            "toolbox > tools > words the plugin's own code for a model by its class",
            "toolbox > tools > words an error with no code as the tool's fault",
            "toolbox > tools > refuses a result that is not a tool's output",
            "toolbox > tools > stops a handler at the tool's timeout",
            "toolbox > tools > says when a declared tool has no handler",
            "toolbox > tools > fails for a tool the plugin does not declare",
        ]
    );
}

/// `h:Search` and `h:Fetch` ask the plugin's context sources through the
/// host's registry, as the context service does (plugin API v3 23.3).
#[test]
fn the_context_drivers_search_and_fetch_a_source() {
    let report = run(&fixture("shelf"), None).unwrap();
    assert_eq!(report.failed, 0, "{}", report.text());
    assert_eq!(
        names(&report),
        [
            "shelf > context > wakes a lazy provider on the first search and gives at most 50 choices",
            "shelf > context > fetches an item with the first kind and the id as its title",
            "shelf > context > cuts an item at 64 KB and says it is truncated",
            "shelf > context > gives no results when the provider fails, and logs why",
            "shelf > context > times out a search at 1 s and a fetch at 5 s",
            "shelf > context > fails for a source the plugin does not declare",
        ]
    );
}

/// Scheduled jobs fire on the spec's clock through the real schedule
/// service: a due job wakes a lazy plugin, and a run is refused what needs
/// a person and stops at its deadline (plugin API v3 23.5).
#[test]
fn scheduled_jobs_fire_on_the_spec_clock() {
    let report = run(&fixture("ticker"), None).unwrap();
    assert_eq!(report.failed, 0, "{}", report.text());
    assert_eq!(
        names(&report),
        [
            "ticker > scheduled jobs > wakes a lazy plugin when its job comes due and runs the handler",
            "ticker > scheduled jobs > keeps the job when the plugin stops, and drops the handler",
            "ticker > scheduled jobs > refuses a job plugin.toml does not declare",
            "ticker > scheduled jobs > refuses an ask and a send from a run",
            "ticker > scheduled jobs > stops a run at its deadline",
            "ticker > scheduled jobs > fires on the spec's clock only",
        ]
    );
}

/// `H7Test.new({ Dry = true })` and `h:Effects()` (plugin API v3 16.6):
/// the Warden's dry mode holds back every call that is not a read.
#[test]
fn a_dry_run_holds_back_what_is_not_a_read() {
    let report = run(&fixture("dry"), None).unwrap();
    assert_eq!(report.failed, 0, "{}", report.text());
    assert_eq!(
        names(&report),
        [
            "dry > dry run > records a write and does not do it",
            "dry > dry run > gives the empty success shaped as the call's reply",
            "dry > dry run > lets a read go through",
            "dry > dry run > lists every call it held back in order",
            "dry > dry run > holds back a call to another plugin's export",
            "dry > dry run > refuses a held call its grant does not hold",
            "dry > dry run > is not dry unless asked",
        ]
    );
}

/// `h7-server plugin dry-run`: the plugin runs on a scratch thread with
/// its dependencies beside it, and the trace lists what it held back.
#[test]
fn the_dry_run_command_runs_on_a_scratch_thread() {
    let trace = dry_run(&fixture("dry")).unwrap();
    assert_eq!(trace.name, "dry");
    assert_eq!(trace.thread, SCRATCH_THREAD);
    assert_eq!(trace.status, "running");
    assert!(trace.refused.is_empty(), "{:?}", trace.refused);
    // The fixture writes a file when a turn ends: held back, not done.
    let methods: Vec<&str> = trace.effects.iter().map(|e| e.method.as_str()).collect();
    assert_eq!(methods, ["files.write"], "{:?}", trace.effects);
    assert!(trace.effects[0].args_summary.contains("turns.txt"));
    // It reads the thread's folder when the thread is made: the scratch
    // thread's folder is a workspace it may read, so the read goes through.
    assert_eq!(trace.reads, ["files.exists"], "{:?}", trace.refused);
    assert!(trace.faults.is_empty(), "{:?}", trace.faults);
}

#[test]
fn the_dry_run_command_refuses_a_folder_that_is_not_a_plugin() {
    let err = dry_run(&fixture("nothing-here")).unwrap_err();
    assert!(matches!(err, TestError::NotAPlugin { .. }), "{err}");
}

#[test]
fn two_plugins_call_across_with_production_gates() {
    let report = run(&fixture("consumer"), None).unwrap();
    assert_eq!(report.failed, 0, "{}", report.text());
    assert_eq!(
        names(&report),
        [
            "cross > across plugins > calls the provider's exports the real way",
            "cross > across plugins > gets the provider's failure with its code",
            "cross > across plugins > refuses a plugin it did not declare, with a code",
            "cross > across plugins > loads the plugin under test once when the spec names it",
            "cross > dependencies > does not start without its dependency",
            "cross > dependencies > does not start when the provider's version is out of range",
            "cross > dependencies > does not start when the provider exports another version",
            "cross > live exports > loads a provider that exports a live value",
            "cross > loading > refuses a plugin it cannot find",
            "cross > loading > refuses two plugins of one name",
        ]
    );
}

/// The plugins under plugins/ that must start on this H7 (as `gates.py
/// starts`) and export or depend on another, by name.
fn repo_plugins_that_cross() -> Vec<String> {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
    let text = std::fs::read_to_string(root.join("registry.toml")).unwrap();
    let registry: toml::Table = text.parse().unwrap();
    let mut names: Vec<String> = registry
        .get("plugins")
        .and_then(|v| v.as_table())
        .into_iter()
        .flatten()
        .filter(|(_, entry)| {
            entry
                .as_table()
                .is_some_and(|e| !e.contains_key("removed") && !e.contains_key("incompatible"))
        })
        .filter_map(|(name, _)| {
            let text = std::fs::read_to_string(root.join(name).join("plugin.toml")).ok()?;
            let manifest: toml::Table = text.parse().unwrap();
            let crosses = manifest.contains_key("exports") || manifest.contains_key("dependencies");
            crosses.then(|| name.clone())
        })
        .collect();
    names.sort();
    names
}

/// Every repo plugin with `[exports]` or `[dependencies]` has a spec that
/// crosses the boundary: the fixture `cross-<name>` loads it beside a
/// plugin of its own and calls across (plugin API v3 spec 13.2).
#[test]
fn every_repo_plugin_that_exports_or_depends_is_called_across() {
    let names = repo_plugins_that_cross();
    assert!(!names.is_empty(), "no repo plugin exports or depends");
    for name in names {
        let dir = fixture(&format!("cross-{name}"));
        assert!(
            dir.join("plugin.toml").is_file(),
            "{name} has [exports] or [dependencies]: add tests/fixtures/plugin_test/cross-{name}, \
             a plugin whose spec loads it with H7Test.new({{ Plugins = {{ \"{name}\" }} }})"
        );
        let report = run(&dir, None).unwrap();
        assert!(report.passed > 0, "cross-{name} has no passing case");
        assert_eq!(report.failed, 0, "cross-{name}: {}", report.text());
    }
}

#[test]
fn a_failing_case_is_reported_with_why() {
    let report = run(&fixture("failing"), None).unwrap();
    assert_eq!((report.passed, report.failed), (1, 2), "{}", report.text());
    let failed = &report.tests[1];
    assert_eq!(failed.name, "a > math > fails on purpose");
    assert!(!failed.ok);
    let why = failed.message.as_deref().unwrap();
    assert!(why.contains("expected 2, got 1"), "{why}");
}

#[test]
fn a_spec_that_does_not_load_is_one_failed_case() {
    let report = run(&fixture("failing"), None).unwrap();
    let broken = report.tests.last().unwrap();
    assert_eq!(broken.name, "b (load)");
    assert!(!broken.ok);
}

#[test]
fn the_filter_keeps_only_matching_cases_and_every_spec_that_does_not_load() {
    let report = run(&fixture("failing"), Some("a > math > passes")).unwrap();
    assert_eq!(names(&report), ["a > math > passes", "b (load)"]);
    assert_eq!((report.passed, report.failed), (1, 1));
}

#[test]
fn the_text_report_has_a_line_per_case_and_the_totals() {
    let report = run(&fixture("failing"), Some("a > ")).unwrap();
    let text = report.text();
    assert!(
        text.starts_with("ok 1 - a > math > passes\nnot ok 2 - a > math > fails on purpose\n"),
        "{text}"
    );
    assert!(text.ends_with("1 passed, 2 failed\n"), "{text}");
}

#[test]
fn a_plugin_without_specs_is_an_error() {
    let err = run(&fixture("untested"), None).unwrap_err();
    assert!(matches!(err, TestError::NoSpecs(_)), "{err}");
}

#[test]
fn a_folder_that_is_not_a_plugin_is_an_error() {
    let err = run(&fixture("nothing-here"), None).unwrap_err();
    assert!(matches!(err, TestError::NotAPlugin { .. }), "{err}");
}
