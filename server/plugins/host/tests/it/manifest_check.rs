//! The layout check and the H7 lints on the cases in
//! `devtools/qa/fixtures/plugin-check/`, plus the cases that need files a fixture
//! cannot hold.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::{Path, PathBuf};

use h7_plugins_host::manifest::{Problem, check_dir};

fn cases_dir() -> PathBuf {
    let here = Path::new(env!("CARGO_MANIFEST_DIR"));
    here.ancestors()
        .find(|p| p.join("devtools").join("qa").join("fixtures").is_dir())
        .expect("the repo root, with devtools/qa/fixtures")
        .join("devtools")
        .join("qa")
        .join("fixtures")
        .join("plugin-check")
}

/// Whether `p` is the problem `want` describes: `<level> <code> <where>`.
fn matches(p: &Problem, want: &str) -> bool {
    let mut parts = want.splitn(3, ' ');
    let (level, code, at) = (
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
        parts.next().unwrap_or_default(),
    );
    if p.level.as_str() != level || p.code.as_str() != code {
        return false;
    }
    if let Some(key) = at.strip_prefix('@') {
        p.key.join(".") == key
    } else if let Some(words) = at.strip_prefix('~') {
        p.message.contains(words)
    } else {
        p.at.as_ref()
            .is_some_and(|(file, line, _)| format!("{file}:{line}") == at)
    }
}

#[test]
fn plugin_check_cases() {
    let dir = cases_dir();
    let mut cases: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.to_string_lossy().ends_with(".expected.json"))
        .collect();
    cases.sort();
    assert!(cases.len() >= 15, "found only {} cases", cases.len());
    let mut failures = Vec::new();
    for expected_path in &cases {
        let file = expected_path.file_name().unwrap().to_string_lossy();
        let case = file.trim_end_matches(".expected.json").to_string();
        let expected: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(expected_path).unwrap()).unwrap();
        let want: Vec<&str> = expected["problems"]
            .as_array()
            .unwrap()
            .iter()
            .map(|w| w.as_str().unwrap())
            .collect();
        let mut got = check_dir(&dir.join(&case));
        for w in &want {
            match got.iter().position(|p| matches(p, w)) {
                Some(i) => {
                    got.remove(i);
                }
                None => failures.push(format!("{case}: missing {w}")),
            }
        }
        for p in got {
            failures.push(format!("{case}: unexpected {p} (key {:?})", p.key));
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

/// A clean plugin folder in a temporary directory.
fn plugin(root: &Path, extra_manifest: &str) -> PathBuf {
    let dir = root.join("demo");
    for sub in ["src", "tests", "assets"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let manifest = format!(
        "schema = 3\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n{extra_manifest}"
    );
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    std::fs::write(dir.join("README.md"), "# demo\n").unwrap();
    std::fs::write(dir.join("CHANGELOG.md"), "## 0.1.0\n").unwrap();
    std::fs::write(dir.join("src").join("init.luau"), "--!strict\n").unwrap();
    std::fs::write(dir.join("tests").join("a.spec.luau"), "--!strict\n").unwrap();
    dir
}

fn layout_messages(dir: &Path) -> Vec<String> {
    check_dir(dir)
        .into_iter()
        .filter(|p| p.code.as_str() == "h7/check_layout")
        .map(|p| p.message)
        .collect()
}

#[test]
fn screenshots_have_a_size_limit_each_and_together() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    assert!(layout_messages(&dir).is_empty());
    let big = vec![0u8; (2 << 20) + 1];
    std::fs::write(dir.join("assets").join("big.png"), &big).unwrap();
    let messages = layout_messages(&dir);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("assets/big.png is 2048 KiB"),
        "{messages:?}"
    );
    std::fs::remove_file(dir.join("assets").join("big.png")).unwrap();
    let part = vec![0u8; (2 << 20) - 1];
    for n in 0..5 {
        std::fs::write(dir.join("assets").join(format!("{n}.gif")), &part).unwrap();
    }
    let messages = layout_messages(&dir);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(messages[0].contains("together"), "{messages:?}");
}

#[test]
fn an_oversized_source_file_is_reported_not_skipped() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    let mut text = String::from("--!strict\n");
    while text.len() <= 1 << 20 {
        text.push_str("-- padding padding padding padding padding padding\n");
    }
    std::fs::write(dir.join("src").join("big.luau"), text).unwrap();
    let messages = layout_messages(&dir);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("src/big.luau is over 1024 KiB"),
        "{messages:?}"
    );
}

/// The lint problems of `dir` (neither layout nor docs), as `<code>
/// <message>`.
fn lint_problems(dir: &Path) -> Vec<String> {
    check_dir(dir)
        .into_iter()
        .filter(|p| !matches!(p.code.as_str(), "h7/check_layout" | "h7/check_docs"))
        .map(|p| format!("{} {}", p.code.as_str(), p.message))
        .collect()
}

#[test]
fn notify_send_on_an_unknown_handle_is_not_a_session_send() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "[services]\nnotify = \"^2.0\"\n");
    let code =
        "--!strict\nlocal t = { n = h7:GetService(\"Notify\") }\nt.n:Send({ Text = \"hi\" })\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn a_thread_call_is_not_a_session_call_when_thread_is_declared() {
    // G4: `Thread:At(thread)` calls need the `thread` service, not 0.5's
    // sessions drive scope.
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "[services]\nthread = \"^1.0\"\n");
    let code = "--!strict\nlocal Thread = h7:GetService(\"Thread\")\nlocal t = Thread:At(\"h7://you/laptop/thread/t1\")\nt:SetModel(\"opus\")\nt:Send(\"hi\", {})\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert!(problems.is_empty(), "{problems:?}");
}

