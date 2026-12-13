//! The first-party plugins of the default registry (`h7-plugins/plugins-source/`), each run the
//! way a user who installed it would: copied whole into a temporary home and approved, against
//! the fake backend. H7 ships none of them; they are optional installs.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use h7_protocol::event::AgentEvent;
use h7_server::plugins::PluginHost;
use mlua::{Lua, Table};
use serde_json::json;
use support::{FIRST_PARTY, Harness};

/// A run that compiles a small crate gets this long on a slow CI machine.
const BUILD_WAIT: Duration = Duration::from_secs(240);

/// Polls `found` until it returns a value, for at most `within`; `what` explains a timeout.
async fn eventually<T>(
    what: impl Fn() -> String,
    within: Duration,
    mut found: impl FnMut() -> Option<T>,
) -> T {
    let deadline = Instant::now() + within;
    loop {
        if let Some(value) = found() {
            return value;
        }
        assert!(Instant::now() < deadline, "waiting for {}", what());
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Every notice of the session, whatever its level, oldest first.
fn all_notices(h: &Harness, session: &str) -> Vec<String> {
    h.events
        .lock()
        .unwrap()
        .get(session)
        .into_iter()
        .flatten()
        .filter_map(|e| match e {
            AgentEvent::Notice { text, .. } => Some(support::unnamed(text)),
            _ => None,
        })
        .collect()
}

fn notice_matching(h: &Harness, session: &str, pattern: &str) -> Option<String> {
    all_notices(h, session)
        .into_iter()
        .find(|n| n.contains(pattern))
}

fn write(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

mod tests_plugin {
    use super::*;

    /// A crate with one passing and one failing test, alone in its workspace.
    fn demo_crate(dir: &Path) {
        write(
            dir,
            "Cargo.toml",
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n",
        );
        write(
            dir,
            "src/lib.rs",
            r#"pub fn add(a: i32, b: i32) -> i32 { a + b }

#[cfg(test)]
mod tests {
    #[test]
    fn adds() { assert_eq!(super::add(2, 2), 4); }

    #[test]
    fn breaks() { assert_eq!(super::add(2, 2), 5, "two and two"); }
}
"#,
        );
    }

    #[tokio::test]
    async fn runs_cargo_tests_reports_failures_and_hands_them_to_the_agent() {
        let h = Harness::start_first_party(&["tests"]).await;
        let dir = h.project_dir();
        demo_crate(&dir);
        let s = h.session_in(&dir).await;

        h.run_command(&s, "test", "which").await.unwrap();
        let which = h.last_notice(&s).await;
        assert!(
            which.contains("cargo test") && which.contains("detected in"),
            "{which}"
        );

        // Its own target folder: the build lock of the cargo running this test stays out of it.
        h.run_command(&s, "test", "use cargo test --target-dir target")
            .await
            .unwrap();
        h.run_command(&s, "test", "").await.unwrap();
        let done = eventually(
            || format!("the test run; the notices: {:?}", all_notices(&h, &s)),
            BUILD_WAIT,
            || notice_matching(&h, &s, "✗"),
        )
        .await;
        assert!(done.starts_with("✗ 1 failed"), "{done}");
        assert!(done.contains("tests::breaks"), "{done}");
        h.wait_status(&s, |segs| segs.iter().any(|seg| seg.text == "✗ 1 failed"))
            .await;

        h.run_command(&s, "test", "fix").await.unwrap();
        let events = h
            .wait_event(&s, |e| {
                matches!(e, AgentEvent::UserMessage { text, .. } if text.starts_with("From the tests plugin"))
            })
            .await;
        let sent = events
            .iter()
            .rev()
            .find_map(|e| match e {
                AgentEvent::UserMessage { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        assert!(sent.contains("### tests::breaks"), "{sent}");
        assert!(sent.contains("two and two"), "{sent}");
        assert!(!sent.contains("tests::adds"), "{sent}");

        // The agent's tool: structured, and narrowed by the filter.
        let result = PluginHost::call_tool(
            &*h.manager,
            Some(&s),
            "run_tests",
            json!({ "filter": "adds" }),
        )
        .await;
        assert!(!result.is_error, "{}", result.text);
        let value: serde_json::Value = serde_json::from_str(&result.text).unwrap();
        assert_eq!(value["ok"], true, "{value}");
        assert_eq!(value["passed"], 1, "{value}");
        assert_eq!(value["failed"], 0, "{value}");
        assert_eq!(value["failures"], json!([]), "{value}");

        let result = PluginHost::call_tool(&*h.manager, Some(&s), "run_tests", json!({})).await;
        let value: serde_json::Value = serde_json::from_str(&result.text).unwrap();
        assert_eq!(value["ok"], false, "{value}");
        assert_eq!(value["failures"][0]["name"], "tests::breaks", "{value}");
        assert!(
            value["failures"][0]["output"]
                .as_str()
                .unwrap()
                .contains("two and two"),
            "{value}"
        );

        // A saved change reruns the tests while watching.
        h.run_command(&s, "test", "watch").await.unwrap();
        assert!(h.last_notice(&s).await.starts_with("watching "));
        std::fs::write(
            dir.join("src/lib.rs"),
            "#[cfg(test)]\nmod tests {\n    #[test]\n    fn adds() {}\n}\n",
        )
        .unwrap();
        let rerun = eventually(
            || format!("the rerun; the notices: {:?}", all_notices(&h, &s)),
            BUILD_WAIT,
            || notice_matching(&h, &s, "✓ 1 passed"),
        )
        .await;
        assert!(rerun.starts_with("✓ 1 passed ("), "{rerun}");
        h.run_command(&s, "test", "watch").await.unwrap();
        assert_eq!(h.last_notice(&s).await, "stopped watching");

        h.run_command(&s, "test", "use").await.unwrap();
        h.run_command(&s, "test", "which").await.unwrap();
        assert!(h.last_notice(&s).await.contains("detected in"));
        h.finish().await;
    }

    #[tokio::test]
    async fn detects_each_runner_from_the_project_files() {
        let h = Harness::start_first_party(&["tests"]).await;
        let cases: [(&[(&str, &str)], &str); 7] = [
            (
                &[("package.json", r#"{ "scripts": { "test": "jest" } }"#)],
                "npm test",
            ),
            (
                &[
                    ("package.json", r#"{ "scripts": { "test": "vitest run" } }"#),
                    ("pnpm-lock.yaml", ""),
                ],
                "pnpm test",
            ),
            (
                &[
                    ("package.json", r#"{ "scripts": { "test": "jest" } }"#),
                    ("yarn.lock", ""),
                ],
                "yarn test",
            ),
            (
                &[("go.mod", "module example.invalid/demo\n")],
                "go test ./...",
            ),
            (
                &[("pyproject.toml", "[tool.pytest.ini_options]\n")],
                "pytest",
            ),
            (
                &[("Makefile", "build:\n\ttrue\ntest:\n\ttrue\n")],
                "make test",
            ),
            // npm init's placeholder script is no test command; the Makefile is.
            (
                &[
                    (
                        "package.json",
                        r#"{ "scripts": { "test": "echo \"Error: no test specified\" && exit 1" } }"#,
                    ),
                    ("Makefile", "test:\n\ttrue\n"),
                ],
                "make test",
            ),
        ];
        for (files, expected) in cases {
            let dir = h.project_dir();
            for (name, text) in files {
                write(&dir, name, text);
            }
            let s = h.session_in(&dir).await;
            h.run_command(&s, "test", "which").await.unwrap();
            let which = h.last_notice(&s).await;
            assert!(
                which.starts_with(&format!("{expected} in ")),
                "{files:?}: {which}"
            );
        }

        // A sub-folder finds the project's file above it, up to the project root.
        let dir = h.project_dir();
        write(&dir, "go.mod", "module example.invalid/demo\n");
        std::fs::create_dir_all(dir.join("pkg/inner")).unwrap();
        let s = h.session_in(&dir.join("pkg/inner")).await;
        h.run_command(&s, "test", "which").await.unwrap();
        assert!(h.last_notice(&s).await.starts_with("go test ./... in "));
        h.finish().await;
    }

    #[tokio::test]
    async fn explains_a_missing_command_and_a_program_outside_the_grant() {
        let h = Harness::start_first_party(&["tests"]).await;
        let s = h.session_in(&h.project_dir()).await;
        let error = h.run_command(&s, "test", "").await.unwrap_err();
        assert!(error.message.contains("no test command found"), "{error:?}");

        h.run_command(&s, "test", "use git status").await.unwrap();
        let error = h.run_command(&s, "test", "").await.unwrap_err();
        assert!(
            error
                .message
                .contains("git is not in the tests plugin's exec grant"),
            "{error:?}"
        );
        let error = h
            .run_command(&s, "test", "use cargo \"test")
            .await
            .unwrap_err();
        assert!(error.message.contains("unclosed"), "{error:?}");
        h.finish().await;
    }

    /// `lib/parse.luau` on its own, as a library would load it.
    fn parser() -> (Lua, Table) {
        let lua = h7_plugin::sandbox::new_state().unwrap();
        let source = std::fs::read_to_string(format!("{FIRST_PARTY}tests/lib/parse.luau")).unwrap();
        let parse: Table = lua.load(source).set_name("=parse").eval().unwrap();
        (lua, parse)
    }

    /// Feeds `output` line by line and returns the result as JSON.
    fn parsed(output: &str, code: Option<i64>) -> serde_json::Value {
        let (lua, parse) = parser();
        let run: mlua::Function = lua
            .load(
                r#"local parse, output, code = ...
                local p = parse.new()
                for _, line in string.split(output, "\n") do p:line(line) end
                local r = p:finish(code)
                r.headline = parse.headline(r)
                r.report = parse.report(r, "the command", 8192)
                return r"#,
            )
            .into_function()
            .unwrap();
        let result: mlua::Value = run.call((parse, output, code)).unwrap();
        let json: serde_json::Value = mlua::LuaSerdeExt::from_value(&lua, result).unwrap();
        json
    }

    fn names(result: &serde_json::Value) -> Vec<String> {
        result["failures"]
            .as_array()
            .map(|list| {
                list.iter()
                    .map(|f| f["name"].as_str().unwrap().to_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn parses_cargo_output_across_test_binaries() {
        let output = "\x1b[32m   Compiling\x1b[0m demo v0.1.0 (/work/demo)\n\
            running 3 tests\n\
            test tests::adds ... ok\n\
            test tests::breaks ... FAILED\n\
            test tests::slow ... ignored\n\
            \n\
            failures:\n\
            \n\
            ---- tests::breaks stdout ----\n\
            \n\
            thread 'tests::breaks' panicked at src/lib.rs:9:5:\n\
            assertion `left == right` failed: two and two\n\
            \x20 left: 4\n\
            \x20right: 5\n\
            \n\
            \n\
            failures:\n\
            \x20   tests::breaks\n\
            \n\
            test result: FAILED. 1 passed; 1 failed; 1 ignored; 0 measured; 0 filtered out; finished in 0.00s\n\
            \n\
            running 2 tests\n\
            test it_works ... ok\n\
            test other ... ok\n\
            \n\
            test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n\
            error: test failed, to rerun pass `--lib`";
        let r = parsed(output, Some(101));
        assert_eq!(r["runner"], "cargo");
        assert_eq!(
            (
                r["passed"].clone(),
                r["failed"].clone(),
                r["ignored"].clone()
            ),
            (json!(3), json!(1), json!(1))
        );
        assert_eq!(names(&r), ["tests::breaks"]);
        let lines = r["failures"][0]["lines"].as_array().unwrap();
        assert_eq!(
            lines.first().unwrap(),
            "thread 'tests::breaks' panicked at src/lib.rs:9:5:"
        );
        assert_eq!(lines.last().unwrap(), " right: 5");
        assert_eq!(r["ok"], false);
        assert_eq!(r["broken"], false);
        assert_eq!(r["headline"], "✗ 1 failed");
        let report = r["report"].as_str().unwrap();
        assert!(
            report.starts_with("`the command`: 1 failed, 3 passed."),
            "{report}"
        );
        assert!(
            report.contains("### tests::breaks\n```\nthread"),
            "{report}"
        );
    }

    #[test]
    fn a_build_error_is_reported_as_broken_with_the_diagnostic() {
        let output = "   Compiling demo v0.1.0 (/work/demo)\n\
            error[E0425]: cannot find value `y` in this scope\n\
            \x20--> src/lib.rs:1:30\n\
            \x20 |\n\
            1 | pub fn f() -> i32 { y }\n\
            \x20 |                     ^ not found in this scope\n\
            \n\
            For more information about this error, try `rustc --explain E0425`.\n\
            error: could not compile `demo` (lib test) due to 1 previous error";
        let r = parsed(output, Some(101));
        assert_eq!(r["broken"], true);
        assert_eq!(r["headline"], "✗ build failed");
        let errors: Vec<&str> = r["errors"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l.as_str().unwrap())
            .collect();
        assert_eq!(
            errors[0],
            "error[E0425]: cannot find value `y` in this scope"
        );
        assert!(
            errors.contains(&"error: could not compile `demo` (lib test) due to 1 previous error")
        );
        let report = r["report"].as_str().unwrap();
        assert!(
            report.contains("failed before any test ran (exit 101)"),
            "{report}"
        );
        assert!(report.contains("cannot find value `y`"), "{report}");
    }

    #[test]
    fn parses_pytest_output() {
        let output = "============================= test session starts ==============================\n\
            collected 3 items\n\
            \n\
            tests/test_math.py .F.                                                    [100%]\n\
            \n\
            =================================== FAILURES ===================================\n\
            _________________________________ test_divide __________________________________\n\
            \n\
            \x20   def test_divide():\n\
            >       assert divide(1, 0) == 0\n\
            E       ZeroDivisionError: division by zero\n\
            \n\
            tests/test_math.py:9: ZeroDivisionError\n\
            =========================== short test summary info ============================\n\
            FAILED tests/test_math.py::test_divide - ZeroDivisionError: division by zero\n\
            ========================= 1 failed, 2 passed in 0.03s ==========================";
        let r = parsed(output, Some(1));
        assert_eq!(r["runner"], "pytest");
        assert_eq!(
            (r["passed"].clone(), r["failed"].clone()),
            (json!(2), json!(1))
        );
        assert_eq!(names(&r), ["test_divide"]);
        let lines = r["failures"][0]["lines"].as_array().unwrap();
        assert!(
            lines.contains(&json!("E       ZeroDivisionError: division by zero")),
            "{lines:?}"
        );
        assert_eq!(r["headline"], "✗ 1 failed");
    }

    #[test]
    fn parses_jest_and_vitest_output() {
        let jest = "FAIL src/sum.test.js\n\
            \x20 ● sum › adds negatives\n\
            \n\
            \x20   expect(received).toBe(expected) // Object.is equality\n\
            \n\
            \x20   Expected: -3\n\
            \x20   Received: 3\n\
            \n\
            PASS src/other.test.js\n\
            \n\
            Test Suites: 1 failed, 1 passed, 2 total\n\
            Tests:       1 failed, 5 passed, 6 total\n\
            Snapshots:   0 total";
        let r = parsed(jest, Some(1));
        assert_eq!(r["runner"], "jest");
        assert_eq!(
            (r["passed"].clone(), r["failed"].clone()),
            (json!(5), json!(1))
        );
        assert_eq!(names(&r), ["sum › adds negatives"]);
        assert!(
            r["failures"][0]["lines"]
                .as_array()
                .unwrap()
                .contains(&json!("    Received: 3"))
        );

        let vitest = " ❯ src/sum.test.ts (2 tests | 1 failed) 4ms\n\
            \x20  × sum > adds negatives\n\
            \n\
            ⎯⎯⎯⎯⎯⎯⎯ Failed Tests 1 ⎯⎯⎯⎯⎯⎯⎯\n\
            \n\
            \x20FAIL  src/sum.test.ts > sum > adds negatives\n\
            AssertionError: expected 3 to be -3\n\
            \n\
            \x20Test Files  1 failed (1)\n\
            \x20     Tests  1 failed | 1 passed (2)";
        let r = parsed(vitest, Some(1));
        assert_eq!(r["runner"], "vitest");
        assert_eq!(
            (r["passed"].clone(), r["failed"].clone()),
            (json!(1), json!(1))
        );
        assert_eq!(names(&r), ["src/sum.test.ts > sum > adds negatives"]);
    }

    #[test]
    fn parses_go_test_output() {
        let output = "--- FAIL: TestDivide (0.00s)\n\
            \x20   math_test.go:12: divide(1, 0) = 0, want error\n\
            FAIL\n\
            FAIL\texample.invalid/demo/math\t0.002s\n\
            ok  \texample.invalid/demo/strings\t0.001s\n\
            FAIL";
        let r = parsed(output, Some(1));
        assert_eq!(r["runner"], "go");
        assert_eq!(r["failed"], 1);
        assert_eq!(names(&r), ["TestDivide"]);
        assert_eq!(
            r["failures"][0]["lines"],
            json!(["    math_test.go:12: divide(1, 0) = 0, want error"])
        );
        let r = parsed("ok  \texample.invalid/demo\t0.001s", Some(0));
        assert_eq!(r["ok"], true);
        assert_eq!(r["headline"], "✓ tests passed");
    }

    #[test]
    fn a_killed_run_and_an_unknown_runner() {
        let r = parsed("running 1 test", None);
        assert_eq!(r["headline"], "■ tests stopped");
        let r = parsed("something went wrong", Some(2));
        assert_eq!(r["broken"], true);
        assert_eq!(r["tail"], json!(["something went wrong"]));
    }

    #[test]
    fn splits_command_lines_like_a_shell_without_one() {
        let (lua, parse) = parser();
        let words: mlua::Function = parse.get("words").unwrap();
        let split = |line: &str| -> Vec<String> {
            let t: Table = words.call(line).unwrap();
            t.sequence_values::<String>().map(Result::unwrap).collect()
        };
        assert_eq!(
            split("cargo test  -p core"),
            ["cargo", "test", "-p", "core"]
        );
        assert_eq!(
            split(r#"pytest -k "not slow" 'a b'"#),
            ["pytest", "-k", "not slow", "a b"]
        );
        assert_eq!(split(r"make C:\work\x a\ b"), ["make", r"C:\work\x", "a b"]);
        assert_eq!(
            split(r#"go test -run "Test\"Q\"""#),
            ["go", "test", "-run", "Test\"Q\""]
        );
        assert!(words.call::<Table>("cargo \"test").is_err());
        drop(lua);
    }
}

mod git_plugin {
    use super::*;

    /// Waits up to 20 s (file events are slow on some CI machines) for the plugin's segment.
    async fn segment(h: &Harness, session: &str, want: &str) {
        let statuses = std::sync::Arc::clone(&h.statuses);
        eventually(
            || {
                format!(
                    "the git segment {want:?}; have {:?}",
                    statuses.lock().unwrap().get(session)
                )
            },
            Duration::from_secs(20),
            || {
                h.statuses
                    .lock()
                    .unwrap()
                    .get(session)
                    .and_then(|segs| segs.iter().find(|s| s.plugin == "git" && s.text == want))
                    .map(|_| ())
            },
        )
        .await;
    }

    fn identity(h: &Harness, repo: &Path) {
        h.git(repo, &["config", "user.name", "test"]);
        h.git(repo, &["config", "user.email", "test@example.invalid"]);
    }

    #[tokio::test]
    async fn the_status_follows_the_files_and_commit_records_them() {
        let h = Harness::start_first_party(&["git"]).await;
        let repo = h.git_repo("main");
        identity(&h, &repo);
        let s = h.session_in(&repo).await;
        segment(&h, &s, "⎇ main").await;

        std::fs::write(repo.join("new.txt"), "new\n").unwrap();
        segment(&h, &s, "⎇ main ?1").await;
        std::fs::write(repo.join("f.txt"), "changed\n").unwrap();
        segment(&h, &s, "⎇ main ●1 ?1").await;
        h.git(&repo, &["add", "f.txt"]);
        segment(&h, &s, "⎇ main +1 ?1").await;

        h.run_command(&s, "diff", "staged").await.unwrap();
        let diff = h.last_notice(&s).await;
        assert_eq!(diff, "1 staged files:\n+1 −1  f.txt");

        h.run_command(&s, "commit", "-m Change f").await.unwrap();
        let done = eventually(
            || format!("the commit; the notices: {:?}", all_notices(&h, &s)),
            Duration::from_secs(30),
            || notice_matching(&h, &s, "committed "),
        )
        .await;
        assert!(done.contains(" Change f (1 file changed"), "{done}");
        segment(&h, &s, "⎇ main ?1").await;
        let log = std::process::Command::new("git")
            .args(["log", "-1", "--format=%s"])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "Change f");

        h.run_command(&s, "diff", "").await.unwrap();
        assert_eq!(h.last_notice(&s).await, "1 unstaged files:\nnew  new.txt");

        // Nothing staged: git's own message comes back as a warning.
        h.run_command(&s, "commit", "--all again").await.unwrap();
        let failed = eventually(
            || format!("the failed commit; the notices: {:?}", all_notices(&h, &s)),
            Duration::from_secs(30),
            || notice_matching(&h, &s, "commit failed"),
        )
        .await;
        assert!(failed.contains("nothing"), "{failed}");
        let error = h.run_command(&s, "commit", "--all").await.unwrap_err();
        assert!(error.message.contains("usage: /commit"), "{error:?}");
        h.finish().await;
    }

    #[tokio::test]
    async fn the_tool_reports_the_repository_as_data() {
        let h = Harness::start_first_party(&["git"]).await;
        let repo = h.git_repo("trunk");
        std::fs::write(repo.join("f.txt"), "changed\n").unwrap();
        std::fs::write(repo.join("b c.txt"), "spaced\n").unwrap();
        let s = h.session_in(&repo).await;
        let result = PluginHost::call_tool(&*h.manager, Some(&s), "git_status", json!({})).await;
        assert!(!result.is_error, "{}", result.text);
        let value: serde_json::Value = serde_json::from_str(&result.text).unwrap();
        assert_eq!(value["branch"], "trunk", "{value}");
        assert_eq!(value["detached"], false);
        assert_eq!(value["upstream"], serde_json::Value::Null);
        assert_eq!(value["ahead"], 0);
        assert_eq!(
            value["files"],
            json!([{ "path": "f.txt", "staged": ".", "unstaged": "M" }])
        );
        assert_eq!(value["untracked"], json!(["b c.txt"]));
        h.finish().await;
    }

    #[tokio::test]
    async fn outside_a_repository_it_says_so() {
        let h = Harness::start_first_party(&["git"]).await;
        let dir = tempfile::tempdir().unwrap();
        let s = h.session_in(dir.path()).await;
        let error = h.run_command(&s, "diff", "").await.unwrap_err();
        assert!(
            error.message.contains("is not in a git repository"),
            "{error:?}"
        );
        let result = PluginHost::call_tool(&*h.manager, Some(&s), "git_status", json!({})).await;
        assert!(result.is_error, "{}", result.text);
        h.finish().await;
    }
}

mod memory_plugin {
    use super::*;

    fn contexts(h: &Harness, session: &str) -> Vec<String> {
        h.events
            .lock()
            .unwrap()
            .get(session)
            .into_iter()
            .flatten()
            .filter_map(|e| match e {
                AgentEvent::Context { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    async fn tool(
        h: &Harness,
        session: &str,
        name: &str,
        input: serde_json::Value,
    ) -> serde_json::Value {
        let result = PluginHost::call_tool(&*h.manager, Some(session), name, input).await;
        assert!(!result.is_error, "{}", result.text);
        serde_json::from_str(&result.text).unwrap()
    }

    #[tokio::test]
    async fn notes_reach_every_new_session_in_the_project() {
        let h = Harness::start_first_party(&["memory"]).await;
        let project = h.project_dir();
        let first = h.session_in(&project).await;
        // Nothing recorded yet: the first session got no briefing.
        assert!(contexts(&h, &first).is_empty());

        h.run_command(&first, "remember", "tests need RUST_TEST_THREADS=3 #tests")
            .await
            .unwrap();
        assert_eq!(h.last_notice(&first).await, "remembered #1");
        h.run_command(&first, "remember", "--pin never push to master")
            .await
            .unwrap();
        assert_eq!(h.last_notice(&first).await, "remembered #2 (pinned)");
        let added = tool(
            &h,
            &first,
            "note_add",
            json!({ "text": "the parser lives in src/parse.rs", "tags": ["code"] }),
        )
        .await;
        assert_eq!(added, json!({ "number": 3 }));

        let found = tool(&h, &first, "note_search", json!({ "query": "#TESTS" })).await;
        assert_eq!(found["total"], 1, "{found}");
        assert_eq!(found["notes"][0]["number"], 1);
        assert_eq!(found["notes"][0]["tags"], json!(["tests"]));
        let found = tool(&h, &first, "note_search", json!({ "query": "parser code" })).await;
        assert_eq!(found["notes"][0]["number"], 3, "{found}");
        let found = tool(&h, &first, "note_search", json!({})).await;
        assert_eq!(found["total"], 3, "{found}");

        // A later message of the same session gets nothing; a new session gets the notes.
        h.turn(&first, "next").await;
        assert!(contexts(&h, &first).is_empty());
        let second = h.session_in(&project).await;
        let briefing = contexts(&h, &second);
        assert_eq!(briefing.len(), 1, "{briefing:?}");
        let lines: Vec<&str> = briefing[0].lines().collect();
        assert!(
            lines[0].starts_with("Project notes from the memory plugin"),
            "{lines:?}"
        );
        assert_eq!(
            lines[1..],
            [
                "- #2 [pinned] never push to master",
                "- #3 the parser lives in src/parse.rs",
                "- #1 tests need RUST_TEST_THREADS=3 #tests",
            ]
        );

        // Another project has its own notes.
        let elsewhere = h.session_in(&h.project_dir()).await;
        assert!(contexts(&h, &elsewhere).is_empty());

        h.run_command(&second, "pin", "2").await.unwrap();
        assert_eq!(
            h.last_notice(&second).await,
            "unpinned #2 never push to master"
        );
        h.run_command(&second, "forget", "#1").await.unwrap();
        assert_eq!(
            h.last_notice(&second).await,
            "forgot #1 tests need RUST_TEST_THREADS=3 #tests"
        );
        h.run_command(&second, "notes", "").await.unwrap();
        assert_eq!(
            h.last_notice(&second).await,
            "#2 never push to master\n#3 the parser lives in src/parse.rs"
        );
        h.run_command(&second, "notes", "nothing-like-this")
            .await
            .unwrap();
        assert_eq!(
            h.last_notice(&second).await,
            "no note matches nothing-like-this"
        );
        let error = h.run_command(&second, "forget", "9").await.unwrap_err();
        assert!(error.message.contains("no note #9"), "{error:?}");
        let error = h.run_command(&second, "remember", "  ").await.unwrap_err();
        assert!(error.message.contains("missing text"), "{error:?}");
        h.finish().await;
    }

    #[tokio::test]
    async fn the_briefing_keeps_to_its_size() {
        let h = Harness::start_first_party(&["memory"]).await;
        let project = h.project_dir();
        let s = h.session_in(&project).await;
        let long = "x".repeat(1500);
        for i in 0..5 {
            h.run_command(&s, "remember", &format!("{i} {long}"))
                .await
                .unwrap();
        }
        let next = h.session_in(&project).await;
        let briefing = contexts(&h, &next);
        assert!(briefing[0].len() <= 4096, "{}", briefing[0].len());
        assert!(
            briefing[0].ends_with("(3 older notes not shown)"),
            "{}",
            &briefing[0][briefing[0].len() - 40..]
        );
        assert!(briefing[0].contains("- #5 4 x"));
        h.finish().await;
    }
}

mod handoff_plugin {
    use super::*;

    fn user_messages(h: &Harness, session: &str) -> Vec<String> {
        h.events
            .lock()
            .unwrap()
            .get(session)
            .into_iter()
            .flatten()
            .filter_map(|e| match e {
                AgentEvent::UserMessage { text, .. } => Some(text.clone()),
                _ => None,
            })
            .collect()
    }

    #[tokio::test]
    async fn the_summary_starts_a_new_session_in_the_same_folder() {
        let h = Harness::start_first_party(&["handoff"]).await;
        let project = h.project_dir();
        let old = h.session_in(&project).await;
        h.run_command(&old, "handoff", "mind the flaky test")
            .await
            .unwrap();
        assert_eq!(
            h.last_notice(&old).await,
            "handoff: asking this session for a summary"
        );

        let new = h
            .wait_session(|s| s.labels.get("handed-off-from") == Some(&old))
            .await;
        assert_eq!(new.labels.get("role").map(String::as_str), Some("handoff"));
        assert_eq!(new.cwd, project);
        assert_eq!(new.backend, "fake");
        let info = h
            .wait_session(|s| s.id == old && s.labels.contains_key("handed-off-to"))
            .await;
        assert_eq!(info.labels["handed-off-to"], new.id);

        // The old session was asked for the summary in the fixed shape.
        let asked = user_messages(&h, &old);
        assert!(
            asked[1].starts_with("From the handoff plugin: the user is moving this work"),
            "{asked:?}"
        );
        assert!(asked[1].contains("## Next step"));

        // The new session starts from it (the fake agent's answer is its echo), and the note.
        h.watch(&new.id).await;
        let events = h
            .wait_event(&new.id, |e| matches!(e, AgentEvent::UserMessage { .. }))
            .await;
        let opening = events
            .iter()
            .find_map(|e| match e {
                AgentEvent::UserMessage { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        assert!(
            opening.starts_with(&format!("From the handoff plugin: you are taking over work from another session ({old}, fake)")),
            "{opening}"
        );
        assert!(
            opening.contains("echo: From the handoff plugin: the user is moving this work"),
            "{opening}"
        );
        assert!(
            opening.ends_with("The user adds: mind the flaky test"),
            "{opening}"
        );

        let done = eventually(
            || {
                format!(
                    "the handoff notice; the notices: {:?}",
                    all_notices(&h, &old)
                )
            },
            Duration::from_secs(10),
            || notice_matching(&h, &old, "handed off to "),
        )
        .await;
        assert_eq!(done, format!("handed off to {} (fake)", new.id));
        h.finish().await;
    }

    #[tokio::test]
    async fn a_handoff_during_a_turn_waits_for_it_and_only_one_runs() {
        let h = Harness::start_first_party(&["handoff"]).await;
        let old = h.session_in(&h.project_dir()).await;
        // `slow` keeps the fake agent busy, so the summary is asked for after it.
        h.send(&old, "slow").await;
        h.run_command(&old, "handoff", "").await.unwrap();
        assert_eq!(
            h.last_notice(&old).await,
            "handoff: the summary is asked for once the current turn ends"
        );
        let error = h.run_command(&old, "handoff", "").await.unwrap_err();
        assert!(error.message.contains("already in progress"), "{error:?}");
        h.finish().await;
    }
}

mod worktree_plugin {
    use super::*;
    use std::path::PathBuf;

    /// The sibling folder new worktrees go to; removed when the test ends, pass or fail.
    struct Sibling(PathBuf);

    impl Drop for Sibling {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn repo_with_identity(h: &Harness) -> (PathBuf, Sibling) {
        let repo = h.git_repo("main");
        h.git(&repo, &["config", "user.name", "test"]);
        h.git(&repo, &["config", "user.email", "test@example.invalid"]);
        let name = repo.file_name().unwrap().to_string_lossy().to_string();
        let sibling = repo.parent().unwrap().join(format!("{name}.worktrees"));
        (repo, Sibling(sibling))
    }

    fn head_subject(dir: &Path) -> String {
        let out = std::process::Command::new("git")
            .args(["log", "-1", "--format=%s"])
            .current_dir(dir)
            .output()
            .unwrap();
        String::from_utf8_lossy(&out.stdout).trim().to_owned()
    }

    #[tokio::test]
    async fn new_merge_and_rm_a_worktree_with_its_session() {
        let h = Harness::start_first_party(&["worktree"]).await;
        let (repo, sibling) = repo_with_identity(&h);
        let s = h.session_in(&repo).await;

        h.run_command(&s, "wt", "new feat-a").await.unwrap();
        let path = sibling.0.join("feat-a");
        assert!(path.join("f.txt").is_file(), "the worktree has the files");
        let session = h
            .wait_session(|i| i.labels.get("worktree").map(String::as_str) == Some("feat-a"))
            .await;
        assert_eq!(session.labels["role"], "feat-a");
        assert_eq!(
            std::fs::canonicalize(&session.cwd).unwrap(),
            std::fs::canonicalize(&path).unwrap()
        );
        let made = h.last_notice(&s).await;
        assert!(made.starts_with("worktree feat-a at "), "{made}");
        assert!(
            made.contains("(branch feat-a from main, session "),
            "{made}"
        );

        // Work in the worktree, then merge it into main.
        std::fs::write(path.join("g.txt"), "g\n").unwrap();
        h.git(&path, &["add", "g.txt"]);
        h.git(&path, &["commit", "-q", "-m", "Add g"]);
        h.run_command(&s, "wt", "ls").await.unwrap();
        let listed = h.last_notice(&s).await;
        assert!(listed.starts_with("feat-a  "), "{listed}");
        assert!(listed.ends_with("clean  1 ahead of main"), "{listed}");

        h.run_command(&s, "wt", "merge feat-a").await.unwrap();
        let merged = eventually(
            || format!("the merge; the notices: {:?}", all_notices(&h, &s)),
            Duration::from_secs(30),
            || notice_matching(&h, &s, "merged feat-a"),
        )
        .await;
        assert!(merged.starts_with("merged feat-a into main: "), "{merged}");
        assert!(repo.join("g.txt").is_file());
        assert_eq!(head_subject(&repo), "Merge branch 'feat-a'");

        h.run_command(&s, "wt", "rm feat-a").await.unwrap();
        assert_eq!(
            h.last_notice(&s).await,
            "removed worktree feat-a and its branch"
        );
        assert!(!path.exists());
        h.wait_session(|i| {
            i.id == session.id && i.state == h7_protocol::event::SessionState::Exited
        })
        .await;
        h.run_command(&s, "wt", "ls").await.unwrap();
        assert_eq!(
            h.last_notice(&s).await,
            "no worktrees yet; /wt new <name> makes one"
        );
        h.finish().await;
    }

    #[tokio::test]
    async fn names_are_checked_and_only_its_own_worktrees_are_touched() {
        let h = Harness::start_first_party(&["worktree"]).await;
        let (repo, sibling) = repo_with_identity(&h);
        let s = h.session_in(&repo).await;
        for bad in ["../up", "-x", "Upper", "a/b", "a..b", "x.lock", "a b"] {
            let error = h
                .run_command(&s, "wt", &format!("new {bad}"))
                .await
                .unwrap_err();
            assert!(
                error.message.contains("is not a worktree name")
                    || error.message.contains("usage: /wt new")
                    || error.message.contains("unknown option"),
                "{bad}: {error:?}"
            );
        }
        let error = h
            .run_command(&s, "wt", "new ok --from nowhere")
            .await
            .unwrap_err();
        assert!(
            error.message.contains("nowhere is not a commit"),
            "{error:?}"
        );
        assert!(!sibling.0.exists(), "nothing was made");

        // A worktree made by hand is not this plugin's to remove.
        h.git(
            &repo,
            &[
                "worktree",
                "add",
                "-q",
                "-b",
                "manual",
                sibling.0.join("manual").to_str().unwrap(),
            ],
        );
        let error = h.run_command(&s, "wt", "rm manual").await.unwrap_err();
        assert!(
            error.message.contains("not a worktree this plugin made"),
            "{error:?}"
        );

        // Unmerged work is kept unless --force.
        h.run_command(&s, "wt", "new side").await.unwrap();
        let side = sibling.0.join("side");
        std::fs::write(side.join("s.txt"), "s\n").unwrap();
        let error = h.run_command(&s, "wt", "rm side").await.unwrap_err();
        assert!(error.message.contains("uncommitted changes"), "{error:?}");
        h.git(&side, &["add", "s.txt"]);
        h.git(&side, &["commit", "-q", "-m", "Side work"]);
        let error = h.run_command(&s, "wt", "rm side").await.unwrap_err();
        assert!(
            error.message.contains("has commits not in main"),
            "{error:?}"
        );
        h.run_command(&s, "wt", "rm side --force").await.unwrap();
        assert!(!side.exists());
        h.finish().await;
    }
}

mod usage_plugin {
    use super::*;

    fn usage_turn(input: u64, output: u64, cost: f64) -> String {
        format!(
            r#"script [{{"type":"usage","input_tokens":{input},"output_tokens":{output},"cost_usd":{cost}}},{{"type":"turn_completed","is_error":false,"result":"ok"}}]"#
        )
    }

    /// Days since 1970-01-01 of a `YYYY-MM-DD` date (Howard Hinnant's days_from_civil).
    fn days_of(date: &str) -> i64 {
        let parts: Vec<i64> = date.split('-').map(|p| p.parse().unwrap()).collect();
        let (y, m, d) = (parts[0] - i64::from(parts[1] <= 2), parts[1], parts[2]);
        let era = y.div_euclid(400);
        let yoe = y - era * 400;
        let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
        let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
        era * 146097 + doe - 719468
    }

    async fn report(h: &Harness, s: &str) -> serde_json::Value {
        let result = PluginHost::call_tool(&*h.manager, Some(s), "usage_report", json!({})).await;
        assert!(!result.is_error, "{}", result.text);
        serde_json::from_str(&result.text).unwrap()
    }

    #[tokio::test]
    async fn counts_each_session_and_the_day_across_sessions() {
        let h = Harness::start_first_party(&["usage"]).await;
        let a = h.session_in(&h.project_dir()).await;
        let b = h.session_in(&h.project_dir()).await;
        // Each session starts with one turn of the fake agent: 1 token in, 1 out, no cost.
        h.send(&a, &usage_turn(12_000, 3_400, 0.25)).await;
        h.wait_status(&a, |segs| {
            segs.iter()
                .any(|s| s.plugin == "usage" && s.text == "↑12k ↓3.4k $0.25")
        })
        .await;
        h.send(&b, &usage_turn(500, 20, 0.5)).await;
        h.wait_status(&b, |segs| {
            segs.iter()
                .any(|s| s.plugin == "usage" && s.text == "↑501 ↓21 $0.50")
        })
        .await;

        let value = report(&h, &b).await;
        assert_eq!(value["session"]["input_tokens"], 501, "{value}");
        assert_eq!(value["today"]["input_tokens"], 12_502, "{value}");
        assert_eq!(value["today"]["output_tokens"], 3_422, "{value}");
        assert_eq!(value["today"]["turns"], 4, "{value}");
        assert_eq!(value["today"]["cost_usd"], 0.75, "{value}");
        assert_eq!(value["week"]["input_tokens"], 12_502, "{value}");
        assert_eq!(value["yesterday"]["turns"], 0, "{value}");
        let now_days = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
            / 86_400_000) as i64;
        let date = value["date"].as_str().unwrap();
        assert!((days_of(date) - now_days).abs() <= 1, "{date}");

        // Without plugin UI, /usage answers with a notice.
        h.run_command(&a, "usage", "").await.unwrap();
        let text = h.last_notice(&a).await;
        let lines: Vec<&str> = text.lines().collect();
        assert!(lines[0].starts_with("This session"), "{text}");
        assert!(lines[0].contains("12k in"), "{text}");
        assert!(lines[1].starts_with("Today"), "{text}");
        assert!(lines[1].ends_with("$0.75  4 turns"), "{text}");
        h.finish().await;
    }
}
