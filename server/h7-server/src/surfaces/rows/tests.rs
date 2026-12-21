#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::atomic::{AtomicUsize, Ordering};

use h7_protocol::view::{EventKind, EventResult};
use serde_json::{Value, json};

use super::*;
use crate::conn::Conn;
use crate::conn::testing::{Lines, viewer};
use crate::surfaces::ViewError;

fn text(s: &str) -> Node {
    Node::new("Text").prop("text", json!(s))
}

fn decoration(plugin: &str, id: &str, rows: &[&str], place: &str, label: &str) -> Decoration {
    let label = label.to_string();
    Decoration {
        plugin: plugin.into(),
        id: id.into(),
        rows: rows.iter().map(|r| r.to_string()).collect(),
        tool_kinds: None,
        place: place.into(),
        tier: 2,
        render: Arc::new(move |_, row| Some(text(&format!("{label} {}", row.id)))),
        activate: None,
    }
}

/// A window that draws transcript views (and segments).
fn window(id: u64) -> (Conn, Lines) {
    viewer(
        id,
        &["view"],
        json!({"components":["Text"],"surfaces":["segment","decoration","row"]}),
    )
}

fn tool(id: &str, name: &str, pending: bool) -> ChatRow {
    ChatRow {
        id: id.into(),
        kind: "tool",
        tool: Some(name.into()),
        tool_kind: Some(tool_kind(name)),
        pending,
    }
}

fn user(n: u64) -> ChatRow {
    ChatRow {
        id: format!("user:{n}"),
        kind: "user",
        tool: None,
        tool_kind: None,
        pending: false,
    }
}

fn thread(session: &str, seq: u64, rows: Vec<ChatRow>) -> Option<Thread> {
    Some(Thread {
        session_id: session.into(),
        seq,
        rows,
    })
}

fn types(lines: &[Value]) -> Vec<&str> {
    lines.iter().map(|l| l["type"].as_str().unwrap()).collect()
}

/// Each view sent, as `type view place` (the place for a mount or a
/// patch that moves it).
fn summary(lines: &[Value]) -> Vec<String> {
    (lines.iter())
        .map(|l| {
            let place = l["surface"]["place"].as_str().unwrap_or("-");
            format!(
                "{} {} {place}",
                l["type"].as_str().unwrap(),
                l["view"].as_str().unwrap()
            )
        })
        .collect()
}

#[test]
fn rows_are_read_from_the_log_with_their_ids_and_pending_asks() {
    let log: Vec<Arc<Event>> = [
        json!({"kind":"user","text":"hi"}),
        json!({"kind":"thinking","id":"th1","text":""}),
        json!({"kind":"tool_call","id":"t1","name":"Bash","input":{}}),
        json!({"kind":"tool_call","id":"t2","name":"mcp__h7__git","input":{}}),
        json!({"kind":"approval_needed","request_id":"r1","tool":"Bash","input":{},"tool_use_id":"t1"}),
        json!({"kind":"text_delta","text":"stream"}),
        json!({"kind":"text","text":"done"}),
        json!({"kind":"notice","text":"n","level":"info"}),
        json!({"kind":"user","text":"again"}),
        json!({"kind":"ended","reason":"bye"}),
    ]
    .into_iter()
    .map(|v| Arc::new(serde_json::from_value::<Event>(v).unwrap()))
    .collect();
    let rows = chat_rows(&log);
    let ids: Vec<(&str, &str)> = rows.iter().map(|r| (r.kind, r.id.as_str())).collect();
    assert_eq!(
        ids,
        [
            ("user", "user:1"),
            ("thinking", "th1"),
            ("tool", "t1"),
            ("tool", "t2"),
            ("assistant", "assistant:1"),
            ("notice", "notice:1"),
            ("user", "user:2"),
            ("notice", "notice:2"),
        ]
    );
    assert!(rows[2].pending && !rows[3].pending);
    assert_eq!(rows[2].tool_kind, Some("run"));
    assert_eq!(rows[3].tool_kind, Some("mcp"));
    assert!(changes_rows(&log[2]) && !changes_rows(&log[5]));
}