// An Invocation's or a Window's Session is nil without sessions read, so a
// plugin that reads `.Session` uses Sessions without GetService.
#[test]
fn reading_a_session_field_uses_sessions() {
    let root = tempfile::tempdir().unwrap();
    let extra = "[services]\ninput = \"^2.0\"\nsessions = { version = \"^2.0\", scopes = [\"read\"] }\n\
                 [commands.go]\ndescription = \"Go\"\n";
    let dir = plugin(root.path(), extra);
    let unused = |problems: &[String]| {
        problems
            .iter()
            .any(|p| p.starts_with("h7/check_service_unused"))
    };
    let code = "--!strict\nlocal Input = h7:GetService(\"Input\")\n\
                Input:Command({ Name = \"go\", Run = function(inv) print(inv.Session) end })\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert!(!unused(&problems), "{problems:?}");
    // A plugin that never reads a Session is still told.
    let code = "--!strict\nlocal Input = h7:GetService(\"Input\")\n\
                Input:Command({ Name = \"go\", Run = function(inv) print(inv.Window) end })\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert!(unused(&problems), "{problems:?}");
}

#[test]
fn a_semicolon_separates_table_fields() {
    let root = tempfile::tempdir().unwrap();
    let extra = "[services]\ninput = \"^2.0\"\n[commands.go]\ndescription = \"Go\"\n\
                 [commands.wt]\ndescription = \"Never registered\"\n";
    let dir = plugin(root.path(), extra);
    let code = "--!strict\nlocal Input = h7:GetService(\"Input\")\n\
                Input:Command({ Description = \"Go\"; Name = \"go\"; Run = function() end })\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].starts_with("h7/check_handler_missing"),
        "{problems:?}"
    );
}

#[test]
fn deeply_nested_unclosed_calls_are_checked_quickly() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "[services]\ninput = \"^2.0\"\n");
    let mut code = String::from("--!strict\nlocal Input = h7:GetService(\"Input\")\n");
    // About 1 MiB: a quadratic bracket scan would take minutes here.
    code.push_str(&"Input:Command({".repeat(60_000));
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let start = std::time::Instant::now();
    let _ = check_dir(&dir);
    assert!(start.elapsed().as_secs() < 30, "{:?}", start.elapsed());
}

#[test]
fn an_escaped_raw_colour_is_still_a_raw_colour() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    let code = "--!strict\nlocal RED = \"\\x23ff0000\"\nlocal _ = RED\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].starts_with("h7/check_raw_colour"),
        "{problems:?}"
    );
}

#[test]
fn links_are_refused() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    let target = root.path().join("outside.luau");
    std::fs::write(&target, "--!strict\n").unwrap();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&target, dir.join("src").join("x.luau")).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_file(&target, dir.join("src").join("x.luau")).is_ok();
    if !made {
        // Windows without the right to make links.
        return;
    }
    let messages = layout_messages(&dir);
    assert!(
        messages.iter().any(|m| m.contains("src/x.luau is a link")),
        "{messages:?}"
    );
}

#[test]
fn a_linked_src_folder_is_not_read() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    let outside = root.path().join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("init.luau"), "local x = \"#ff0000\"\n").unwrap();
    std::fs::remove_dir_all(dir.join("src")).unwrap();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(&outside, dir.join("src")).is_ok();
    #[cfg(windows)]
    let made = std::os::windows::fs::symlink_dir(&outside, dir.join("src")).is_ok();
    if !made {
        // Windows without the right to make links.
        return;
    }
    let messages = layout_messages(&dir);
    assert!(
        messages.iter().any(|m| m.contains("src is a link")),
        "{messages:?}"
    );
    let problems = lint_problems(&dir);
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn the_lints_skip_schema_2() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("demo");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(
        dir.join("plugin.toml"),
        "schema = 2\nname = \"demo\"\nversion = \"0.1.0\"\ndescription = \"d\"\n[h7]\napi = \"^1\"\n",
    )
    .unwrap();
    std::fs::write(dir.join("init.luau"), "local x = \"#ff0000\"\n").unwrap();
    let problems = check_dir(&dir);
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn a_git_file_at_the_root_is_allowed() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    std::fs::write(dir.join(".git"), "gitdir: ../.git/worktrees/demo\n").unwrap();
    let messages = layout_messages(&dir);
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn os_metadata_files_are_skipped_everywhere() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    std::fs::create_dir_all(dir.join("tests").join("snapshots")).unwrap();
    for sub in ["", "src", "tests", "tests/snapshots", "assets"] {
        for junk in [".DS_Store", "Thumbs.db", "desktop.ini"] {
            std::fs::write(dir.join(sub).join(junk), "x").unwrap();
        }
    }
    let messages = layout_messages(&dir);
    assert!(messages.is_empty(), "{messages:?}");
}

#[test]
fn colour_props_are_table_fields_in_a_ui_plugin() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    let code = "--!strict\nlocal Color = \"blue\"\nlocal t = { Track = \"Intro\" }\n\
                local _ = { Color, t }\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert!(problems.is_empty(), "{problems:?}");

    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "[services]\nui = \"^2.0\"\n");
    let code = "--!strict\nlocal _UI = h7:GetService(\"UI\")\nlocal Color = \"blue\"\n\
                local _ = { Text = Color, Color = \"blue\" }\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].starts_with("h7/check_raw_colour Color = \"blue\""),
        "{problems:?}"
    );
}

