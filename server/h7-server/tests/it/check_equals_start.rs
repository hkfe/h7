#![allow(clippy::expect_used, clippy::unwrap_used)]

//! Check equals start (contract spec 7, 9.3): for every repo plugin that
//! must start on this H7, `plugin check --strict` passes exactly when the
//! host starts it and refuses none of its calls against its own grant.
//!
//! The scripted run is a probe: the plugin's own `plugin.toml`, loaded at
//! start, with code that makes each schema call the check found in the
//! plugin's code once. It runs in the `plugin test` harness, whose gates
//! are production's: the grant from `catalog::uses`, the Warden, and every
//! consent given, so only the grant can refuse a call.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::Duration;

use h7_errors::codes;
use h7_plugins_host::catalog;
use h7_plugins_host::manifest::{self, Problem};
use h7_server::plugin_cmd::{check_dirs, this_h7};
use h7_server::plugin_test::run;
use h7_services_api::{registry, rt};
use heck::ToUpperCamelCase;

/// The command the probe's code runs its calls from.
const PROBE_COMMAND: &str = "h7probe";

/// How long one plugin's scripted run may take. A run that takes longer
/// is reported by name, so a hang fails the test instead of the job.
const RUN_LIMIT: Duration = Duration::from_secs(60);

/// How the scripted run of a plugin went.
#[derive(Debug, PartialEq)]
enum Run {
    /// It started; `denied` are the tools of the calls the grant refused.
    Started { denied: Vec<String> },
    /// The host did not start it, and why.
    NotStarted(String),
}

impl fmt::Display for Run {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Run::Started { denied } if denied.is_empty() => {
                write!(f, "it starts and no call is refused")
            }
            Run::Started { denied } => {
                write!(f, "its grant refuses {}", denied.join(", "))
            }
            Run::NotStarted(why) => write!(f, "it does not start: {why}"),
        }
    }
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The plugins under plugins/ that must start on this H7, sorted: as
/// `gates.py starts`, every registry entry with a folder that is not
/// removed or marked incompatible. An incompatible one, such as a plugin
/// built on H7 0.5's services, is not started at all.
fn in_repo_plugins() -> Vec<PathBuf> {
    let root = repo().join("plugins");
    let text = std::fs::read_to_string(root.join("registry.toml")).unwrap();
    let registry: toml::Table = text.parse().unwrap();
    let mut dirs: Vec<PathBuf> = registry
        .get("plugins")
        .and_then(|v| v.as_table())
        .into_iter()
        .flatten()
        .filter(|(_, entry)| {
            entry
                .as_table()
                .is_some_and(|e| !e.contains_key("removed") && !e.contains_key("incompatible"))
        })
        .map(|(name, _)| root.join(name))
        .filter(|p| p.join("plugin.toml").is_file())
        .collect();
    dirs.sort();
    dirs
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/check_equals_start")
        .join(name)
}

/// The strict check's errors for the plugin in `dir`.
fn strict_errors(dir: &Path) -> Vec<Problem> {
    let checked = check_dirs(&[dir.to_path_buf()], true, &this_h7());
    checked[0]
        .problems
        .iter()
        .filter(|p| p.level == manifest::Severity::Error)
        .cloned()
        .collect()
}

/// The served schema calls the check finds in the plugin's code, as
/// `(Service, Call)` the way Luau names them. A parked call never leaves
/// the plugin, so it has no grant to test.
fn calls(dir: &Path) -> Vec<(String, String)> {
    let Ok(m) = manifest::parse_dir(dir) else {
        return Vec::new();
    };
    manifest::static_calls(dir, &m)
        .into_iter()
        .filter(|(key, call)| {
            registry::method(key, call).is_some_and(|i| i.status == rt::Status::Served)
        })
        .map(|(key, call)| {
            let name = catalog::by_key(key).map_or(key, |d| d.name);
            (name.to_string(), call.to_upper_camel_case())
        })
        .collect()
}

/// Every scope that asks for consent, as `<key>:<scope>`.
fn consent_scopes() -> Vec<String> {
    let mut out = Vec::new();
    for g in registry::GRANTS {
        for s in g.scopes {
            if s.consent != rt::Consent::None {
                out.push(format!("{}:{}", g.key, s.name));
            }
        }
    }
    out
}

fn lua_list(items: impl IntoIterator<Item = String>) -> String {
    let quoted: Vec<String> = items.into_iter().map(|s| format!("{s:?}")).collect();
    format!("{{ {} }}", quoted.join(", "))
}

