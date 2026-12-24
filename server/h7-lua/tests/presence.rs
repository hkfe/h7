//! `h7.presence`: only for a plugin that declares the permission, and
//! only once the user lets it.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use h7_lua::{Activity, Level, PresenceAccess, Scripts, Setup, UiPiece};

/// A stand-in for the server's presence: who is let, and what was shown.
#[derive(Default)]
struct FakePresence {
    allowed: Mutex<Vec<String>>,
    shown: Mutex<Vec<Option<Activity>>>,
}

impl FakePresence {
    fn access(self: &Arc<Self>) -> PresenceAccess {
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        PresenceAccess {
            allowed: Arc::new(move |p: &h7_lua::PluginId| {
                a.allowed.lock().unwrap().contains(&p.name)
            }),
            allow: Arc::new(move |p: &h7_lua::PluginId| {
                b.allowed.lock().unwrap().push(p.name.clone())
            }),
            set: Arc::new(move |activity| c.shown.lock().unwrap().push(activity)),
            status: Arc::new(|| ("waiting".into(), "Discord is not running".into())),
            // A provider whose app ids are 1 to 20 digits, as Discord's.
            check_app_id: Arc::new(|id: &str| {
                if id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit()) {
                    Ok(())
                } else {
                    Err(format!("must be 1 to 20 digits, not {id:?}"))
                }
            }),
        }
    }

    fn shown(&self) -> Vec<Option<Activity>> {
        self.shown.lock().unwrap().clone()
    }
}

const SHOWER: &str = r#"--! permissions: presence
h7.command("show", "Show", function(args, ctx)
  if args == "" then
    h7.presence.clear()
  else
    h7.presence.set({ details = args, state = "Working", start = 1700000000,
      large_image = "h7", buttons = { { label = "Site", url = "https://h7.adam.lol" } } })
  end
end)
h7.command("where", "Status", function(args, ctx)
  local s = h7.presence.status()
  ctx.notify(s.state .. ": " .. s.text)
end)"#;

fn load(dir: &Path, presence: &Arc<FakePresence>) -> Scripts {
    Scripts::load_with(Setup {
        dirs: vec![dir.to_path_buf()],
        presence: Some(presence.access()),
        ..Setup::default()
    })
}

fn pieces(scripts: &mut Scripts) -> Vec<UiPiece> {
    scripts.take_output().into_iter().map(|u| u.piece).collect()
}

fn activity(details: &str) -> Activity {
    Activity {
        details: Some(details.into()),
        state: Some("Working".into()),
        start: Some(1_700_000_000),
        large_image: Some("h7".into()),
        buttons: vec![h7_lua::Button {
            label: "Site".into(),
            url: "https://h7.adam.lol".into(),
        }],
        ..Activity::default()
    }
}

#[test]
fn h7_presence_needs_the_declared_permission() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("sneaky.luau"),
        SHOWER.replace("--! permissions: presence\n", ""),
    )
    .unwrap();
    let presence = Arc::new(FakePresence::default());
    let mut scripts = load(dir.path(), &presence);
    assert!(scripts.run_command("show", "hi there", None));
    let shown = pieces(&mut scripts);
    let UiPiece::Notice { text, level } = &shown[0] else {
        panic!("{shown:?}");
    };
    assert_eq!(*level, Level::Error);
    assert!(
        text.contains(
            "h7.presence is only for plugins that ask for it: add `--! permissions: presence` to sneaky.luau"
        ),
        "{text}"
    );
    assert!(presence.shown().is_empty());
}