#[test]
fn only_a_single_local_binds_a_handle() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "[services]\ngit = \"^1.0\"\nchat = \"^2.0\"\n");
    let code = "--!strict\n\
                local Git, Chat = h7:GetService(\"Git\"), h7:GetService(\"Chat\")\n\
                Chat:AddWorktree(\"x\")\n\
                local One: any = h7:GetService(\"Git\")\n\
                One:AddWorktree(\"y\")\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems: Vec<Problem> = check_dir(&dir)
        .into_iter()
        .filter(|p| p.code.as_str() != "h7/check_layout")
        .collect();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert_eq!(problems[0].code.as_str(), "h7/check_scope_missing");
    assert_eq!(problems[0].at.as_ref().map(|a| a.1), Some(5));
}

#[test]
fn code_in_a_backtick_string_is_linted() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "[services]\ngit = \"^1.0\"\nchat = \"^2.0\"\n");
    let code = "--!strict\nlocal Git = h7:GetService(\"Git\")\n\
                local a = `{Git:AddWorktree(\"x\")}`\n\
                local b = `{h7:GetService(\"Chat\")} {h7:GetService(\"Notify\")}`\n\
                local _ = { a, b }\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let mut problems = lint_problems(&dir);
    problems.sort();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(
        problems[0].starts_with("h7/check_scope_missing"),
        "{problems:?}"
    );
    assert!(
        problems[1].starts_with("h7/plugin_service_undeclared"),
        "{problems:?}"
    );
}

#[test]
fn a_literal_with_more_after_it_is_dynamic() {
    let root = tempfile::tempdir().unwrap();
    let extra = "[services]\ninput = \"^2.0\"\nstorage = \"^2.0\"\n\
                 [commands.theme-dark]\ndescription = \"Dark\"\n";
    let dir = plugin(root.path(), extra);
    let code = "--!strict\nlocal Input = h7:GetService(\"Input\")\n\
                local Storage = h7:GetService(\"Storage\")\n\
                local name, id = \"dark\", \"1\"\n\
                Input:Command({ Name = \"theme-\" .. name, Run = function() end })\n\
                local _ = Storage:GetStore(\"cache-\" .. id)\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems: Vec<String> = lint_problems(&dir)
        .into_iter()
        .filter(|p| !p.starts_with("h7/check_scope_missing"))
        .collect();
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn a_method_definition_is_not_a_call() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    let code = "--!strict\nlocal Queue = {}\nlocal Panel = { a = {} }\n\
                function Queue:Send(msg: string) return msg end\n\
                function Panel.a:Resume() end\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn a_huge_store_version_is_one_short_problem() {
    let root = tempfile::tempdir().unwrap();
    let extra = "[services]\nstorage = \"^2.0\"\n\
                 [storage.stores.cache]\nscope = \"global\"\nversion = 4000000000\nschema = \"any\"\n";
    let dir = plugin(root.path(), extra);
    let code = "--!strict\nlocal Storage = h7:GetService(\"Storage\")\n\
                local _ = Storage:GetStore(\"cache\")\n\
                Storage:Migrate(\"cache\", 2, function(v) return v end)\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems: Vec<String> = lint_problems(&dir)
        .into_iter()
        .filter(|p| p.starts_with("h7/check_store_migration"))
        .collect();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].ends_with("for from = 1, 3, 4, 5, 6 and 3999999993 more"),
        "{problems:?}"
    );
}

#[test]
fn a_migration_from_0_takes_in_v1_data_and_one_from_the_version_is_refused() {
    let root = tempfile::tempdir().unwrap();
    let extra = "[services]\nstorage = \"^2.0\"\n\
                 [storage.stores.v1]\nscope = \"global\"\nversion = 1\nschema = \"any\"\n";
    let dir = plugin(root.path(), extra);
    let code = "--!strict\nlocal Storage = h7:GetService(\"Storage\")\n\
                Storage:Migrate(\"v1\", 0, function(v) return v end)\n\
                local _ = Storage:GetStore(\"v1\")\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems: Vec<String> = lint_problems(&dir)
        .into_iter()
        .filter(|p| p.starts_with("h7/check_store_migration"))
        .collect();
    assert!(problems.is_empty(), "{problems:?}");
    let code = code.replace("\"v1\", 0,", "\"v1\", 1,");
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems: Vec<String> = lint_problems(&dir)
        .into_iter()
        .filter(|p| p.starts_with("h7/check_store_migration"))
        .collect();
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(problems[0].contains("(0 to 0)"), "{problems:?}");
}

#[test]
fn a_module_name_outside_the_safe_set_is_refused_and_not_read() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    std::fs::write(
        dir.join("src").join("my mod.luau"),
        "local x = \"#ff0000\"\n",
    )
    .unwrap();
    let messages = layout_messages(&dir);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].starts_with("src/my mod.luau: a module's name is letters"),
        "{messages:?}"
    );
    let problems = lint_problems(&dir);
    assert!(problems.is_empty(), "{problems:?}");
}

/// A file name with terminal codes or a line break prints escaped. Windows
/// does not allow such names.
#[cfg(unix)]
#[test]
fn a_hostile_file_name_prints_escaped() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    let name = "x\u{1b}[2J\nerror forged: y.luau";
    std::fs::write(dir.join("src").join(name), "--!strict\n").unwrap();
    let problems = check_dir(&dir);
    assert!(!problems.is_empty());
    for p in &problems {
        let shown = p.to_string();
        assert!(
            !shown.contains('\u{1b}') && !shown.contains('\n'),
            "{shown:?}"
        );
    }
}

