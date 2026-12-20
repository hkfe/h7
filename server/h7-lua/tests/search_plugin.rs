//! The default `search` plugin (`plugin-registry/search`): `/search`
//! indexes the chats once allowed, searches, and lists the hits; enter
//! opens a chat.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use h7_lua::{
    HistoryAccess, HistoryAnswer, HistoryJob, IndexProgress, Level, PluginId, Scripts, SearchHit,
    Setup, Size, UiPiece,
};

const SIZE: Size = Size {
    columns: 100,
    rows: 30,
};

#[derive(Default)]
struct FakeHistory {
    allowed: Mutex<Vec<String>>,
    started: Mutex<Vec<(u64, HistoryJob)>>,
}

impl FakeHistory {
    fn access(self: &Arc<Self>) -> HistoryAccess {
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        HistoryAccess {
            allowed: Arc::new(move |p: &PluginId| a.allowed.lock().unwrap().contains(&p.name)),
            allow: Arc::new(move |p: &PluginId| b.allowed.lock().unwrap().push(p.name.clone())),
            start: Arc::new(move |id, job, _| c.started.lock().unwrap().push((id, job))),
        }
    }

    /// The jobs started since the last call.
    fn take(&self) -> Vec<(u64, HistoryJob)> {
        std::mem::take(&mut *self.started.lock().unwrap())
    }
}

/// The plugin as H7 installs it, in window 1, with `history`.
fn load(temp: &Path, history: &Arc<FakeHistory>) -> Scripts {
    let plugin = temp.join("scripts").join("search");
    fs::create_dir_all(&plugin).unwrap();
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/search");
    for entry in fs::read_dir(&registry).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(&path, plugin.join(path.file_name().unwrap())).unwrap();
    }
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![temp.join("scripts")],
        history: Some(history.access()),
        window: Some(Arc::new(|id| (id == 1).then_some(None))),
        ..Setup::default()
    });
    let errors: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
    assert!(errors.is_empty(), "{errors:?}");
    scripts
}

fn pieces(scripts: &mut Scripts) -> Vec<UiPiece> {
    scripts.take_output().into_iter().map(|u| u.piece).collect()
}

fn notices(pieces: &[UiPiece]) -> Vec<(String, Level)> {
    (pieces.iter())
        .filter_map(|p| match p {
            UiPiece::Notice { text, level } => Some((text.clone(), *level)),
            _ => None,
        })
        .collect()
}

fn progress(done: bool) -> HistoryAnswer {
    HistoryAnswer::Index(IndexProgress {
        items: 10,
        chats: 2,
        done,
    })
}

fn hit(chat: &str, snippet: &str) -> SearchHit {
    SearchHit {
        chat_id: chat.into(),
        cwd: Some("/work/api".into()),
        entry_id: None,
        at_ms: Some(1_000),
        role: "user".into(),
        snippet: snippet.into(),
        score: -1.0,
    }
}

/// The text cells of the list's rows, and its title and right edge.
fn list(pieces: &[UiPiece]) -> (String, Option<String>, Vec<(String, String, String)>) {
    let Some(UiPiece::List {
        title, right, rows, ..
    }) = pieces.iter().find(|p| matches!(p, UiPiece::List { .. }))
    else {
        panic!("no list: {pieces:?}");
    };
    let text = |row: &h7_protocol::Row, key: &str| match row.cells.get(key) {
        Some(h7_protocol::Cell::Spans(spans)) => {
            spans.iter().map(|s| s.text.as_str()).collect::<String>()
        }
        _ => String::new(),
    };
    let rows = (rows.iter())
        .map(|row| (row.id.clone(), text(row, "text"), text(row, "where")))
        .collect();
    (title.clone(), right.clone(), rows)
}