#[test]
fn a_decoration_is_mounted_on_each_row_it_matches_in_each_window_on_the_thread() {
    let surfaces = Surfaces::new();
    let mut runs = decoration("agents", "runs", &["tool"], "label", "ran");
    runs.tool_kinds = Some(vec!["run".into()]);
    surfaces.decorate(runs).unwrap();
    surfaces
        .decorate(decoration("pins", "pin", &["user"], "gutter", "*"))
        .unwrap();
    let (conn, mut lines) = window(4);
    surfaces.attach(&conn);
    let rows = vec![
        user(1),
        tool("t1", "Bash", false),
        tool("t2", "Read", false),
    ];
    surfaces.thread(4, thread("s1", 3, rows));
    let sent = lines.take();
    assert_eq!(
        summary(&sent),
        [
            "view.mount pins/pin#w4#d:user:1 gutter",
            "view.mount agents/runs#w4#d:t1 label",
        ]
    );
    assert_eq!(
        sent[1]["surface"],
        json!({"kind":"decoration","session_id":"s1","row":"t1","place":"label"})
    );
    assert_eq!(sent[1]["tree"]["p"]["text"], "ran t1");
    // A window on no thread, or without the decoration surface, gets none.
    let (segments_only, mut other) = viewer(
        5,
        &["view"],
        json!({"components":["Text"],"surfaces":["segment"]}),
    );
    surfaces.attach(&segments_only);
    surfaces.thread(5, thread("s1", 3, vec![tool("t1", "Bash", false)]));
    assert!(other.take().is_empty());
    surfaces.thread(4, None);
    assert_eq!(types(&lines.take()), ["view.unmount", "view.unmount"]);
}

#[test]
fn new_rows_mount_gone_rows_unmount_and_late_rows_are_dropped() {
    let surfaces = Surfaces::new();
    surfaces
        .decorate(decoration("p", "d", &["tool"], "below", "x"))
        .unwrap();
    let (conn, mut lines) = window(1);
    surfaces.attach(&conn);
    surfaces.thread(1, thread("s", 1, vec![tool("t1", "Bash", false)]));
    lines.take();
    // A new row: only it is rendered.
    let both = vec![tool("t1", "Bash", false), tool("t2", "Bash", false)];
    surfaces.thread(1, thread("s", 2, both));
    assert_eq!(summary(&lines.take()), ["view.mount p/d#w1#d:t2 below"]);
    // Rows read before those came late: nothing changes.
    surfaces.thread(1, thread("s", 1, vec![]));
    assert!(lines.take().is_empty());
    // A row gone (a reload): its views go.
    surfaces.thread(1, thread("s", 3, vec![tool("t2", "Bash", false)]));
    assert_eq!(summary(&lines.take()), ["view.unmount p/d#w1#d:t1 -"]);
    // Another thread: everything of the one before goes first.
    surfaces.thread(1, thread("other", 1, vec![tool("t9", "Bash", false)]));
    assert_eq!(
        summary(&lines.take()),
        ["view.unmount p/d#w1#d:t2 -", "view.mount p/d#w1#d:t9 below"]
    );
}

#[test]
fn one_replace_per_row_by_tier_then_the_users_order_then_name() {
    let surfaces = Surfaces::new();
    let (conn, mut lines) = window(1);
    surfaces.attach(&conn);
    surfaces.thread(1, thread("s", 1, vec![tool("t1", "Task", false)]));
    let mut cards = decoration("agents", "cards", &["tool"], "replace", "card");
    cards.tier = 1;
    surfaces.decorate(cards.clone()).unwrap();
    surfaces
        .decorate(decoration("zed", "big", &["tool"], "replace", "big"))
        .unwrap();
    surfaces
        .decorate(decoration("abc", "alt", &["tool"], "replace", "alt"))
        .unwrap();
    let mounts: Vec<String> = summary(&lines.take());
    assert_eq!(
        mounts.last().unwrap(),
        "view.mount abc/alt#w1#d:t1 below",
        "{mounts:?}"
    );
    assert!(mounts.contains(&"view.mount agents/cards#w1#d:t1 replace".to_string()));
    let shown = |surfaces: &Surfaces| {
        let mut out = Vec::new();
        let inner = surfaces.inner();
        for (view, shown) in &inner.windows[&1].views {
            if let Surface::Decoration { place, .. } = &shown.mounted.surface {
                out.push(format!("{view} {place}"));
            }
        }
        out
    };
    // The lower tier wins; the others draw below.
    assert_eq!(
        shown(&surfaces),
        [
            "abc/alt#w1#d:t1 below",
            "agents/cards#w1#d:t1 replace",
            "zed/big#w1#d:t1 below"
        ]
    );
    assert!((surfaces.conflicts()).contains(&("agents/cards".into(), "zed/big".into())));
    // Same tier: the user's order, then the name.
    surfaces.remove_decoration("agents", "cards");
    assert_eq!(
        shown(&surfaces),
        ["abc/alt#w1#d:t1 replace", "zed/big#w1#d:t1 below"]
    );
    lines.take();
    surfaces.set_order(vec!["zed".into()]);
    let sent = lines.take();
    // Moved by a surface patch, each at its next rev.
    assert_eq!(types(&sent), ["view.patch", "view.patch"]);
    assert_eq!(
        shown(&surfaces),
        ["abc/alt#w1#d:t1 below", "zed/big#w1#d:t1 replace"]
    );
}

