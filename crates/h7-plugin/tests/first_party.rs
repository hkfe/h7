//! The first-party plugins of the default registry (`h7-plugins/plugins-source/`), each run the
//! way a user who installed it would: copied whole into a temporary home and approved, against
//! the fake backend. H7 ships none of them; they are optional installs.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use std::path::Path;
use std::time::{Duration, Instant};

use h7_protocol::event::AgentEvent;
use h7_protocol::tunnel::{Direction, MessageKind};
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

        // The failures reach the agent over AgentTunnel, as a message from the plugin.
        h.run_command(&s, "test", "fix").await.unwrap();
        let events = h
            .wait_event(&s, |e| {
                matches!(e, AgentEvent::UserMessage { text, .. } if text.contains("re: test failures: cargo test"))
            })
            .await;
        let envelope = events
            .iter()
            .find_map(|e| match e {
                AgentEvent::Tunnel {
                    dir: Direction::In,
                    envelope,
                    ..
                } if envelope.from == "plugin:tests" => Some(envelope.clone()),
                _ => None,
            })
            .unwrap();
        assert_eq!(envelope.kind, MessageKind::Tell);
        let sent = events
            .iter()
            .rev()
            .find_map(|e| match e {
                AgentEvent::UserMessage { text, .. } => Some(text.clone()),
                _ => None,
            })
            .unwrap();
        assert!(sent.contains("The last test run failed"), "{sent}");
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
    fn jest_console_output_is_not_a_failure() {
        let output = "PASS src/a.test.js
  \u{25cf} Console

    console.log
      hello

Tests:       2 passed, 2 total";
        let r = parsed(output, Some(0));
        assert_eq!(r["ok"], true, "{r}");
        assert_eq!(r["failed"], 0, "{r}");
        assert_eq!(names(&r), Vec::<String>::new());
    }

    #[test]
    fn a_killed_run_and_an_unknown_runner() {
        let r = parsed("running 1 test", None);
        assert_eq!(r["headline"], "■ tests stopped");
        assert_eq!(r["broken"], false, "a stopped run is not a broken build");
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
        // No message and no tracked change: nothing for a writer to describe.
        h.run_command(&s, "commit", "--all").await.unwrap();
        let none = eventually(
            || format!("the refusal; the notices: {:?}", all_notices(&h, &s)),
            Duration::from_secs(30),
            || notice_matching(&h, &s, "no commit message"),
        )
        .await;
        assert_eq!(none, "no commit message: nothing to commit");
        let error = h.run_command(&s, "commit", "--amend").await.unwrap_err();
        assert!(
            error.message.contains("unknown option --amend"),
            "{error:?}"
        );
        h.finish().await;
    }

    #[tokio::test]
    async fn without_a_message_the_session_is_asked_over_the_tunnel() {
        let h = Harness::start_first_party(&["git"]).await;
        let repo = h.git_repo("main");
        identity(&h, &repo);
        let s = h.session_in(&repo).await;
        std::fs::write(repo.join("f.txt"), "changed\n").unwrap();
        h.git(&repo, &["add", "f.txt"]);

        h.run_command(&s, "commit", "").await.unwrap();
        assert_eq!(
            h.last_notice(&s).await,
            "asking the agent for a commit message…"
        );
        // Without plugin UI the message comes as a suggestion. The fake agent never calls
        // h7_reply, so H7 answers with its turn's final text, the echo of the ask; the tunnel's
        // own lines are left out of the message.
        let suggested = eventually(
            || format!("the suggestion; the notices: {:?}", all_notices(&h, &s)),
            Duration::from_secs(30),
            || notice_matching(&h, &s, "suggested commit message"),
        )
        .await;
        assert!(
            suggested.starts_with(
                "suggested commit message:\nFrom the git plugin: write a git commit message"
            ),
            "{suggested}"
        );
        assert!(!suggested.contains("[h7 message"), "{suggested}");
        assert!(!suggested.contains("h7_reply id="), "{suggested}");
        assert!(suggested.contains("Recent subjects:\none"), "{suggested}");
        assert!(
            suggested.contains("+changed"),
            "the staged diff: {suggested}"
        );
        assert!(
            suggested.ends_with("/commit -m <message> commits it"),
            "{suggested}"
        );
        // The question reached the session itself, from the plugin, over the tunnel; no helper
        // session was started.
        let events = h.all_events(&s).await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                AgentEvent::Tunnel { dir: h7_protocol::tunnel::Direction::In, envelope, .. }
                    if envelope.from == "plugin:git"
                        && envelope.kind == h7_protocol::tunnel::MessageKind::Ask
                        && envelope.subject.as_deref() == Some("commit message")
            )),
            "{events:?}"
        );
        assert_eq!(h.sessions().await.len(), 1, "no helper session");
        // Nothing was committed.
        let log = std::process::Command::new("git")
            .args(["rev-list", "--count", "HEAD"])
            .current_dir(&repo)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "1");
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