#[test]
fn the_user_is_asked_once_and_the_latest_activity_waits_for_the_answer() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("discord.luau"), SHOWER).unwrap();
    let presence = Arc::new(FakePresence::default());
    let mut scripts = load(dir.path(), &presence);
    assert!(scripts.run_command("show", "first", None));
    assert!(scripts.run_command("show", "second", None));
    let output = scripts.take_output();
    assert_eq!(output.len(), 1, "{output:?}");
    let UiPiece::Pick { title, options } = &output[0].piece else {
        panic!("{output:?}");
    };
    assert_eq!(
        title,
        "Let the discord plugin show what you do in H7 on your Discord profile?"
    );
    assert_eq!(options[0].label, "Allow");
    assert!(presence.shown().is_empty());

    assert!(scripts.reply(&output[0].ui_id, Some(0)));
    assert_eq!(*presence.allowed.lock().unwrap(), ["discord"]);
    assert_eq!(presence.shown(), [Some(activity("second"))]);
    assert_eq!(pieces(&mut scripts), []);

    // Allowed now: no question.
    assert!(scripts.run_command("show", "third", None));
    assert!(scripts.run_command("show", "", None));
    assert_eq!(pieces(&mut scripts), []);
    assert_eq!(
        presence.shown(),
        [Some(activity("second")), Some(activity("third")), None]
    );
    assert!(scripts.run_command("where", "", None));
    assert_eq!(
        pieces(&mut scripts),
        [UiPiece::Notice {
            text: "waiting: Discord is not running".into(),
            level: Level::Info
        }]
    );
}

#[test]
fn a_plugin_the_user_did_not_allow_shows_nothing_and_is_not_asked_again() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("discord.luau"), SHOWER).unwrap();
    let presence = Arc::new(FakePresence::default());
    let mut scripts = load(dir.path(), &presence);
    assert!(scripts.run_command("show", "first", None));
    let output = scripts.take_output();
    assert!(scripts.reply(&output[0].ui_id, Some(1)));
    assert!(scripts.run_command("show", "second", None));
    assert_eq!(pieces(&mut scripts), []);
    assert!(presence.shown().is_empty());
    assert!(presence.allowed.lock().unwrap().is_empty());
}

#[test]
fn removing_the_plugin_clears_what_it_showed() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("discord.luau"), SHOWER).unwrap();
    let presence = Arc::new(FakePresence::default());
    presence.allowed.lock().unwrap().push("discord".into());
    let mut scripts = load(dir.path(), &presence);
    assert!(scripts.run_command("show", "first", None));
    assert_eq!(presence.shown(), [Some(activity("first"))]);
    fs::remove_file(dir.path().join("discord.luau")).unwrap();
    assert!(scripts.reload_if_changed());
    assert_eq!(presence.shown(), [Some(activity("first")), None]);
}

/// Writes `code` to `path` with a later change time, so a reload sees it
/// even on coarse file systems.
fn rewrite(path: &Path, code: &str) {
    fs::write(path, code).unwrap();
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    (fs::File::options().write(true).open(path).unwrap())
        .set_modified(later)
        .unwrap();
}

#[test]
fn a_plugin_that_fails_to_load_again_clears_what_it_showed() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("discord.luau"), SHOWER).unwrap();
    let presence = Arc::new(FakePresence::default());
    presence.allowed.lock().unwrap().push("discord".into());
    let mut scripts = load(dir.path(), &presence);
    assert!(scripts.run_command("show", "first", None));
    // Still asks for `presence`, but no longer loads.
    let broken = format!("{SHOWER}\nerror('broken')");
    rewrite(&dir.path().join("discord.luau"), &broken);
    assert!(scripts.reload_if_changed());
    assert_eq!(presence.shown(), [Some(activity("first")), None]);
}

#[test]
fn another_plugin_asking_for_presence_does_not_keep_a_removed_ones_card() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("discord.luau"), SHOWER).unwrap();
    fs::write(
        dir.path().join("other.luau"),
        "--! permissions: presence\nreturn {}",
    )
    .unwrap();
    let presence = Arc::new(FakePresence::default());
    presence.allowed.lock().unwrap().push("discord".into());
    let mut scripts = load(dir.path(), &presence);
    assert!(scripts.run_command("show", "first", None));
    fs::remove_file(dir.path().join("discord.luau")).unwrap();
    assert!(scripts.reload_if_changed());
    assert_eq!(presence.shown(), [Some(activity("first")), None]);
}

