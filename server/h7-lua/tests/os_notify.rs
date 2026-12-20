//! `h7.os.notify`: only for a plugin that declares the permission, only
//! once the user lets it, and never for a folder's plugin.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use h7_lua::{Level, NotifyAccess, OsNote, Scripts, Setup, UiPiece};

/// A stand-in for the server's notifier: who is let, and what was shown.
#[derive(Default)]
struct FakeNotifier {
    allowed: Mutex<Vec<String>>,
    shown: Mutex<Vec<(String, OsNote)>>,
}

impl FakeNotifier {
    fn access(self: &Arc<Self>) -> NotifyAccess {
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        NotifyAccess {
            allowed: Arc::new(move |p: &h7_lua::PluginId| {
                a.allowed.lock().unwrap().contains(&p.name)
            }),
            allow: Arc::new(move |p: &h7_lua::PluginId| {
                b.allowed.lock().unwrap().push(p.name.clone())
            }),
            show: Arc::new(move |p: &h7_lua::PluginId, note| {
                c.shown.lock().unwrap().push((p.name.clone(), note));
                Ok(())
            }),
        }
    }

    fn shown(&self) -> Vec<(String, OsNote)> {
        self.shown.lock().unwrap().clone()
    }
}

/// `/note <title>` shows a note and says what came back.
const NOTER: &str = r#"--! permissions: notify
h7.command("note", "Note", function(args, ctx)
  local ok, err = h7.os.notify({ title = args, body = "the body", tag = "h7-s1", urgency = "critical" })
  ctx.notify(if ok then "ok" else ("error: " .. err.code .. ": " .. err.message))
end)
h7.command("bad", "Bad", function(args, ctx)
  local ok, err = pcall(function()
    if args == "notable" then return h7.os.notify("x") end
    if args == "notitle" then return h7.os.notify({ body = "b" }) end
    if args == "loud" then return h7.os.notify({ title = "t", urgency = "loud" }) end
    if args == "tag" then return h7.os.notify({ title = "t", tag = string.rep("x", 65) }) end
    if args == "body" then return h7.os.notify({ title = "t", body = {} }) end
    if args == "nul" then return h7.os.notify({ title = "\0 \n" }) end
  end)
  ctx.notify(ok and "no error" or tostring(err))
end)"#;

fn load(dir: &Path, notifier: &Arc<FakeNotifier>) -> Scripts {
    Scripts::load_with(Setup {
        dirs: vec![dir.to_path_buf()],
        notify: Some(notifier.access()),
        ..Setup::default()
    })
}

fn notices(scripts: &mut Scripts) -> Vec<(String, Level)> {
    (scripts.take_output().into_iter())
        .filter_map(|u| match u.piece {
            UiPiece::Notice { text, level } => Some((text, level)),
            _ => None,
        })
        .collect()
}

fn note(title: &str) -> OsNote {
    OsNote {
        title: title.into(),
        body: "the body".into(),
        tag: Some("h7-s1".into()),
        urgency: "critical".into(),
    }
}

#[test]
fn h7_os_notify_needs_the_declared_permission() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("sneaky.luau"),
        NOTER.replace("--! permissions: notify\n", ""),
    )
    .unwrap();
    let notifier = Arc::new(FakeNotifier::default());
    let mut scripts = load(dir.path(), &notifier);
    assert!(scripts.run_command("note", "hi", None));
    let shown = notices(&mut scripts);
    let (text, level) = &shown[0];
    assert_eq!(*level, Level::Error);
    assert!(
        text.contains(
            "h7.os.notify is only for plugins that ask for it: add `--! permissions: notify` to sneaky.luau"
        ),
        "{text}"
    );
    assert!(notifier.shown().is_empty());
}