mod gh_plugin {
    use super::*;

    /// `lib/checks.luau` on its own: the plugin's logic over gh's JSON, without gh or a network.
    fn call(function: &str, args: serde_json::Value) -> serde_json::Value {
        let lua = h7_plugin::sandbox::new_state().unwrap();
        let source = std::fs::read_to_string(format!("{FIRST_PARTY}gh/lib/checks.luau")).unwrap();
        let checks: Table = lua.load(source).set_name("=checks").eval().unwrap();
        let f: mlua::Function = checks.get(function).unwrap();
        let args: mlua::Value = mlua::LuaSerdeExt::to_value(&lua, &args).unwrap();
        let args = match args {
            mlua::Value::Table(t) => t
                .sequence_values::<mlua::Value>()
                .map(Result::unwrap)
                .collect(),
            other => vec![other],
        };
        let result: mlua::Value = f.call(mlua::MultiValue::from_vec(args)).unwrap();
        mlua::LuaSerdeExt::from_value(&lua, result).unwrap()
    }

    fn run(
        name: &str,
        workflow: &str,
        status: &str,
        conclusion: &str,
        started: &str,
    ) -> serde_json::Value {
        json!({ "__typename": "CheckRun", "name": name, "workflowName": workflow, "status": status,
                "conclusion": conclusion, "startedAt": started,
                "detailsUrl": format!("https://github.com/owner/repo/actions/runs/1/job/{}", started.len()) })
    }

    fn pr(rollup: serde_json::Value) -> serde_json::Value {
        json!({ "number": 12, "title": "Add a thing", "state": "OPEN", "isDraft": false,
                "reviewDecision": "", "mergeable": "MERGEABLE", "statusCheckRollup": rollup })
    }

    #[test]
    fn a_rerun_replaces_the_earlier_run_and_each_state_is_classified() {
        let list = call(
            "list",
            json!([[
                run("test", "CI", "COMPLETED", "FAILURE", "2026-01-01T00:00:00Z"),
                run("lint", "CI", "COMPLETED", "SKIPPED", "2026-01-01T00:00:00Z"),
                run("test", "CI", "IN_PROGRESS", "", "2026-01-01T00:05:00Z"),
                { "__typename": "StatusContext", "context": "deploy", "state": "ERROR", "targetUrl": "https://ci.example.invalid/1" },
                run("build", "CI", "COMPLETED", "SUCCESS", "2026-01-01T00:00:00Z"),
            ]]),
        );
        let states: Vec<(String, String)> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|c| {
                (
                    c["name"].as_str().unwrap().to_owned(),
                    c["state"].as_str().unwrap().to_owned(),
                )
            })
            .collect();
        assert_eq!(
            states,
            [
                ("test".to_owned(), "pending".to_owned()),
                ("lint".to_owned(), "skip".to_owned()),
                ("deploy".to_owned(), "fail".to_owned()),
                ("build".to_owned(), "pass".to_owned()),
            ]
        );
        assert_eq!(list[0]["job"], "20", "the job id from the details URL");
        assert_eq!(list[2].get("job"), None);