/// Writes the probe for the plugin in `dir` into `root`: its manifest,
/// eager, with the probe's command in place of its own; code that makes
/// each of `calls` once; and a spec that runs them. Returns the probe's
/// folder.
fn write_probe(root: &Path, dir: &Path, calls: &[(String, String)]) -> PathBuf {
    let text = std::fs::read_to_string(dir.join("plugin.toml")).unwrap();
    let mut table: toml::Table = text.parse().unwrap();
    let name = table
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("probe")
        .to_string();
    let mut load = toml::Table::new();
    load.insert("eager".into(), toml::Value::Boolean(true));
    table.insert("load".into(), toml::Value::Table(load));
    // The probe's code handles only its own command, so it declares only
    // that one. Commands and keys grant nothing.
    let mut probe = toml::Table::new();
    probe.insert(
        "description".into(),
        toml::Value::String("Makes each call once".into()),
    );
    let mut commands = toml::Table::new();
    commands.insert(PROBE_COMMAND.into(), toml::Value::Table(probe));
    table.insert("commands".into(), toml::Value::Table(commands));
    table.remove("keys");
    let at = root.join(&name);
    std::fs::create_dir_all(at.join("src")).unwrap();
    std::fs::create_dir_all(at.join("tests")).unwrap();
    std::fs::write(at.join("plugin.toml"), toml::to_string(&table).unwrap()).unwrap();

    let services: BTreeSet<&str> = calls.iter().map(|(s, _)| s.as_str()).collect();
    let handles: Vec<String> = services
        .iter()
        .map(|s| format!("\t{s} = h7:GetService({s:?}),\n"))
        .collect();
    let pairs: Vec<String> = calls
        .iter()
        .map(|(s, c)| format!("\t{{ {s:?}, {c:?} }},\n"))
        .collect();
    let code = format!(
        "--!nocheck\n\
         local Input = h7:GetService(\"Input\")\n\
         local Tasks = h7:GetService(\"Tasks\")\n\
         local HANDLES = {{\n{handles}}}\n\
         local CALLS = {{\n{pairs}}}\n\
         Input:Command({PROBE_COMMAND:?}, function()\n\
         \tfor _, c in CALLS do\n\
         \t\tTasks:Spawn(function()\n\
         \t\t\tlocal handle = HANDLES[c[1]]\n\
         \t\t\tlocal ok, made = pcall(function()\n\
         \t\t\t\treturn handle[c[2]](handle)\n\
         \t\t\tend)\n\
         \t\t\tif ok then\n\
         \t\t\t\tpcall(function()\n\
         \t\t\t\t\treturn made:Await()\n\
         \t\t\t\tend)\n\
         \t\t\tend\n\
         \t\tend)\n\
         \tend\n\
         end)\n",
        handles = handles.concat(),
        pairs = pairs.concat(),
    );
    std::fs::write(at.join("src/init.luau"), code).unwrap();

    let stubs: Vec<String> = calls
        .iter()
        .map(|(s, c)| format!("\t{{ {s:?}, {c:?} }},\n"))
        .collect();
    let spec = format!(
        "--!nocheck\n\
         local STUBS = {{\n{stubs}}}\n\
         local CONSENTS = {consents}\n\
         describe(\"probe\", function()\n\
         \tit(\"makes each call once\", function()\n\
         \t\tlocal h = H7Test.new()\n\
         \t\tfor _, scope in CONSENTS do\n\
         \t\t\tpcall(function()\n\
         \t\t\t\th:Consent(scope, true)\n\
         \t\t\tend)\n\
         \t\tend\n\
         \t\tfor _, c in STUBS do\n\
         \t\t\th:Stub(c[1], c[2], H7Test.Error(\"h7/unavailable\"))\n\
         \t\tend\n\
         \t\tlocal started, why = pcall(function()\n\
         \t\t\th:Start()\n\
         \t\tend)\n\
         \t\tif not started then\n\
         \t\t\terror(\"NOT STARTED: \" .. tostring(why))\n\
         \t\tend\n\
         \t\tlocal ok, ran = pcall(function()\n\
         \t\t\treturn h:Command({PROBE_COMMAND:?})\n\
         \t\tend)\n\
         \t\t-- A refusal the step did not expect comes as text; a failed\n\
         \t\t-- command comes as an error with a code.\n\
         \t\tif not ok and type(ran) ~= \"string\" then\n\
         \t\t\terror(\"NOT STARTED: \" .. tostring(ran))\n\
         \t\tend\n\
         \t\tif ok and ran ~= true then\n\
         \t\t\terror(\"NOT STARTED: the probe's command did not run\")\n\
         \t\tend\n\
         \t\tlocal denied = {{}}\n\
         \t\tlocal _, refused = pcall(function()\n\
         \t\t\treturn h:Refused()\n\
         \t\tend)\n\
         \t\tfor _, r in refused or {{}} do\n\
         \t\t\tif r.Code == {denied_code:?} then\n\
         \t\t\t\ttable.insert(denied, r.Tool)\n\
         \t\t\tend\n\
         \t\tend\n\
         \t\tif #denied > 0 then\n\
         \t\t\terror(\"DENIED: \" .. table.concat(denied, \" \"))\n\
         \t\tend\n\
         \tend)\n\
         end)\n",
        stubs = stubs.concat(),
        consents = lua_list(consent_scopes()),
        denied_code = codes::TOOL_NOT_GRANTED.as_str(),
    );
    std::fs::write(at.join("tests/probe.spec.luau"), spec).unwrap();
    at
}

