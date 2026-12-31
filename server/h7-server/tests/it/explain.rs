//! `h7-server explain` (`h7 explain`): H7's codes, renamed and retired
//! names, an installed plugin's codes, and codes nobody knows.
#![allow(clippy::expect_used, clippy::unwrap_used)]

use h7_server::args::{Command, parse};
use h7_server::explain::{ExplainCommand, explain, list, nearest, render, render_list};

fn words(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

/// A home with one installed plugin, `git-sync`, that declares one code.
fn home_with_plugin() -> tempfile::TempDir {
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("plugins").join("git-sync");
    std::fs::create_dir_all(dir.join("src")).unwrap();
    std::fs::write(
        dir.join("plugin.toml"),
        "schema = 4\nname = \"git-sync\"\nversion = \"1.0.0\"\ndescription = \"syncs\"\n\
         [errors.no_remote]\ntitle = \"The remote is missing\"\n\
         message = \"No remote named {remote}. The push was skipped.\"\n\
         next = \"add the remote with git remote add\"\n\
         fix = \"check the remote before pushing\"\n\
         class = \"plugin\"\nseverity = \"warn\"\nfields = [\"remote\"]\n",
    )
    .unwrap();
    std::fs::write(dir.join("src/init.luau"), "--!strict\nreturn nil\n").unwrap();
    home
}

fn empty_home() -> tempfile::TempDir {
    tempfile::tempdir().unwrap()
}

#[test]
fn the_explain_command_parses() {
    let p = |args: &[&str]| parse(words(args)).map_err(|e| e.to_string());
    assert_eq!(
        p(&["explain", "h7/busy"]),
        Ok(Command::Explain(ExplainCommand::Code {
            code: "h7/busy".into(),
            json: false,
            home: None,
        }))
    );
    assert_eq!(
        p(&["explain", "--list", "wire", "--json", "--home", "h"]),
        Ok(Command::Explain(ExplainCommand::List {
            filter: Some("wire".into()),
            json: true,
            home: Some("h".into()),
        }))
    );
    assert_eq!(
        p(&["explain", "--list"]),
        Ok(Command::Explain(ExplainCommand::List {
            filter: None,
            json: false,
            home: None,
        }))
    );
    assert!(p(&["explain"]).is_err());
    assert!(p(&["explain", "a", "b"]).is_err());
    assert!(p(&["explain", "--nope", "a"]).is_err());
    assert!(p(&["explain", "a", "--home"]).is_err());
}

#[test]
fn a_core_code_prints_its_block() {
    let home = empty_home();
    let found = explain("h7/backend_limited", home.path()).unwrap();
    let text = render(&found);
    assert!(
        text.starts_with("h7/backend_limited: The backend's plan limit is hit\n"),
        "{text}"
    );
    assert!(
        text.contains("  class:  limit · error · you can fix it · try again later\n"),
        "{text}"
    );
    assert!(
        text.contains("  next:   wait until the limit resets, then try again\n"),
        "{text}"
    );
    assert!(
        text.contains("  doc:    The backend's last usage report"),
        "{text}"
    );
    assert!(text.contains("  was:    h7/limited\n"), "{text}");
    assert!(text.ends_with("  since:  0.6.0"), "{text}");
    // Every line fits in 80 columns and none ends in a space.
    for line in text.lines() {
        assert!(line.chars().count() <= 80, "{line}");
        assert_eq!(line, line.trim_end());
    }
}

#[test]
fn a_bare_name_is_an_h7_code() {
    let home = empty_home();
    let found = explain("busy", home.path()).unwrap();
    assert_eq!(found.asked, "h7/busy");
    assert_eq!(found.info.code, "h7/busy");
    assert_eq!(found.info.area, "core");
}

#[test]
fn a_renamed_code_says_so_then_explains_the_new_one() {
    let home = empty_home();
    let found = explain("h7/limited", home.path()).unwrap();
    assert_eq!(found.info.code, "h7/backend_limited");
    assert_eq!(found.info.renamed_to.as_deref(), Some("h7/backend_limited"));
    let text = render(&found);
    assert!(
        text.starts_with(
            "h7/limited was renamed to h7/backend_limited in 0.6.0.\n\n\
             h7/backend_limited: The backend's plan limit is hit\n"
        ),
        "{text}"
    );
}

#[test]
fn a_retired_05_code_says_when_it_went_and_what_replaced_it() {
    let home = empty_home();
    let found = explain("h7/git_denied", home.path()).unwrap();
    assert_eq!(found.info.retired.as_deref(), Some("0.6.0"));
    assert_eq!(found.info.class, None);
    assert_eq!(
        render(&found),
        "h7/git_denied was retired in 0.6.0.\n  \
         next:   use h7/tool_not_granted\n  \
         doc:    0.5 Git API: the plugin lacked the git permission."
    );
}

#[test]
fn a_plugin_code_is_read_from_its_installed_manifest() {
    let home = home_with_plugin();
    let found = explain("git-sync/no_remote", home.path()).unwrap();
    let info = &found.info;
    assert_eq!(info.code, "git-sync/no_remote");
    assert_eq!(info.area, "git-sync");
    assert_eq!(info.title, "The remote is missing");
    assert_eq!(info.fix, "check the remote before pushing");
    assert_eq!(info.class.as_deref(), Some("plugin"));
    assert_eq!(info.severity.as_deref(), Some("warn"));
    assert_eq!(info.fixer.as_deref(), Some("author"));
    assert_eq!(info.fields, vec!["remote"]);
    let text = render(&found);
    assert!(
        text.contains("  class:  plugin · warn · its plugin's author fixes it"),
        "{text}"
    );
    assert!(
        text.contains("  next:   add the remote with git remote add"),
        "{text}"
    );
    // Not installed: nobody knows it.
    let err = explain("git-sync/no_remote", empty_home().path()).unwrap_err();
    assert_eq!(err.code(), "h7/problems_unknown_code");
}

#[test]
fn a_plugin_name_never_leaves_the_plugins_folder() {
    let home = home_with_plugin();
    let err = explain("../no_remote", home.path()).unwrap_err();
    assert_eq!(err.code(), "h7/problems_unknown_code");
}

#[test]
fn an_unknown_code_names_the_nearest_codes() {
    let home = empty_home();
    let err = explain("h7/bsy", home.path()).unwrap_err();
    assert_eq!(err.code(), "h7/problems_unknown_code");
    assert!(err.message().contains("h7/bsy"), "{}", err.message());
    let next = err.next_step().unwrap();
    assert!(next.starts_with("did you mean h7/busy"), "{next}");
    assert!(next.contains("h7 explain --list"), "{next}");
    let near = nearest("h7/bsy", home.path());
    assert!(!near.is_empty() && near.len() <= 3, "{near:?}");
    assert_eq!(near[0], "h7/busy");
    // Nothing near: no guesses, only the step.
    let far = explain("h7/zzzzzzzzzzzzzzzzzzzzzzzzzzzzzz", home.path()).unwrap_err();
    assert!(!far.next_step().unwrap().contains("did you mean"));
}

#[test]
fn an_unknown_code_exits_2_and_a_usage_error_exits_1() {
    let home = empty_home();
    let err = explain("h7/bsy", home.path()).unwrap_err();
    assert_eq!(h7_server::exit_status(&err), 2);
    let usage = h7_errors::H7Error::from(h7_server::error::ServerError::Usage("bad".into()));
    assert_eq!(usage.code(), "h7/server_usage");
    assert_eq!(h7_server::exit_status(&usage), 1);
}

#[test]
fn list_by_area_owner_and_plugin() {
    let home = home_with_plugin();
    let wire = list(Some("wire"), home.path()).unwrap();
    assert!(!wire.is_empty());
    assert!(wire.iter().all(|i| i.area == "wire"), "{wire:?}");
    assert!(wire.iter().any(|i| i.code == "h7/wire_busy"));
    let text = render_list(&wire);
    assert_eq!(text.lines().count(), wire.len());
    assert!(text.lines().all(|l| l.starts_with("h7/wire_")), "{text}");

    let all_h7 = list(Some("h7"), home.path()).unwrap();
    assert_eq!(all_h7.len(), h7_errors::global().len());
    let plugin = list(Some("git-sync"), home.path()).unwrap();
    assert_eq!(plugin.len(), 1);
    let everything = list(None, home.path()).unwrap();
    assert_eq!(everything.len(), all_h7.len() + 1);
    assert!(list(Some("nothing-here"), home.path()).is_err());
}

#[test]
fn json_is_the_code_info_shape() {
    let home = empty_home();
    let found = explain("h7/limited", home.path()).unwrap();
    let json = serde_json::to_value(&found.info).unwrap();
    for key in [
        "code",
        "area",
        "title",
        "message",
        "next",
        "fix",
        "doc",
        "class",
        "severity",
        "fixer",
        "retry",
        "show",
        "fields",
        "since",
        "deprecated",
        "replaces",
        "renamed_to",
        "link",
        "caller_fault",
        "retired",
    ] {
        assert!(json.get(key).is_some(), "{key} missing from {json}");
    }
    assert_eq!(json["class"], "limit");
    assert_eq!(json["renamed_to"], "h7/backend_limited");
    assert_eq!(json["caller_fault"], false);
    // A link code says how the SDK treats it.
    let refused = explain("h7/wire_refused", home.path()).unwrap();
    assert_eq!(refused.info.link.as_deref(), Some("fatal"));
}

#[test]
fn the_help_lists_explain() {
    assert!(h7_server::explain::USAGE.contains("h7-server explain <code>"));
}