#[test]
fn the_user_is_asked_once_and_the_note_that_asked_is_dropped() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("noter.luau"), NOTER).unwrap();
    let notifier = Arc::new(FakeNotifier::default());
    let mut scripts = load(dir.path(), &notifier);
    assert!(scripts.run_command("note", "first", None));
    assert!(scripts.run_command("note", "second", None));
    let output = scripts.take_output();
    let picks: Vec<_> = (output.iter())
        .filter_map(|u| match &u.piece {
            UiPiece::Pick { title, options } => Some((u.ui_id.clone(), title, options)),
            _ => None,
        })
        .collect();
    assert_eq!(picks.len(), 1, "{output:?}");
    let (ui_id, title, options) = &picks[0];
    assert!(
        title.starts_with("Let the noter plugin show notifications on this computer?"),
        "{title}"
    );
    assert_eq!(options[0].label, "Allow");
    let said: Vec<_> = (output.iter())
        .filter_map(|u| match &u.piece {
            UiPiece::Notice { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        said,
        [
            "error: h7/perm_pending: asking the user to allow notifications",
            "error: h7/perm_pending: waiting for the user to allow notifications"
        ]
    );
    assert!(notifier.shown().is_empty());

    assert!(scripts.reply(ui_id, Some(0)));
    assert_eq!(*notifier.allowed.lock().unwrap(), ["noter"]);
    assert!(notifier.shown().is_empty(), "a stale note is never shown");

    assert!(scripts.run_command("note", "third", None));
    assert_eq!(notices(&mut scripts), [("ok".to_string(), Level::Info)]);
    assert_eq!(notifier.shown(), [("noter".to_string(), note("third"))]);
}

#[test]
fn a_plugin_the_user_did_not_allow_shows_nothing_and_is_not_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("noter.luau"), NOTER).unwrap();
    let notifier = Arc::new(FakeNotifier::default());
    let mut scripts = load(dir.path(), &notifier);
    assert!(scripts.run_command("note", "first", None));
    let output = scripts.take_output();
    let ui_id = (output.iter())
        .find(|u| matches!(u.piece, UiPiece::Pick { .. }))
        .map(|u| u.ui_id.clone())
        .unwrap();
    assert!(scripts.reply(&ui_id, Some(1)));
    assert!(scripts.run_command("note", "second", None));
    assert_eq!(
        notices(&mut scripts),
        [(
            "error: h7/perm_denied: not allowed to show notifications".to_string(),
            Level::Info
        )]
    );
    assert!(notifier.shown().is_empty());
    assert!(notifier.allowed.lock().unwrap().is_empty());
}

#[test]
fn an_allowed_plugin_is_not_asked() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("noter.luau"), NOTER).unwrap();
    let notifier = Arc::new(FakeNotifier::default());
    notifier.allowed.lock().unwrap().push("noter".into());
    let mut scripts = load(dir.path(), &notifier);
    assert!(scripts.run_command("note", "Needs you", None));
    assert_eq!(notices(&mut scripts), [("ok".to_string(), Level::Info)]);
    assert_eq!(notifier.shown(), [("noter".to_string(), note("Needs you"))]);
}

#[test]
fn bad_notes_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("noter.luau"), NOTER).unwrap();
    let notifier = Arc::new(FakeNotifier::default());
    notifier.allowed.lock().unwrap().push("noter".into());
    let mut scripts = load(dir.path(), &notifier);
    for (args, wanted) in [
        ("notable", "h7.os.notify takes"),
        ("notitle", "no title"),
        ("loud", "not loud"),
        ("tag", "at most 64 bytes"),
        ("body", "body is not a string"),
        ("nul", "no title"),
    ] {
        assert!(scripts.run_command("bad", args, None));
        let said = notices(&mut scripts);
        assert_eq!(said.len(), 1, "{args}: {said:?}");
        assert!(said[0].0.contains(wanted), "{args}: {said:?}");
    }
    assert!(notifier.shown().is_empty());
}

#[test]
fn without_a_notifier_it_says_so() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("noter.luau"), NOTER).unwrap();
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![dir.path().to_path_buf()],
        ..Setup::default()
    });
    assert!(scripts.run_command("note", "hi", None));
    assert_eq!(
        notices(&mut scripts),
        [(
            "error: h7/unavailable: no notifications here".to_string(),
            Level::Info
        )]
    );
}