#[test]
fn the_first_search_indexes_then_lists_the_hits_and_enter_opens_the_chat() {
    let temp = tempfile::tempdir().unwrap();
    let history = Arc::new(FakeHistory::default());
    history.allowed.lock().unwrap().push("search".into());
    let mut scripts = load(temp.path(), &history);
    assert!(scripts.run_command_from(Some(1), "search", "  kingfisher  ", None));
    assert_eq!(
        notices(&pieces(&mut scripts)),
        [(
            "search: reading your chats into the index, the first time takes a moment".into(),
            Level::Info
        )]
    );
    // Batch by batch until the index caught up.
    let started = history.take();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].1, HistoryJob::Index);
    assert!(scripts.scanned(started[0].0, Ok(progress(false))));
    let started = history.take();
    assert_eq!(started[0].1, HistoryJob::Index);
    assert!(scripts.scanned(started[0].0, Ok(progress(true))));
    let started = history.take();
    assert_eq!(
        started[0].1,
        HistoryJob::Search {
            query: "kingfisher".into(),
            limit: 100,
        }
    );
    let hits = vec![
        hit("chat-1", "saw a [kingfisher]\nby the river"),
        hit("chat-2", "no brackets here"),
    ];
    assert!(scripts.scanned(started[0].0, Ok(HistoryAnswer::Search(hits))));
    let shown = pieces(&mut scripts);
    let (title, right, rows) = list(&shown);
    assert_eq!(title, "search · kingfisher");
    assert_eq!(right.as_deref(), Some("2 hits"));
    assert_eq!(
        rows,
        [
            (
                "1:chat-1".into(),
                "saw a kingfisher by the river".into(),
                "api".into()
            ),
            ("2:chat-2".into(), "no brackets here".into(), "api".into()),
        ]
    );
    // The matched word is the accent.
    let Some(UiPiece::List { rows, .. }) = shown.iter().find(|p| matches!(p, UiPiece::List { .. }))
    else {
        panic!("{shown:?}");
    };
    let Some(h7_protocol::Cell::Spans(spans)) = rows[0].cells.get("text") else {
        panic!("{rows:?}");
    };
    assert_eq!(spans[1].text, "kingfisher");
    assert!(scripts.view_key_from(
        Some(1),
        "search",
        "enter",
        None,
        SIZE,
        Some("1:chat-1".into())
    ));
    assert_eq!(
        pieces(&mut scripts),
        [
            UiPiece::Close {
                key: "search".into()
            },
            UiPiece::Action {
                name: h7_protocol::Action::OpenChat,
                arg: Some("chat-1".into()),
                session_id: None,
                back: None,
            },
        ]
    );
}

#[test]
fn a_search_while_indexing_waits_its_turn() {
    let temp = tempfile::tempdir().unwrap();
    let history = Arc::new(FakeHistory::default());
    history.allowed.lock().unwrap().push("search".into());
    let mut scripts = load(temp.path(), &history);
    assert!(scripts.run_command_from(Some(1), "search", "one", None));
    assert!(scripts.run_command_from(Some(1), "search", "two", None));
    let _ = pieces(&mut scripts);
    // Only the first index call is out: one history call at a time.
    let started = history.take();
    assert_eq!(started.len(), 1, "{started:?}");
    assert!(scripts.scanned(started[0].0, Ok(progress(true))));
    let started = history.take();
    assert_eq!(started.len(), 1, "{started:?}");
    assert!(matches!(&started[0].1, HistoryJob::Index));
    assert!(scripts.scanned(started[0].0, Ok(progress(true))));
    let started = history.take();
    let queries: Vec<HistoryJob> = started.iter().map(|(_, j)| j.clone()).collect();
    assert_eq!(
        queries,
        [HistoryJob::Search {
            query: "one".into(),
            limit: 100
        }]
    );
    assert!(scripts.scanned(started[0].0, Ok(HistoryAnswer::Search(vec![]))));
    let shown = pieces(&mut scripts);
    assert_eq!(list(&shown).1.as_deref(), Some("0 hits"));
    let started = history.take();
    assert_eq!(
        started[0].1,
        HistoryJob::Search {
            query: "two".into(),
            limit: 100
        }
    );
}

#[test]
fn errors_and_purge_and_usage_are_notices() {
    let temp = tempfile::tempdir().unwrap();
    let history = Arc::new(FakeHistory::default());
    history.allowed.lock().unwrap().push("search".into());
    let mut scripts = load(temp.path(), &history);
    assert!(scripts.run_command_from(Some(1), "search", "", None));
    assert_eq!(
        notices(&pieces(&mut scripts)),
        [(
            "search: /search <words>, or /search purge".into(),
            Level::Warn
        )]
    );
    assert!(scripts.run_command_from(Some(1), "search", "x", None));
    let _ = pieces(&mut scripts);
    let started = history.take();
    assert!(scripts.scanned(started[0].0, Err("cannot read".into())));
    assert_eq!(
        notices(&pieces(&mut scripts)),
        [("search: cannot read".into(), Level::Warn)]
    );
    assert!(scripts.run_command_from(Some(1), "search", "purge", None));
    let started = history.take();
    assert_eq!(started[0].1, HistoryJob::Purge);
    assert!(scripts.scanned(started[0].0, Ok(HistoryAnswer::Purged)));
    assert_eq!(
        notices(&pieces(&mut scripts)),
        [("search index deleted".into(), Level::Info)]
    );
}

#[test]
fn the_user_is_asked_once_and_the_search_goes_on_after_allow() {
    let temp = tempfile::tempdir().unwrap();
    let history = Arc::new(FakeHistory::default());
    let mut scripts = load(temp.path(), &history);
    assert!(scripts.run_command_from(Some(1), "search", "river", None));
    let output = scripts.take_output();
    let pick = (output.iter())
        .find(|u| matches!(u.piece, UiPiece::Pick { .. }))
        .unwrap_or_else(|| panic!("{output:?}"));
    assert!(history.take().is_empty());
    assert!(scripts.reply(&pick.ui_id, Some(0)));
    assert_eq!(*history.allowed.lock().unwrap(), ["search"]);
    let started = history.take();
    assert_eq!(started[0].1, HistoryJob::Index);
}