/// Starts the plugin in `dir` in the harness and makes each of its calls.
fn scripted_run(dir: &Path) -> Run {
    let root = tempfile::tempdir().unwrap();
    let probe = write_probe(root.path(), dir, &calls(dir));
    let report = match run(&probe, None) {
        Ok(report) => report,
        Err(e) => return Run::NotStarted(e.to_string()),
    };
    let Some(case) = report.tests.first() else {
        panic!("the probe of {} ran no case", dir.display());
    };
    let Some(message) = &case.message else {
        return Run::Started { denied: Vec::new() };
    };
    let last = message.lines().next_back().unwrap_or_default();
    let tail = |tag: &str| {
        message
            .find(tag)
            .map(|at| message[at + tag.len()..].lines().next().unwrap_or_default())
    };
    if let Some(tools) = tail("DENIED: ") {
        let mut denied: Vec<String> = tools.split(' ').map(String::from).collect();
        denied.sort();
        denied.dedup();
        return Run::Started { denied };
    }
    if let Some(why) = tail("NOT STARTED: ") {
        return Run::NotStarted(why.to_string());
    }
    panic!(
        "the probe of {} failed for another reason ({last}):\n{}",
        dir.display(),
        report.text()
    );
}

/// The scripted run of the plugin in `dir`, or `None` when it does not
/// finish within `RUN_LIMIT`. The run goes on in its thread, which the
/// test's process ends. A run that panics panics here.
fn scripted_run_limited(dir: &Path) -> Option<Run> {
    let (tx, rx) = mpsc::channel();
    let at = dir.to_path_buf();
    let thread = std::thread::spawn(move || {
        let _ = tx.send(scripted_run(&at));
    });
    match rx.recv_timeout(RUN_LIMIT) {
        Ok(run) => Some(run),
        Err(mpsc::RecvTimeoutError::Timeout) => None,
        Err(mpsc::RecvTimeoutError::Disconnected) => match thread.join() {
            Err(panic) => std::panic::resume_unwind(panic),
            Ok(()) => unreachable!("the run sends before it ends"),
        },
    }
}

fn codes_of(problems: &[Problem]) -> String {
    let shown: Vec<String> = problems
        .iter()
        .map(|p| format!("{}: {}", p.code.as_str(), p.message))
        .collect();
    shown.join("; ")
}

#[test]
fn the_strict_check_passes_exactly_the_plugins_that_start_with_no_refusal() {
    let plugins = in_repo_plugins();
    assert!(!plugins.is_empty(), "no plugin under plugins/ must start");
    let mut wrong = Vec::new();
    let mut probed = 0;
    for dir in &plugins {
        let errors = strict_errors(dir);
        let name = dir.file_name().unwrap().to_string_lossy();
        let Some(run) = scripted_run_limited(dir) else {
            let made: Vec<String> = calls(dir).iter().map(|(s, c)| format!("{s}:{c}")).collect();
            wrong.push(format!(
                "{name}: the scripted run did not finish in {} s (calls: {})",
                RUN_LIMIT.as_secs(),
                made.join(" ")
            ));
            continue;
        };
        let starts_clean = run == Run::Started { denied: Vec::new() };
        match (errors.is_empty(), starts_clean) {
            (true, false) => wrong.push(format!("{name}: check --strict passes, but {run}")),
            (false, true) => wrong.push(format!(
                "{name}: check --strict fails ({}), but {run}",
                codes_of(&errors)
            )),
            _ => {}
        }
        if errors.is_empty() && !calls(dir).is_empty() {
            probed += 1;
        }
    }
    assert!(
        wrong.is_empty(),
        "check and start disagree:\n{}",
        wrong.join("\n")
    );
    // The property says something only when the run makes calls.
    assert!(
        probed > 0,
        "no plugin that passes the check makes a schema call"
    );
}

/// A plugin that calls Git:AddWorktree with git's basic scope only. The
/// check before contract plan (c) did not resolve calls and passed it.
#[test]
fn a_call_outside_the_grant_fails_the_check_and_is_refused_at_start() {
    let dir = fixture("no-write-scope");
    let errors = strict_errors(&dir);
    let scope: Vec<&Problem> = errors
        .iter()
        .filter(|p| p.code.as_str() == codes::legacy::SCOPE_DENIED.as_str())
        .collect();
    assert_eq!(scope.len(), 1, "{}", codes_of(&errors));
    assert!(
        scope[0].message.contains("\"write\""),
        "{}",
        scope[0].message
    );
    assert_eq!(
        calls(&dir),
        [("Git".to_string(), "AddWorktree".to_string())]
    );
    assert_eq!(
        scripted_run(&dir),
        Run::Started {
            denied: vec!["git:write".to_string()]
        }
    );
}