#[test]
fn a_reload_that_keeps_the_plugin_keeps_its_card_and_a_new_runtime_takes_it_over() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("discord.luau"), SHOWER).unwrap();
    fs::write(dir.path().join("other.luau"), "return {}").unwrap();
    let presence = Arc::new(FakePresence::default());
    presence.allowed.lock().unwrap().push("discord".into());
    let mut scripts = load(dir.path(), &presence);
    assert!(scripts.run_command("show", "first", None));
    rewrite(&dir.path().join("other.luau"), "return { changed = true }");
    assert!(scripts.reload_if_changed());
    assert_eq!(presence.shown(), [Some(activity("first"))]);
    assert_eq!(scripts.presence_owner(), Some("discord".to_string()));

    // A runtime that replaces this one (a folder just trusted) keeps the
    // card while the plugin loads there, and clears it when it does not.
    let owner = scripts.presence_owner();
    drop(scripts);
    let mut again = load(dir.path(), &presence);
    again.adopt_presence(owner.clone());
    assert_eq!(presence.shown(), [Some(activity("first"))]);
    fs::remove_file(dir.path().join("discord.luau")).unwrap();
    let mut without = load(dir.path(), &presence);
    without.adopt_presence(owner);
    assert_eq!(presence.shown(), [Some(activity("first")), None]);
}

#[test]
fn the_plugin_passes_the_app_id_and_an_empty_one_means_h7s_own() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("discord.luau"),
        r#"--! permissions: presence
h7.command("show", "Show", function(args, ctx)
  h7.presence.set({ details = "Working", app_id = args })
end)"#,
    )
    .unwrap();
    let presence = Arc::new(FakePresence::default());
    presence.allowed.lock().unwrap().push("discord".into());
    let mut scripts = load(dir.path(), &presence);
    assert!(scripts.run_command("show", "1234", None));
    assert!(scripts.run_command("show", "  ", None));
    let card = |app_id: Option<&str>| Activity {
        details: Some("Working".into()),
        app_id: app_id.map(String::from),
        ..Activity::default()
    };
    assert_eq!(
        presence.shown(),
        [Some(card(Some("1234"))), Some(card(None))]
    );
}

// The app id reaches the provider only in the form it takes (here 1 to
// 20 digits): anything else is the plugin's error, and nothing is shown.
#[test]
fn a_malformed_or_oversized_app_id_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("discord.luau"),
        r#"--! permissions: presence
h7.command("show", "Show", function(args, ctx)
  h7.presence.set({ details = "Working", app_id = args })
end)"#,
    )
    .unwrap();
    let presence = Arc::new(FakePresence::default());
    presence.allowed.lock().unwrap().push("discord".into());
    let mut scripts = load(dir.path(), &presence);
    let long = "9".repeat(21);
    // Four: a fifth error within a minute turns the plugin off.
    for bad in ["12a", "1 2", "١٢", long.as_str()] {
        assert!(scripts.run_command("show", bad, None));
        let shown = pieces(&mut scripts);
        let [UiPiece::Notice { text, level }] = shown.as_slice() else {
            panic!("{bad:?}: {shown:?}");
        };
        assert_eq!(*level, Level::Error);
        assert!(text.contains("app_id must be 1 to 20 digits"), "{text}");
    }
    assert!(presence.shown().is_empty());
    // Padding is trimmed; 20 digits are the most.
    let most = "9".repeat(20);
    assert!(scripts.run_command("show", " 5678 ", None));
    assert!(scripts.run_command("show", &most, None));
    let ids: Vec<Option<String>> = (presence.shown().into_iter())
        .map(|a| a.and_then(|a| a.app_id))
        .collect();
    assert_eq!(ids, [Some("5678".to_string()), Some(most)]);
}

// Luau keeps a number as a double: 9007199254740993 would arrive as
// ...992, another app. Only a string is taken, whatever the provider.
#[test]
fn a_numeric_app_id_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("discord.luau"),
        r#"--! permissions: presence
h7.command("show", "Show", function(args, ctx)
  h7.presence.set({ details = "Working", app_id = 9007199254740993 })
end)"#,
    )
    .unwrap();
    let presence = Arc::new(FakePresence::default());
    presence.allowed.lock().unwrap().push("discord".into());
    let mut scripts = load(dir.path(), &presence);
    assert!(scripts.run_command("show", "", None));
    let shown = pieces(&mut scripts);
    let [UiPiece::Notice { text, level }] = shown.as_slice() else {
        panic!("{shown:?}");
    };
    assert_eq!(*level, Level::Error);
    assert!(
        text.contains("app_id must be a string, not a number"),
        "{text}"
    );
    assert!(presence.shown().is_empty());
}