#[test]
fn a_problem_prints_its_file_escaped() {
    let mut p = Problem::core("demo", h7_errors::codes::CHECK_RAW_COLOUR, "m");
    p.at = Some(("src/a\u{1b}[2J\nb.luau".into(), 1, 2));
    let shown = p.to_string();
    assert!(
        shown.starts_with("src/a\\u{1b}[2J\\nb.luau:1:2: "),
        "{shown:?}"
    );
}

#[test]
fn map_keys_or_a_mode_unlike_plugin_toml_are_a_warning() {
    let root = tempfile::tempdir().unwrap();
    let extra = "[services]\ninput = \"^2.0\"\n\
                 [keys.go]\nkeys = [\"ctrl+g\"]\ndescription = \"Go\"\n\
                 [keys.same]\nkeys = [\"ctrl+s\", \"f5\"]\ndescription = \"Same\"\nmode = \"surface\"\n";
    let dir = plugin(root.path(), extra);
    let code = "--!strict\nlocal Input = h7:GetService(\"Input\")\n\
                Input:Map({ Action = \"go\", Keys = \"ctrl+x\", Mode = \"surface\", Run = function() end })\n\
                Input:Map({ Action = \"same\", Keys = \"f5\", Mode = \"surface\", Run = function() end })\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems: Vec<Problem> = check_dir(&dir)
        .into_iter()
        .filter(|p| p.code.as_str() == "h7/check_binding_differs")
        .collect();
    assert_eq!(problems.len(), 2, "{problems:?}");
    assert!(problems.iter().all(|p| p.level.as_str() == "warn"));
    assert!(problems[0].message.contains("\"ctrl+x\""), "{problems:?}");
    assert!(problems[1].message.contains("\"surface\""), "{problems:?}");
}

#[test]
fn a_declared_0_6_service_is_used_when_asked_for() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(
        root.path(),
        "[services]\nnotices = { version = \"^1.0\", why = \"says hello\" }\n",
    );
    let code = "--!strict\nlocal Notices = h7:GetService(\"Notices\")\nlocal _ = Notices\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert!(
        !problems
            .iter()
            .any(|p| p.starts_with("h7/plugin_service_undeclared")
                || p.starts_with("h7/check_service_unused")),
        "{problems:?}"
    );
}

#[test]
fn a_0_6_plugin_needs_no_entry_for_its_own_tables_nor_0_5_scopes() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(
        root.path(),
        "[services]\nplugins = { version = \"^1.0\", why = \"lists plugins\" }\n\
         [commands.manager]\ndescription = \"Read again\"\n",
    );
    let code = "--!strict\nlocal Plugins = h7:GetService(\"Plugins\")\n\
                local Input = h7:GetService(\"Input\")\n\
                local UI = h7:GetService(\"UI\")\n\
                local Tasks = h7:GetService(\"Tasks\")\n\
                Input:Command(\"manager\", function() Tasks:Spawn(function() Plugins:Log(\"x\"):Await() end) end)\n\
                local _ = UI\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems: Vec<_> = check_dir(&dir)
        .into_iter()
        .map(|p| format!("{} {}", p.code.as_str(), p.message))
        .filter(|p| {
            [
                "h7/plugin_service_undeclared",
                "h7/check_scope_missing",
                "h7/check_handler_missing",
                "h7/check_binding_undeclared",
            ]
            .iter()
            .any(|c| p.starts_with(c))
        })
        .collect();
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn a_schema_call_needs_a_scope_the_grant_holds_and_the_problem_names_it() {
    let root = tempfile::tempdir().unwrap();
    let code = "--!strict\nlocal Git = h7:GetService(\"Git\")\nlocal _ = Git:Status(\"/p\")\n\
                local _ = Git:AddWorktree(\"/p\", \"b\", \"/w\")\n\
                local _ = h7:GetService(\"Plugins\"):Install(\"x\")\n";
    let denied = |services: &str| -> Vec<String> {
        let dir = plugin(root.path(), services);
        std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
        lint_problems(&dir)
            .into_iter()
            .filter(|p| p.starts_with("h7/check_scope_missing"))
            .collect()
    };
    let none = denied("[services]\ngit = \"^1.0\"\nplugins = \"^1.0\"\n");
    assert_eq!(none.len(), 2, "{none:?}");
    assert!(
        none[0].contains("Git:AddWorktree needs scope \"write\" of git"),
        "{none:?}"
    );
    assert!(
        none[1].contains("Plugins:Install needs plugins:manage, which no plugin may hold"),
        "{none:?}"
    );
    let write = denied(
        "[services]\ngit = { version = \"^1.0\", scopes = [\"write\"] }\nplugins = \"^1.0\"\n",
    );
    assert_eq!(write.len(), 1, "{write:?}");
}

#[test]
fn the_0_6_local_tables_need_no_declaring_and_a_palette_holds_raw_colours() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    let code = "--!strict\nlocal UI = h7:GetService(\"UI\")\n\
                local Tasks = h7:GetService(\"Tasks\")\n\
                local Settings = h7:GetService(\"Settings\")\n\
                local Input = h7:GetService(\"Input\")\n\
                UI:Palette(\"ember\", { Label = \"ember\", Colors = { accent = \"#ff8f40\" } })\n\
                local _ = { Tasks, Settings, Input }\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert!(problems.is_empty(), "{problems:?}");
}