#[test]
fn a_row_with_a_pending_approval_is_never_replaced() {
    let surfaces = Surfaces::new();
    surfaces
        .decorate(decoration("p", "card", &["tool"], "replace", "card"))
        .unwrap();
    surfaces
        .decorate(decoration("p", "note", &["tool"], "below", "note"))
        .unwrap();
    let (conn, mut lines) = window(1);
    surfaces.attach(&conn);
    surfaces.thread(1, thread("s", 1, vec![tool("t1", "Bash", true)]));
    // The base row shows; below it, the note still may.
    assert_eq!(summary(&lines.take()), ["view.mount p/note#w1#d:t1 below"]);
    assert!(surfaces.conflicts().is_empty());
    // Answered: the replace comes.
    surfaces.thread(1, thread("s", 2, vec![tool("t1", "Bash", false)]));
    assert_eq!(
        summary(&lines.take())[0],
        "view.mount p/card#w1#d:t1 replace"
    );
    // Asked again (the same call): the replace goes.
    surfaces.thread(1, thread("s", 3, vec![tool("t1", "Bash", true)]));
    assert_eq!(summary(&lines.take()), ["view.unmount p/card#w1#d:t1 -"]);
}

#[test]
fn activate_calls_on_activate_with_the_row_and_renders_it_again() {
    let surfaces = Surfaces::new();
    let calls = Arc::new(Mutex::new(Vec::new()));
    let seen = Arc::clone(&calls);
    let n = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&n);
    let mut cards = decoration("agents", "cards", &["tool"], "replace", "");
    cards.render = Arc::new(move |_, row| {
        Some(text(&format!(
            "{} {}",
            row.id,
            count.load(Ordering::SeqCst)
        )))
    });
    let bump = Arc::clone(&n);
    cards.activate = Some(Arc::new(move |window, row: &ChatRow| {
        seen.lock().unwrap().push(format!("w{window} {}", row.id));
        bump.fetch_add(1, Ordering::SeqCst);
    }));
    surfaces.decorate(cards).unwrap();
    surfaces
        .decorate(decoration("p", "plain", &["tool"], "below", "b"))
        .unwrap();
    let (conn, mut lines) = window(2);
    surfaces.attach(&conn);
    surfaces.thread(2, thread("s", 1, vec![tool("t1", "Task", false)]));
    lines.take();
    let view = "agents/cards#w2#d:t1";
    assert_eq!(
        surfaces.event(2, view, &[], EventKind::Activate, 1),
        Ok(EventResult::default())
    );
    assert_eq!(*calls.lock().unwrap(), ["w2 t1"]);
    let sent = lines.take();
    assert_eq!(types(&sent), ["view.patch"]);
    assert_eq!(sent[0]["ops"][0]["node"]["p"]["text"], "t1 1");
    // A stale event, another kind, or a decoration without OnActivate: no call.
    assert_eq!(
        surfaces.event(2, view, &[], EventKind::Activate, 1),
        Ok(EventResult { stale: true })
    );
    surfaces.event(2, view, &[], EventKind::Select, 2).unwrap();
    surfaces
        .event(2, "p/plain#w2#d:t1", &[], EventKind::Activate, 1)
        .unwrap();
    assert_eq!(calls.lock().unwrap().len(), 1);
    assert_eq!(
        surfaces.event(2, "agents/cards#w2#d:t9", &[], EventKind::Activate, 1),
        Err(ViewError::NoView)
    );
}

