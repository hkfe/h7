#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Scheduled jobs in plugins (plugin API v3 23.5): the manifest's
//! `[schedule.<name>]`, the scope it grants, and `plugin check` on
//! `Schedule:On` and `Schedule:Set`. The harness fixture `ticker` runs
//! the jobs themselves.

use std::path::{Path, PathBuf};

use h7_plugins_host::catalog;
use h7_plugins_host::manifest::{Manifest, check_dir, parse, to_json};
use h7_services_api::registry::GRANTS;

fn manifest(rest: &str) -> Result<Manifest, String> {
    let toml =
        format!("schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{rest}");
    parse(&toml, "plugin.toml").map_err(|problems| {
        (problems.iter())
            .map(|p| p.message.clone())
            .collect::<Vec<_>>()
            .join("\n")
    })
}

const DECLARED: &str = "[schedule.refresh]\nwhy = \"Refreshes the feed every hour.\"\n";

#[test]
fn a_job_grants_schedule_jobs_and_the_service() {
    let m = manifest(DECLARED).unwrap();
    assert_eq!(m.schedule["refresh"].why, "Refreshes the feed every hour.");
    let uses = catalog::uses(&m, GRANTS).unwrap();
    assert!(uses.tools.contains("schedule:jobs"), "{:?}", uses.tools);
    // The runtime opens the service's events when it builds the table.
    assert!(
        uses.tools.contains("schedule:subscribe"),
        "{:?}",
        uses.tools
    );
    assert!(uses.names.contains("Schedule"), "{:?}", uses.names);
    // A job does not load its plugin at start: its firing does.
    assert_eq!(uses.forced, None);
    assert_eq!(
        catalog::why_of(&m, "schedule:jobs").as_deref(),
        Some("Refreshes the feed every hour.")
    );
    // No job, no grant.
    let uses = catalog::uses(&manifest("").unwrap(), GRANTS).unwrap();
    assert!(!uses.tools.contains("schedule:jobs"), "{:?}", uses.tools);
}

#[test]
fn the_canonical_json_keeps_each_job_and_its_why() {
    let json = to_json(&manifest(DECLARED).unwrap());
    assert_eq!(
        json["schedule"]["refresh"]["why"],
        "Refreshes the feed every hour."
    );
    // No job: no key.
    assert!(to_json(&manifest("").unwrap()).get("schedule").is_none());
}

#[test]
fn check_refuses_no_why_a_bad_name_other_keys_and_plugin_api_2() {
    let err = manifest("[schedule.refresh]\n").unwrap_err();
    assert!(err.contains("needs why"), "{err}");
    let err = manifest("[schedule.refresh]\nwhy = \" \"\n").unwrap_err();
    assert!(err.contains("why is empty: say why"), "{err}");
    let err = manifest("[schedule.Refresh]\nwhy = \"x\"\n").unwrap_err();
    assert!(err.contains("not a job name"), "{err}");
    let err = manifest(&format!("{DECLARED}every = 60\n")).unwrap_err();
    assert!(err.contains("every"), "{err}");
    let many: String = (0..17)
        .map(|n| format!("[schedule.job{n}]\nwhy = \"x\"\n"))
        .collect();
    let err = manifest(&many).unwrap_err();
    assert!(err.contains("at most 16 jobs"), "{err}");
    let toml =
        format!("schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{DECLARED}");
    assert!(parse(&toml, "plugin.toml").is_err());
}

#[test]
fn schedule_under_services_is_refused() {
    let err = manifest("[services]\nschedule = \"^1.0\"\n").unwrap_err();
    assert!(err.contains("[schedule.<name>]"), "{err}");
}

#[test]
fn a_job_is_a_trigger_only_when_declared() {
    let m = manifest(&format!("{DECLARED}[load]\non = [\"schedule:refresh\"]\n")).unwrap();
    assert_eq!(m.load.on, ["schedule:refresh"]);
    let err = manifest(&format!("{DECLARED}[load]\non = [\"schedule:ghost\"]\n")).unwrap_err();
    assert!(err.contains("not declared in [schedule]"), "{err}");
}

/// A schema-4 plugin folder with `extra` in its manifest and `code` as
/// its `src/init.luau`.
fn plugin(root: &Path, extra: &str, code: &str) -> PathBuf {
    let dir = root.join("demo");
    for sub in ["src", "tests", "assets"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let manifest =
        format!("schema = 4\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n{extra}");
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    std::fs::write(dir.join("README.md"), "# demo\n").unwrap();
    std::fs::write(dir.join("CHANGELOG.md"), "## 0.1.0\n").unwrap();
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    std::fs::write(dir.join("tests").join("a.spec.luau"), "--!strict\n").unwrap();
    dir
}

/// The problems `plugin check` finds: `(level, code, message)`.
fn problems(extra: &str, code: &str) -> Vec<(String, String, String)> {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), extra, code);
    (check_dir(&dir).into_iter())
        .map(|p| {
            (
                p.level.as_str().to_string(),
                p.code.as_str().to_string(),
                p.message,
            )
        })
        .collect()
}

fn with_code<'a>(
    found: &'a [(String, String, String)],
    code: &str,
) -> Vec<&'a (String, String, String)> {
    found.iter().filter(|(_, c, _)| c == code).collect()
}

#[test]
fn check_matches_schedule_on_and_the_declarations_both_ways() {
    let on = "--!strict\nlocal Schedule = h7:GetService(\"Schedule\")\n\
              Schedule:On(\"refresh\", function() end)\n\
              Schedule:Set(\"refresh\", { EveryMs = 3600000 })\n";
    let found = problems(DECLARED, on);
    assert!(
        with_code(&found, "h7/check_binding_undeclared").is_empty(),
        "{found:?}"
    );
    assert!(
        with_code(&found, "h7/check_handler_missing").is_empty(),
        "{found:?}"
    );
    // On is the runtime's, and Schedule needs no [services] entry.
    assert!(
        with_code(&found, "h7/check_method_unknown").is_empty(),
        "{found:?}"
    );
    assert!(
        with_code(&found, "h7/plugin_service_undeclared").is_empty(),
        "{found:?}"
    );
    // A handler and a Set for a job plugin.toml does not declare.
    let ghost = "--!strict\nlocal Schedule = h7:GetService(\"Schedule\")\n\
                 Schedule:On(\"refresh\", function() end)\n\
                 Schedule:On(\"ghost\", function() end)\n\
                 Schedule:Set(\"ghost\", { EveryMs = 3600000 })\n";
    let found = problems(DECLARED, ghost);
    let undeclared = with_code(&found, "h7/check_binding_undeclared");
    assert_eq!(undeclared.len(), 2, "{found:?}");
    assert!(
        undeclared
            .iter()
            .all(|(_, _, m)| m.contains("[schedule.ghost]")),
        "{found:?}"
    );
    // A declared job with no handler is a warning: it does nothing when due.
    let found = problems(DECLARED, "--!strict\n");
    let missing = with_code(&found, "h7/check_handler_missing");
    assert_eq!(missing.len(), 1, "{found:?}");
    assert_eq!(missing[0].0, "warn");
}