#[test]
fn a_raw_colour_outside_a_palette_is_still_refused_without_ui_declared() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    let code = "--!strict\nlocal UI = h7:GetService(\"UI\")\n\
                UI:Words(\"w\", { Label = \"#ff8f40\", Words = {} })\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert_eq!(problems.len(), 1, "{problems:?}");
    assert!(
        problems[0].starts_with("h7/check_raw_colour"),
        "{problems:?}"
    );
}

#[test]
fn plugins_export_needs_no_declaration() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    let code = "--!strict\nlocal Plugins = h7:GetService(\"Plugins\")\n\
                Plugins:Export({ Ease = function(x: number) return x end })\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = lint_problems(&dir);
    assert!(
        !problems
            .iter()
            .any(|p| p.starts_with("h7/plugin_service_undeclared")),
        "{problems:?}"
    );
}

/// The problems of `dir` with `code`, as `<level> <message>`.
fn coded(dir: &Path, code: &str) -> Vec<String> {
    check_dir(dir)
        .into_iter()
        .filter(|p| p.code.as_str() == code)
        .map(|p| format!("{} {}", p.level.as_str(), p.message))
        .collect()
}

#[test]
fn a_call_the_service_does_not_have_fails_and_the_problem_lists_its_calls() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "[services]\ngit = \"^1.0\"\n");
    let code = "--!strict\nlocal Git = h7:GetService(\"Git\")\n\
                local _ = Git:Statuss(\"/p\")\nlocal _ = Git:Status(\"/p\")\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let unknown = coded(&dir, "h7/check_method_unknown");
    assert_eq!(unknown.len(), 1, "{unknown:?}");
    assert!(
        unknown[0].starts_with("error Git:Statuss is not a call of Git; its calls are ")
            && unknown[0].contains("Status, Watch, Worktrees"),
        "{unknown:?}"
    );
}

#[test]
fn members_the_runtime_adds_are_calls_and_a_thread_is_reached_through_at() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(
        root.path(),
        "[services]\nplugins = \"^1.0\"\nthread = \"^1.0\"\n",
    );
    let code = "--!strict\nlocal Plugins = h7:GetService(\"Plugins\")\n\
                Plugins:Export({ Ease = function(x: number) return x end })\n\
                local _ = Plugins:Get(\"other\")\n\
                local Thread = h7:GetService(\"Thread\")\n\
                local _ = Thread:At(\"h7://you/laptop/thread/t1\")\n\
                Thread:Rename(\"notes\")\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let unknown = coded(&dir, "h7/check_method_unknown");
    assert_eq!(
        unknown,
        ["error Thread calls go to one actor: call Thread:At(address):Rename(..)"]
    );
}

#[test]
fn commands_and_keys_match_their_handlers_both_ways() {
    let root = tempfile::tempdir().unwrap();
    let extra = "[commands.go]\ndescription = \"Go\"\n\
                 [commands.wt]\ndescription = \"No handler\"\n\
                 [keys.next]\nkeys = [\"ctrl+k\"]\ndescription = \"Next\"\n\
                 [keys.prev]\nkeys = [\"ctrl+p\"]\ndescription = \"No handler\"\n";
    let dir = plugin(root.path(), extra);
    let code = "--!strict\nlocal Input = h7:GetService(\"Input\")\n\
                Input:Command(\"go\", function() end)\n\
                Input:Key(\"next\", function() end)\n\
                Input:Command(\"ghost\", function() end)\n\
                Input:Key(\"jump\", function() end)\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let undeclared: Vec<(String, u32)> = check_dir(&dir)
        .into_iter()
        .filter(|p| p.code.as_str() == "h7/check_binding_undeclared")
        .map(|p| (p.level.as_str().to_string(), p.at.unwrap().1))
        .collect();
    assert_eq!(
        undeclared,
        [("error".to_string(), 5), ("error".to_string(), 6)]
    );
    let missing: Vec<(String, String)> = check_dir(&dir)
        .into_iter()
        .filter(|p| p.code.as_str() == "h7/check_handler_missing")
        .map(|p| (p.level.as_str().to_string(), p.key.join(".")))
        .collect();
    assert_eq!(
        missing,
        [
            ("error".to_string(), "commands.wt".to_string()),
            ("error".to_string(), "keys.prev".to_string()),
        ]
    );
}

#[test]
fn a_completer_needs_a_declared_command_with_an_arg_it_completes() {
    let root = tempfile::tempdir().unwrap();
    let extra = "[commands.review]\ndescription = \"Review\"\n\
                 [commands.review.args.target]\nkind = \"choice\"\ncomplete = true\n\
                 [commands.go]\ndescription = \"Go\"\n";
    let dir = plugin(root.path(), extra);
    let code = "--!strict\nlocal Input = h7:GetService(\"Input\")\n\
                Input:Command(\"review\", function() end)\n\
                Input:Command(\"go\", function() end)\n\
                Input:Complete(\"review\", function() return {} end)\n\
                Input:Complete(\"go\", function() return {} end)\n\
                Input:Complete(\"ghost\", function() return {} end)\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let undeclared: Vec<(String, u32)> = check_dir(&dir)
        .into_iter()
        .filter(|p| p.code.as_str() == "h7/check_binding_undeclared")
        .map(|p| (p.level.as_str().to_string(), p.at.unwrap().1))
        .collect();
    assert_eq!(
        undeclared,
        [("warn".to_string(), 6), ("error".to_string(), 7)]
    );
}

