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
    assert!(scripts.view_key_from(Some(2), "board", "esc", None, SIZE, None));
    assert_eq!(shown(&mut scripts), [(Some(2), close())]);
    assert!(!scripts.shows_in(Some(2), "board"));
    assert!(scripts.shows_in(Some(1), "board"));
    assert!(!scripts.view_key_from(Some(2), "board", "down", None, SIZE, None));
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
    assert!(scripts.view_key_from(Some(1), "board", "esc", None, SIZE, None));
    assert_eq!(shown(&mut scripts), [(None, close())]);
}

const LIST: &str = r#"
h7.key("ctrl+b", "threads", function(ctx)
  ctx.list("threads", {
    title = "threads",
    columns = { { key = "name", min = 12, flex = true }, { key = "time", kind = "ago", align = "right", min = 3, drop = 1 } },
    rows = {
      { id = "t:a", mark = "▶", glyph = { text = "⠋", fg = "agent", spin = true }, cells = { name = "fix it", time = { ago_ms = 1000 } } },
      { id = "h", heading = true, cells = { name = { { text = "other", fg = "t3" } } } },
      { id = "t:b", depth = 1, dim = true, cells = { name = "old" } },
    },
    selected = "t:b",
    keys = { { "enter", "open" }, { "esc", "back" } },
    empty = "no threads yet",
  }, function(key, ctx)
    if key == "enter" then
      ctx.action("open_agent", "toolu_1", { session_id = "s1-3", back = "ctrl+b" })
      ctx.notify("row " .. tostring(ctx.row))
    end
  end)
end)
"#;

#[test]
fn ctx_list_shows_in_this_window_only() {
    let world = World::new(LIST);
    let mut scripts = world.scripts();
    assert!(scripts.key_from(Some(2), "ctrl+b", None, SIZE));
    let shown = shown(&mut scripts);
    assert_eq!(shown.len(), 1);
    assert_eq!(shown[0].0, Some(2));
    let wire = serde_json::to_value(&shown[0].1).unwrap();
    assert_eq!(
        wire,
        serde_json::json!({"kind":"list","key":"threads","title":"threads",
            "columns":[{"key":"name","min":12,"flex":true},
                       {"key":"time","kind":"ago","align":"right","min":3,"drop":1}],
            "rows":[
                {"id":"t:a","mark":{"text":"▶"},
                 "glyph":{"text":"⠋","style":{"fg":"agent","spin":true}},
                 "cells":{"name":[{"text":"fix it"}],"time":{"ago_ms":1000}}},
                {"id":"h","heading":true,"cells":{"name":[{"text":"other","style":{"fg":"t3"}}]}},
                {"id":"t:b","depth":1,"dim":true,"cells":{"name":[{"text":"old"}]}}],
            "selected":"t:b",
            "keys":[{"key":"enter","label":"open"},{"key":"esc","label":"back"}],
            "empty":"no threads yet"})
    );
    assert!(scripts.shows_in(Some(2), "threads"));
    assert!(!scripts.shows_in(Some(1), "threads"));
}

#[test]
fn bar_cells_stay_inside_their_cell() {
    let world = World::new(
        r#"
h7.key("ctrl+b", "bars", function(ctx)
  ctx.list("bars", {
    title = "bars",
    columns = { { key = "bar", min = 10, flex = true } },
    rows = {
      { id = "half", cells = { bar = { len = 0.5 } } },
      { id = "past", cells = { bar = { start = 0.5, len = 0.75 } } },
      { id = "wide", cells = { bar = { start = -1, len = 2, style = { fg = "ok" } } } },
      { id = "nan", cells = { bar = { start = 0 / 0, len = 0 / 0 } } },
      { id = "text", cells = { bar = { "label", len = 5 } } },
    },
  })
end)
"#,
    );
    let mut scripts = world.scripts();
    assert!(scripts.key_from(Some(1), "ctrl+b", None, SIZE));
    let shown = shown(&mut scripts);
    let wire = serde_json::to_value(&shown[0].1).unwrap();
    let cells: Vec<_> = wire["rows"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["cells"]["bar"].clone())
        .collect();
    assert_eq!(
        cells,
        [
            serde_json::json!({"start":0.0,"len":0.5}),
            serde_json::json!({"start":0.5,"len":0.5}),
            serde_json::json!({"start":0.0,"len":1.0,"style":{"fg":"ok"}}),
            serde_json::json!({"start":0.0,"len":0.0}),
            // Text that happens to have `len` stays text.
            serde_json::json!([{"text":"label"}]),
        ]
    );
}

#[test]
fn enter_on_a_list_gives_the_script_the_row_id_and_the_action_its_thread_and_back() {
    let world = World::new(LIST);
    let mut scripts = world.scripts();
    assert!(scripts.key_from(Some(1), "ctrl+b", None, SIZE));
    shown(&mut scripts);
    let row = Some("t:b".to_string());
    assert!(scripts.view_key_from(Some(1), "threads", "enter", None, SIZE, row));
    assert_eq!(
        shown(&mut scripts),
        [
            (
                Some(1),
                UiPiece::Action {
                    name: h7_protocol::Action::OpenAgent,
                    arg: Some("toolu_1".into()),
                    session_id: Some("s1-3".into()),
                    back: Some("ctrl+b".into()),
                }
            ),
            (
                Some(1),
                UiPiece::Notice {
                    text: "row t:b".into(),
                    level: h7_lua::Level::Info,
                }
            ),
        ]
    );
}