        // A queued rerun has no start time yet: it still replaces the finished run.
        let mut queued = run("test", "CI", "QUEUED", "", "");
        queued.as_object_mut().unwrap().remove("startedAt");
        let list = call(
            "list",
            json!([[
                run("test", "CI", "COMPLETED", "FAILURE", "2026-01-01T00:00:00Z"),
                queued
            ]]),
        );
        assert_eq!(list[0]["state"], "pending", "{list}");
    }

    #[test]
    fn the_status_segments() {
        let text = |value: serde_json::Value| -> Vec<String> {
            call("segments", json!([value]))
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["text"].as_str().unwrap().to_owned())
                .collect()
        };
        let pass = run(
            "build",
            "CI",
            "COMPLETED",
            "SUCCESS",
            "2026-01-01T00:00:00Z",
        );
        let fail = run("test", "CI", "COMPLETED", "FAILURE", "2026-01-01T00:00:00Z");
        let busy = run("e2e", "CI", "QUEUED", "", "2026-01-01T00:00:00Z");
        let skip = run("docs", "CI", "COMPLETED", "SKIPPED", "2026-01-01T00:00:00Z");
        assert_eq!(text(pr(json!([pass, skip]))), ["#12 ✓"]);
        assert_eq!(text(pr(json!([pass, busy, skip]))), ["#12 ● 1/2"]);
        assert_eq!(text(pr(json!([pass, fail, busy]))), ["#12 ✗ 1"]);
        assert_eq!(text(pr(json!([]))), ["#12"]);
        assert_eq!(
            text(pr(json!([skip]))),
            ["#12"],
            "only skipped checks: nothing passed"
        );
        let mut review = pr(json!([pass]));
        review["reviewDecision"] = json!("CHANGES_REQUESTED");
        review["mergeable"] = json!("CONFLICTING");
        review["isDraft"] = json!(true);
        assert_eq!(
            text(review),
            ["#12 draft ✓", "changes requested", "conflicts"]
        );
        let mut merged = pr(json!([fail]));
        merged["state"] = json!("MERGED");
        assert_eq!(text(merged), ["#12 merged"]);
    }

    #[test]
    fn a_failed_log_keeps_its_tail_without_the_prefixes() {
        let log = "test (ubuntu)\tRun cargo test\t2026-01-01T00:00:01.0000000Z \u{1b}[1mcompiling\u{1b}[0m\n\
                   test (ubuntu)\tRun cargo test\t2026-01-01T00:00:02.0000000Z test parser ... FAILED\n\
                   test (ubuntu)\tRun cargo test\t2026-01-01T00:00:03.0000000Z error: 1 test failed\n";
        assert_eq!(
            call("log_tail", json!([log, 2, 1000])),
            "test parser ... FAILED\nerror: 1 test failed"
        );
        assert_eq!(
            call("log_tail", json!([log, 10, 25])),
            "error: 1 test failed"
        );
        // A cut inside a character drops its continuation bytes.
        assert_eq!(
            call("log_tail", json!(["x\u{e9}t\u{e9}", 10, 4])),
            "t\u{e9}"
        );
    }

    #[tokio::test]
    async fn outside_a_repository_it_says_so_without_calling_gh() {
        let h = Harness::start_first_party(&["gh"]).await;
        let s = h.session_in(&h.project_dir()).await;
        let error = h.run_command(&s, "pr", "").await.unwrap_err();
        assert!(
            error.message.contains("is not in a git repository"),
            "{error:?}"
        );
        let error = h.run_command(&s, "pr", "merge").await.unwrap_err();
        assert!(
            error.message.contains("fix"),
            "only fix is a subcommand: {error:?}"
        );
        h.finish().await;
    }
}