#[test]
fn a_custom_row_shows_in_the_windows_on_its_thread() {
    let surfaces = Surfaces::new();
    let (a, mut a_lines) = window(1);
    let (b, mut b_lines) = window(2);
    surfaces.attach(&a);
    surfaces.attach(&b);
    surfaces.thread(1, thread("s1", 1, vec![]));
    surfaces.thread(2, thread("s2", 1, vec![]));
    let row = CustomRow {
        plugin: "todo".into(),
        id: "list".into(),
        session_id: "s1".into(),
        after: Some("t1".into()),
        render: Arc::new(|_| Some(text("3 todos"))),
    };
    surfaces.insert_row(row.clone()).unwrap();
    let sent = a_lines.take();
    assert_eq!(summary(&sent), ["view.mount todo/list#w1#r -"]);
    assert_eq!(
        sent[0]["surface"],
        json!({"kind":"row","session_id":"s1","after":"t1"})
    );
    assert!(b_lines.take().is_empty());
    // A window that comes to the thread gets it; one that goes loses it.
    surfaces.thread(2, thread("s1", 1, vec![]));
    assert_eq!(summary(&b_lines.take()), ["view.mount todo/list#w2#r -"]);
    surfaces.thread(1, thread("s2", 1, vec![]));
    assert_eq!(summary(&a_lines.take()), ["view.unmount todo/list#w1#r -"]);
    surfaces.remove_row("todo", "list", "s1");
    assert_eq!(summary(&b_lines.take()), ["view.unmount todo/list#w2#r -"]);
    let bad = CustomRow {
        id: "a#b".into(),
        ..row
    };
    assert!(surfaces.insert_row(bad).is_err());
}

#[test]
fn a_thread_before_the_greeting_is_shown_once_the_window_is_there() {
    let surfaces = Surfaces::new();
    surfaces
        .decorate(decoration("p", "d", &["tool"], "gutter", "!"))
        .unwrap();
    let (conn, mut lines) = window(1);
    surfaces.thread(1, thread("s", 1, vec![tool("t1", "Bash", false)]));
    assert!(lines.take().is_empty());
    surfaces.attach(&conn);
    assert_eq!(summary(&lines.take()), ["view.mount p/d#w1#d:t1 gutter"]);
    // A window gone forgets an early thread too.
    surfaces.thread(9, thread("s", 1, vec![]));
    surfaces.detach(9);
    assert!(!surfaces.inner().early.contains_key(&9));
}

#[test]
fn removing_a_plugin_takes_its_decorations_and_rows() {
    let surfaces = Surfaces::new();
    let (conn, mut lines) = window(1);
    surfaces.attach(&conn);
    surfaces.thread(1, thread("s", 1, vec![tool("t1", "Bash", false)]));
    surfaces
        .decorate(decoration("a", "win", &["tool"], "replace", "a"))
        .unwrap();
    surfaces
        .decorate(decoration("b", "next", &["tool"], "replace", "b"))
        .unwrap();
    lines.take();
    surfaces.remove_plugin("a");
    let sent = summary(&lines.take());
    assert_eq!(
        sent,
        [
            "view.unmount a/win#w1#d:t1 -",
            "view.patch b/next#w1#d:t1 replace"
        ]
    );
}

#[test]
fn a_decoration_out_of_the_rules_is_refused() {
    let surfaces = Surfaces::new();
    let ok = decoration("p", "d", &["tool"], "below", "x");
    let bad = [
        Decoration {
            place: "over".into(),
            ..ok.clone()
        },
        Decoration {
            rows: vec![],
            ..ok.clone()
        },
        Decoration {
            rows: vec!["card".into()],
            ..ok.clone()
        },
        Decoration {
            tool_kinds: Some(vec!["shell".into()]),
            ..ok.clone()
        },
        Decoration {
            id: "a/b".into(),
            ..ok.clone()
        },
    ];
    for d in bad {
        let what = format!("{d:?}");
        assert!(surfaces.decorate(d).is_err(), "{what}");
    }
    for kind in ROW_KINDS {
        let d = Decoration {
            id: kind.into(),
            rows: vec![kind.into()],
            ..ok.clone()
        };
        surfaces.decorate(d).unwrap();
    }
}

#[test]
fn the_test_file_lists_decorations_that_take_activation() {
    let dir = std::env::temp_dir().join(format!("h7-decorations-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("decorations.json");
    let file = json!([{"plugin":"test","id":"card","rows":["tool"],"tool_kinds":["agent"],
        "place":"replace","tree":{"t":"Text","p":{"text":"card"}},
        "activated":{"t":"Text","p":{"text":"opened"}}}]);
    std::fs::write(&path, file.to_string()).unwrap();
    let list = read_test_decorations(&path);
    assert_eq!(list.len(), 1);
    let d = &list[0];
    let row = tool("t1", "Task", false);
    assert!(d.matches(&row) && !d.matches(&tool("t2", "Bash", false)));
    assert_eq!((d.render)(1, &row), Some(text("card")));
    (d.activate.as_ref().unwrap())(1, &row);
    assert_eq!((d.render)(1, &row), Some(text("opened")));
    std::fs::write(&path, "not json").unwrap();
    assert!(read_test_decorations(&path).is_empty());
    let _ = std::fs::remove_dir_all(&dir);
}