#[test]
fn tools_are_active_and_each_declared_tool_needs_a_handler() {
    let root = tempfile::tempdir().unwrap();
    let extra = "[services]\ntools = { version = \"^1.0\", scopes = [\"register\"] }\n\
                 [tools.status]\ndescription = \"The status\"\n\
                 [tools.count]\ndescription = \"No handler\"\n";
    let dir = plugin(root.path(), extra);
    let code = "--!strict\nlocal Tools = h7:GetService(\"Tools\")\n\
                Tools:Handle(\"status\", function() return \"ok\" end)\n\
                Tools:Handle(\"ghost\", function() return \"ok\" end)\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    let problems = check_dir(&dir);
    // Plugin tools run now (plugin API v3 14.1): nothing is parked.
    assert!(
        problems
            .iter()
            .all(|p| p.code.as_str() != "h7/check_parked"),
        "{problems:?}"
    );
    assert!(
        problems
            .iter()
            .all(|p| p.code.as_str() != "h7/check_method_unknown"),
        "Handle is the runtime's: {problems:?}"
    );
    let undeclared: Vec<(String, u32)> = (problems.iter())
        .filter(|p| p.code.as_str() == "h7/check_binding_undeclared")
        .map(|p| (p.level.as_str().to_string(), p.at.clone().unwrap().1))
        .collect();
    assert_eq!(undeclared, [("error".to_string(), 4)]);
    let missing: Vec<(String, String)> = (problems.iter())
        .filter(|p| p.code.as_str() == "h7/check_handler_missing")
        .map(|p| (p.level.as_str().to_string(), p.key.join(".")))
        .collect();
    assert_eq!(missing, [("error".to_string(), "tools.count".to_string())]);
}

#[test]
fn a_parked_capability_is_an_error_from_the_version_that_refuses_it() {
    use h7_plugins_host::manifest::{PARKED_REFUSES_FROM, Severity, parked_level};
    let v = |s: &str| semver::Version::parse(s).unwrap();
    assert_eq!(PARKED_REFUSES_FROM, v("0.7.0"));
    assert_eq!(parked_level(&v("0.6.0-dev")), Severity::Warn);
    assert_eq!(parked_level(&v("0.6.5")), Severity::Warn);
    assert_eq!(parked_level(&v("0.7.0-dev")), Severity::Error);
    assert_eq!(parked_level(&v("0.7.1")), Severity::Error);
}

