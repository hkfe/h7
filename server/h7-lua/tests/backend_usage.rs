//! `h7.backend_usage`: asking the host about an agent and waiting for the
//! answer.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::sync::{Arc, Mutex};

use h7_lua::{BackendUsage, Scripts, Setup, UiPiece, UsageState};

const PLUGIN: &str = r#"
h7.command("ask", "Ask", function(args, ctx)
  local usage, err = h7.backend_usage(args):await()
  if err then ctx.notify(err.code) return end
  ctx.notify(`{usage.backend} {usage.state} {usage.used_percent} {usage.resets_at_ms} {usage.window} {usage.why} {usage.at_ms}`)
end)
h7.command("bad", "No id", function(_, ctx)
  ctx.notify(tostring(pcall(function() return h7.backend_usage({}) end)))
end)
h7.command("other", "Meanwhile", function(_, ctx) ctx.notify("here") end)
"#;

type Asked = Arc<Mutex<Vec<(u64, String)>>>;

fn load(answers: bool) -> (tempfile::TempDir, Scripts, Asked) {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("asker.luau"), PLUGIN).unwrap();
    let asked = Asked::default();
    let noted = Arc::clone(&asked);
    let scripts = Scripts::load_with(Setup {
        dirs: vec![temp.path().into()],
        usage: answers.then(|| -> h7_lua::AskUsage {
            Arc::new(move |id, backend| noted.lock().unwrap().push((id, backend)))
        }),
        ..Setup::default()
    });
    (temp, scripts, asked)
}

fn said(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn run(scripts: &mut Scripts, name: &str, args: &str) -> Vec<String> {
    assert!(scripts.run_command(name, args, None));
    said(scripts)
}

fn unknown() -> BackendUsage {
    BackendUsage {
        backend: "codex".into(),
        state: UsageState::Unknown,
        used_percent: None,
        resets_at_ms: None,
        window: None,
        why: Some("too slow".into()),
        at_ms: 7,
    }
}

#[test]
fn the_answer_comes_later_and_holds_nothing_up() {
    let (_temp, mut scripts, asked) = load(true);
    assert!(run(&mut scripts, "ask", "codex").is_empty());
    assert_eq!(run(&mut scripts, "other", ""), ["here"]);
    let (id, backend) = asked.lock().unwrap()[0].clone();
    assert_eq!(backend, "codex");
    let known = BackendUsage {
        state: UsageState::Warning,
        used_percent: Some(91.5),
        resets_at_ms: Some(9000),
        window: Some("five_hour".into()),
        why: None,
        ..unknown()
    };
    assert!(scripts.usage_read(id, &known));
    assert_eq!(
        said(&mut scripts),
        ["codex warning 91.5 9000 five_hour nil 7"]
    );
    // One answer each.
    assert!(!scripts.usage_read(id, &known));
}

#[test]
fn not_knowing_is_an_answer() {
    let (_temp, mut scripts, asked) = load(true);
    run(&mut scripts, "ask", "codex");
    let id = asked.lock().unwrap()[0].0;
    scripts.usage_read(id, &unknown());
    assert_eq!(said(&mut scripts), ["codex unknown nil nil nil too slow 7"]);
}

#[test]
fn too_many_at_once_and_no_host_are_errors() {
    let (_temp, mut scripts, asked) = load(true);
    for _ in 0..8 {
        assert!(run(&mut scripts, "ask", "codex").is_empty());
    }
    assert_eq!(run(&mut scripts, "ask", "codex"), ["h7/too_many"]);
    let id = asked.lock().unwrap()[0].0;
    scripts.usage_read(id, &unknown());
    said(&mut scripts);
    assert!(run(&mut scripts, "ask", "codex").is_empty());
    assert_eq!(run(&mut scripts, "bad", ""), ["false"]);
    assert_eq!(asked.lock().unwrap().len(), 9);

    let (_temp, mut scripts, _) = load(false);
    assert_eq!(run(&mut scripts, "ask", "codex"), ["h7/unavailable"]);
}
