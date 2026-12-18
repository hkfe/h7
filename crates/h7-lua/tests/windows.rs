//! Views are per window: `ctx.window`, what a key or command shows goes to
//! its window alone, and `h7.window(id, fn)` draws in one window later.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::sync::{Arc, Mutex};

use h7_lua::{Scripts, Setup, Size, UiPiece};

const SIZE: Size = Size {
    columns: 80,
    rows: 24,
};

struct World {
    _temp: tempfile::TempDir,
    dir: std::path::PathBuf,
    /// The windows there are; none shows a thread.
    open: Arc<Mutex<BTreeSet<u64>>>,
}

impl World {
    fn new(code: &str) -> World {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("scripts");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("board.luau"), code).unwrap();
        World {
            _temp: temp,
            dir,
            open: Arc::new(Mutex::new([1, 2].into())),
        }
    }

    fn scripts(&self) -> Scripts {
        let open = Arc::clone(&self.open);
        Scripts::load_with(Setup {
            dirs: vec![self.dir.clone()],
            window: Some(Arc::new(move |id| {
                open.lock().unwrap().contains(&id).then_some(None)
            })),
            ..Setup::default()
        })
    }
}

/// What came out, each with the window it goes to alone (none: as before).
fn shown(scripts: &mut Scripts) -> Vec<(Option<u64>, UiPiece)> {
    let ui = scripts.take_output();
    let windows = scripts.take_windows();
    (ui.into_iter())
        .map(|ui| (windows.get(&ui.ui_id).copied(), ui.piece))
        .collect()
}

fn screen(text: &str) -> UiPiece {
    UiPiece::Screen {
        key: "board".into(),
        lines: vec![vec![h7_lua_span(text)]],
        view: None,
        hint: None,
        tick_ms: None,
        transition: None,
    }
}

fn h7_lua_span(text: &str) -> h7_protocol::Span {
    h7_protocol::Span {
        text: text.into(),
        style: None,
    }
}

fn close() -> UiPiece {
    UiPiece::Close {
        key: "board".into(),
    }
}

const BOARD: &str = r#"
local open = {}
local function draw(ctx)
  ctx.screen("board", {"window " .. tostring(ctx.window)}, {
    on_key = function(key, ctx)
      if key == "esc" then
        open[ctx.window] = nil
        ctx.close("board")
      end
    end,
  })
end
h7.key("f2", "board", function(ctx)
  open[ctx.window] = true
  draw(ctx)
end)
h7.key("f3", "redraw", function(ctx)
  for window in open do
    if not h7.window(window, draw) then
      open[window] = nil
      ctx.notify("window " .. window .. " is gone")
    end
  end
end)
h7.on("turn_ended", function(_, ctx)
  ctx.notify("event window " .. tostring(ctx.window))
end)
"#;

#[test]
fn a_view_a_key_opens_is_that_windows_alone() {
    let world = World::new(BOARD);
    let mut scripts = world.scripts();
    assert!(scripts.key_from(Some(1), "f2", None, SIZE));
    assert!(scripts.key_from(Some(2), "f2", None, SIZE));
    assert_eq!(
        shown(&mut scripts),
        [(Some(1), screen("window 1")), (Some(2), screen("window 2")),]
    );
    assert!(scripts.shows_in(Some(1), "board"));
    // Esc in window 2 closes its own, and window 1 keeps its.
    assert!(scripts.view_key_from(Some(2), "board", "esc", None, SIZE));
    assert_eq!(shown(&mut scripts), [(Some(2), close())]);
    assert!(!scripts.shows_in(Some(2), "board"));
    assert!(scripts.shows_in(Some(1), "board"));
    assert!(!scripts.view_key_from(Some(2), "board", "down", None, SIZE));
}

#[test]
fn h7_window_draws_in_one_window_and_says_when_it_is_gone() {
    let world = World::new(BOARD);
    let mut scripts = world.scripts();
    assert!(scripts.key_from(Some(1), "f2", None, SIZE));
    assert!(scripts.key_from(Some(2), "f2", None, SIZE));
    shown(&mut scripts);
    world.open.lock().unwrap().remove(&2);
    // From a key of no window: the redraw still goes to window 1 alone.
    assert!(scripts.key("f3", None, SIZE));
    assert_eq!(
        shown(&mut scripts),
        [
            (Some(1), screen("window 1")),
            (
                None,
                UiPiece::Notice {
                    text: "window 2 is gone".into(),
                    level: h7_lua::Level::Info,
                }
            ),
        ]
    );
    // The gone window's view is forgotten.
    assert!(!scripts.shows_in(Some(2), "board"));
}

#[test]
fn an_event_has_no_window_and_what_it_shows_goes_as_before() {
    let world = World::new(BOARD);
    let mut scripts = world.scripts();
    scripts.dispatch(&serde_json::json!({"kind": "turn_ended"}), None);
    assert_eq!(
        shown(&mut scripts),
        [(
            None,
            UiPiece::Notice {
                text: "event window nil".into(),
                level: h7_lua::Level::Info,
            }
        )]
    );
}

#[test]
fn a_view_every_window_shares_still_takes_keys_and_closes_everywhere() {
    let world = World::new(
        r#"
h7.on("turn_ended", function(_, ctx)
  ctx.screen("board", {"shared"}, {
    on_key = function(key, ctx) ctx.close("board") end,
  })
end)
"#,
    );
    let mut scripts = world.scripts();
    scripts.dispatch(&serde_json::json!({"kind": "turn_ended"}), None);
    let shared = shown(&mut scripts);
    assert_eq!(shared.len(), 1);
    assert_eq!(shared[0].0, None);
    assert!(scripts.shows_in(Some(1), "board"));
    assert!(scripts.view_key_from(Some(1), "board", "esc", None, SIZE));
    assert_eq!(shown(&mut scripts), [(None, close())]);
}