/// Two codes for the code passes (error codes spec 8.5): `no_remote`,
/// which took over `remote_missing`, and `push_failed`.
const CODES: &str = "\
[errors.no_remote]
title = \"The remote is missing\"
message = \"No remote named {remote}\"
next = \"add the remote with git remote add\"
class = \"state\"
severity = \"warn\"
fixer = \"person\"
fields = [\"remote\"]
replaces = [\"remote_missing\"]

[errors.push_failed]
title = \"The push failed\"
message = \"The push failed\"
fix = \"read the push's output before reporting it\"
class = \"plugin\"
severity = \"error\"
";

/// A schema 4 plugin `name` in `root` with `extra` in its manifest and
/// `code` as its `src/init.luau`.
fn api3_plugin(root: &Path, name: &str, extra: &str, code: &str) -> PathBuf {
    let dir = root.join(name);
    for sub in ["src", "tests"] {
        std::fs::create_dir_all(dir.join(sub)).unwrap();
    }
    let manifest =
        format!("schema = 4\nname = \"{name}\"\nversion = \"1.0.0\"\ndescription = \"d\"\n{extra}");
    std::fs::write(dir.join("plugin.toml"), manifest).unwrap();
    std::fs::write(dir.join("README.md"), format!("# {name}\n")).unwrap();
    std::fs::write(dir.join("CHANGELOG.md"), "## 1.0.0\n").unwrap();
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    std::fs::write(dir.join("tests").join("a.spec.luau"), "--!strict\n").unwrap();
    dir
}

/// Raises both of [`CODES`], so neither is unused.
const RAISES_BOTH: &str = "--!strict\n\
    local function a() error(h7:Error(\"no_remote\", { remote = \"o\" })) end\n\
    local function b() error(h7:Error(\"demo/push_failed\")) end\n";

/// The code-pass problems of `dir`, as `<level> <code> <message>`.
fn code_passes(dir: &Path) -> Vec<String> {
    check_dir(dir)
        .into_iter()
        .filter(|p| p.code.as_str().starts_with("h7/check_code_"))
        .map(|p| format!("{} {} {}", p.level.as_str(), p.code.as_str(), p.message))
        .collect()
}

#[test]
fn an_errors_entry_without_its_keys_or_against_the_rules_is_manifest_invalid() {
    let root = tempfile::tempdir().unwrap();
    let bad = "[errors.bad]\ntitle = \"Bad\"\nmessage = \"Bad {thing}\"\nclass = \"input\"\n\
               severity = \"fatal\"\nfixer = \"person\"\nnext = \"n\"\n";
    let dir = api3_plugin(root.path(), "demo", bad, "--!strict\n");
    let invalid: Vec<String> = check_dir(&dir)
        .into_iter()
        .filter(|p| p.code.as_str() == "h7/manifest_invalid")
        .map(|p| p.key.join("."))
        .collect();
    assert!(
        invalid.iter().any(|k| k.starts_with("errors.bad")),
        "{invalid:?}"
    );
}

#[test]
fn h7_error_names_a_declared_code() {
    let root = tempfile::tempdir().unwrap();
    let code = format!("{RAISES_BOTH}local function c() error(h7:Error(\"missing\")) end\n");
    let dir = api3_plugin(root.path(), "demo", CODES, &code);
    assert_eq!(
        code_passes(&dir),
        [
            "error h7/check_code_undeclared h7:Error(\"missing\"): plugin.toml declares no [errors.missing]"
        ]
    );
}

#[test]
fn a_matched_code_is_h7s_the_plugins_own_or_a_dependencys() {
    let root = tempfile::tempdir().unwrap();
    let dep_codes = "[exports]\nversion = \"1.0.0\"\n\n[errors.gone]\ntitle = \"Gone\"\n\
                     message = \"Gone\"\nfix = \"f\"\nclass = \"plugin\"\nseverity = \"error\"\n";
    api3_plugin(
        root.path(),
        "dep",
        dep_codes,
        "--!strict\nlocal function a() error(h7:Error(\"gone\")) end\n",
    );
    let code = format!(
        "{RAISES_BOTH}\
         local function m(err: any): boolean\n\
         \treturn h7:Is(err, \"h7/git_not_repo\") or h7:Is(err, \"no_remote\")\n\
         \t\tor err.code == \"dep/gone\" or \"demo/push_failed\" == err.code\n\
         \t\tor h7:Is(err, \"h7/no_such_code\") or err.code == \"dep/nope\"\n\
         \t\tor err.code ~= \"other/x\" or h7:Is(err, \"h7/git_denied\")\n\
         \t\tor ev.code == \"KeyA\" or err.code == \"h7/\" .. tail\n\
         end\n"
    );
    let extra = format!("[dependencies]\ndep = \"^1.0\"\n\n{CODES}");
    let dir = api3_plugin(root.path(), "demo", &extra, &code);
    assert_eq!(
        code_passes(&dir),
        [
            "error h7/check_code_unknown h7:Is(err, \"h7/no_such_code\") names h7/no_such_code, \
             which nobody declares: H7 declares no such code",
            "error h7/check_code_unknown a compared code \"dep/nope\" names dep/nope, \
             which nobody declares: dep declares no code nope",
            "error h7/check_code_unknown a compared code \"other/x\" names other/x, \
             which nobody declares: other is not a dependency in plugin.toml, so its codes are not known here",
            "error h7/check_code_unknown h7:Is(err, \"h7/git_denied\") names h7/git_denied, \
             which nobody declares: H7 retired it in 0.6.0; match h7/tool_not_granted instead",
        ]
    );
}

#[test]
fn a_dependency_not_beside_the_plugin_is_not_judged() {
    let root = tempfile::tempdir().unwrap();
    let code =
        format!("{RAISES_BOTH}local function m(err: any) return h7:Is(err, \"dep/x\") end\n");
    let extra = format!("[dependencies]\ndep = \"^1.0\"\n\n{CODES}");
    let dir = api3_plugin(root.path(), "demo", &extra, &code);
    assert_eq!(code_passes(&dir), Vec::<String>::new());
}

#[test]
fn a_health_item_names_a_declared_code_or_an_h7_code() {
    let root = tempfile::tempdir().unwrap();
    let dir = api3_plugin(root.path(), "demo", CODES, RAISES_BOTH);
    let health = "--!strict\n\
        return function()\n\
        \treturn {\n\
        \t\t{ Level = \"ok\", Text = \"fine\" },\n\
        \t\t{ Level = \"warn\", Text = \"no remote\", Code = \"no_remote\" },\n\
        \t\t{ Level = \"error\", Text = \"not a repo\", Code = \"h7/git_not_repo\" },\n\
        \t\t{ Level = \"error\", Text = \"x\", Code = \"offline\" },\n\
        \t\t{ Level = \"error\", Text = \"y\", Code = \"other/down\" },\n\
        \t}\n\
        end\n";
    std::fs::write(dir.join("src").join("health.luau"), health).unwrap();
    assert_eq!(
        code_passes(&dir),
        [
            "error h7/check_code_undeclared a health item's Code = \"offline\": plugin.toml declares no [errors.offline]",
            "error h7/check_code_foreign a health item's Code = \"other/down\" names another owner's code; \
             use one of demo's own codes, or an h7/ code it received",
        ]
    );
}

#[test]
fn a_renamed_code_warns_and_names_the_new_code() {
    let root = tempfile::tempdir().unwrap();
    let code = format!(
        "{RAISES_BOTH}\
         local function m(err: any): boolean\n\
         \treturn h7:Is(err, \"h7/api_mismatch\") or h7:Is(err, \"remote_missing\")\n\
         end\n\
         local function r() error(h7:Error(\"remote_missing\")) end\n"
    );
    let dir = api3_plugin(root.path(), "demo", CODES, &code);
    assert_eq!(
        code_passes(&dir),
        [
            "warn h7/check_code_renamed h7:Is(err, \"h7/api_mismatch\") names h7/api_mismatch, \
             which is now h7/plugin_api_mismatch; use h7/plugin_api_mismatch",
            "warn h7/check_code_renamed h7:Is(err, \"remote_missing\") names demo/remote_missing, \
             which is now demo/no_remote; use demo/no_remote",
            "warn h7/check_code_renamed h7:Error(\"remote_missing\") names an old name of \
             demo/no_remote; use demo/no_remote",
        ]
    );
}

#[test]
fn a_table_or_h7_error_with_another_owners_code_is_foreign() {
    let root = tempfile::tempdir().unwrap();
    let code = format!(
        "{RAISES_BOTH}\
         local function a() return {{ code = \"h7/git_failed\", message = \"m\" }} end\n\
         local function b() return {{ [\"code\"] = \"git/no_repo\" }} end\n\
         local function c() return {{ code = \"demo/push_failed\", nested = {{ code = 1 }} }} end\n\
         local function d() error(h7:Error(\"git/no_repo\")) end\n"
    );
    let dir = api3_plugin(root.path(), "demo", CODES, &code);
    let found = code_passes(&dir);
    assert_eq!(found.len(), 3, "{found:?}");
    assert!(
        found[0].starts_with("error h7/check_code_foreign a table sets code = \"h7/git_failed\""),
        "{found:?}"
    );
    assert!(
        found[1].starts_with("error h7/check_code_foreign a table sets code = \"git/no_repo\""),
        "{found:?}"
    );
    assert_eq!(
        found[2],
        "error h7/check_code_foreign h7:Error(\"git/no_repo\") makes another owner's code; \
         h7:Error makes only demo's own codes"
    );
}

#[test]
fn a_declared_code_never_raised_warns_unless_a_code_is_not_a_literal() {
    let root = tempfile::tempdir().unwrap();
    let code = "--!strict\nlocal function a() error(h7:Error(\"no_remote\")) end\n";
    let dir = api3_plugin(root.path(), "demo", CODES, code);
    let unused: Vec<String> = check_dir(&dir)
        .into_iter()
        .filter(|p| p.code.as_str() == "h7/check_code_unused")
        .map(|p| format!("{} {}", p.level.as_str(), p.key.join(".")))
        .collect();
    assert_eq!(unused, ["warn errors.push_failed"]);
    // The four-argument Notices:Raise names the code in full.
    let code = format!(
        "{code}local Notices = h7:GetService(\"Notices\")\n\
         Notices:Raise(\"error\", \"demo/push_failed\", \"m\", \"n\")\n"
    );
    std::fs::write(dir.join("src").join("init.luau"), &code).unwrap();
    assert_eq!(code_passes(&dir), Vec::<String>::new());
    // A code built at run time could be any of them.
    let code = "--!strict\nlocal function a(name: string) error(h7:Error(name)) end\n";
    std::fs::write(dir.join("src").join("init.luau"), code).unwrap();
    assert_eq!(code_passes(&dir), Vec::<String>::new());
}

#[test]
fn the_coded_fixture_passes_the_code_passes() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/plugins/coded");
    assert_eq!(code_passes(&dir), Vec::<String>::new());
}

const KIRO: &str = "[backend]\nid = \"kiro\"\nname = \"Kiro\"\nkind = \"cli\"\nprotocol = \"acp\"\n\n[install]\nprogram = \"kiro-cli\"\nargs = [\"acp\"]\n";
const PRESET_SCOPE: &str = "[services]\nbackends = { version = \"^1\", scopes = [\"preset\"] }\n";

#[test]
fn presets_and_model_lists_are_data_and_a_preset_needs_its_scope() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), PRESET_SCOPE);
    std::fs::create_dir_all(dir.join("backends")).unwrap();
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(dir.join("backends").join("kiro.toml"), KIRO).unwrap();
    std::fs::write(
        dir.join("models").join("kiro.toml"),
        "[[models]]\nid = \"k1\"\nname = \"K1\"\ncontext = 1000\nmax_output = 100\n",
    )
    .unwrap();
    assert!(
        layout_messages(&dir).is_empty(),
        "{:?}",
        layout_messages(&dir)
    );

    // Code under backends/ is refused: a backend is data.
    std::fs::write(dir.join("backends").join("kiro.luau"), "--!strict\n").unwrap();
    let messages = layout_messages(&dir);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("backends/kiro.luau")
            && messages[0].contains("cannot add a backend with code"),
        "{messages:?}"
    );
    std::fs::remove_file(dir.join("backends").join("kiro.luau")).unwrap();

    // A preset that the parser refuses, or named after another id.
    std::fs::write(dir.join("backends").join("other.toml"), KIRO).unwrap();
    std::fs::write(dir.join("models").join("bad.toml"), "models = []\n").unwrap();
    let messages = layout_messages(&dir);
    assert_eq!(messages.len(), 2, "{messages:?}");
    assert!(
        messages.iter().any(|m| m.contains("backends/other.toml")),
        "{messages:?}"
    );
    assert!(
        messages.iter().any(|m| m.contains("models/bad.toml")),
        "{messages:?}"
    );
}

#[test]
fn a_preset_without_the_scope_is_reported() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    std::fs::create_dir_all(dir.join("backends")).unwrap();
    std::fs::write(dir.join("backends").join("kiro.toml"), KIRO).unwrap();
    let messages = layout_messages(&dir);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("scopes = [\"preset\"]"),
        "{messages:?}"
    );
}

#[test]
fn a_model_list_needs_the_backends_service() {
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "");
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(
        dir.join("models").join("acp.toml"),
        "[[models]]\nid = \"k1\"\nname = \"K1\"\ncontext = 1000\nmax_output = 100\n",
    )
    .unwrap();
    let messages = layout_messages(&dir);
    assert_eq!(messages.len(), 1, "{messages:?}");
    assert!(
        messages[0].contains("declare the backends service"),
        "{messages:?}"
    );
    // The basic scope is enough.
    let root = tempfile::tempdir().unwrap();
    let dir = plugin(root.path(), "[services]\nbackends = { version = \"^1\" }\n");
    std::fs::create_dir_all(dir.join("models")).unwrap();
    std::fs::write(
        dir.join("models").join("acp.toml"),
        "[[models]]\nid = \"k1\"\nname = \"K1\"\ncontext = 1000\nmax_output = 100\n",
    )
    .unwrap();
    assert!(
        layout_messages(&dir).is_empty(),
        "{:?}",
        layout_messages(&dir)
    );
}
