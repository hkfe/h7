//! Only a home plugin that declares `history` can read chats once the user
//! allows it. All answers come back through `Scripts::scanned`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::sync::{Arc, Mutex};

use h7_lua::{
    HistoryAccess, HistoryAnswer, HistoryJob, IndexProgress, Level, PluginId, ScanBatch, ScanItem,
    Scripts, SearchHit, Setup, UiPiece, UsageRow,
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
}

const READER: &str = r#"--! permissions: history
h7.command("badusage", "Bad usage", function(args, ctx)
  local ok, err = pcall(h7.history.usage, { since_ms = -1 }, function() end)
  ctx.notify(tostring(err))
end)
h7.command("usage", "Usage", function(args, ctx)
  h7.history.usage({ since_ms = 5 }, function(rows, ctx)
    if rows.error then ctx.notify(rows.error) return end
    local r = rows[1]
    ctx.notify(#rows .. ":" .. r.day .. ":" .. r.model .. ":" .. r.input_tokens .. ":" .. r.output_tokens
      .. ":" .. r.cache_creation_tokens .. ":" .. r.cache_read_tokens .. ":" .. r.messages)
  end)
end)
h7.command("scan", "Scan", function(args, ctx)
  local cursor = nil
  if args ~= "" then cursor = args end
  h7.history.scan(cursor, function(batch, ctx)
    if batch.error then ctx.notify(batch.error) return end
    local item = batch.items[1]
    ctx.notify(batch.cursor .. ":" .. tostring(batch.done) .. ":" .. #batch.items .. ":"
      .. item.chat_id .. ":" .. item.role .. ":" .. item.text .. ":" .. tostring(item.at_ms)
      .. ":" .. tostring(item.cwd) .. ":" .. batch.reset[1] .. ":" .. #batch.gone
      .. ":" .. tostring(batch.restarted))
  end)
end)
local function show(hits, ctx)
  if hits.error then ctx.notify(hits.error) return end
  local h = hits[1]
  ctx.notify(#hits .. ":" .. h.chat_id .. ":" .. h.cwd .. ":" .. h.entry_id .. ":"
    .. h.at_ms .. ":" .. h.role .. ":" .. h.snippet .. ":" .. h.score)
end
h7.command("search", "Search", function(query, ctx)
  h7.history.search(query, show)
end)
h7.command("index", "Index and search", function(query, ctx)
  h7.history.index(function(progress, ctx)
    if progress.error then ctx.notify(progress.error) return end
    ctx.notify(progress.items .. ":" .. progress.chats .. ":" .. tostring(progress.done))
    h7.history.search(query, { limit = 200 }, show)
  end)
end)
h7.command("purge", "Purge", function(args, ctx)
  h7.history.purge(function(result, ctx)
    ctx.notify(result.error or tostring(result.ok))
  end)
end)
h7.command("badsearch", "Bad search", function(args, ctx)
  local function invalid(query, limit, field)
    local ok, err = pcall(h7.history.search, query, { limit = limit }, function() end)
    assert(not ok and string.find(tostring(err), field, 1, true), tostring(err))
  end
  invalid(12, nil, "query")
  invalid(string.rep("é", 257), nil, "512")
  for _, limit in {0, 201, 1.5, "2"} do invalid("hi", limit, "limit") end
  ctx.notify("rejected")
end)
"#;

const SNEAKY: &str = r#"h7.command("sneak", "Scan", function(args, ctx)
  h7.history.scan(nil, function(batch, ctx) end)
end)
h7.command("snoop", "Search", function(args, ctx)
  h7.history.search("hello", function(hits, ctx) end)
end)
"#;

fn load(dir: &std::path::Path, history: &Arc<FakeHistory>) -> Scripts {
    Scripts::load_with(Setup {
        dirs: vec![dir.to_path_buf()],
        history: Some(history.access()),
        ..Setup::default()
    })
}

fn pieces(scripts: &mut Scripts) -> Vec<UiPiece> {
    scripts
        .take_output()
        .into_iter()
        .map(|ui| ui.piece)
        .collect()
}

fn notice(text: &str) -> UiPiece {
    UiPiece::Notice {
        text: text.into(),
        level: Level::Info,
    }
}

fn batch() -> ScanBatch {
    ScanBatch {
        cursor: "c2".into(),
        done: true,
        restarted: false,
        reset: vec!["chat".into()],
        gone: Vec::new(),
        items: vec![ScanItem {
            chat_id: "chat".into(),
            cwd: None,
            entry_id: Some("e".into()),
            at_ms: Some(5),
            role: "user",
            text: "hi".into(),
        }],
    }
}

#[test]
fn a_scan_asks_once_then_calls_back_with_the_batch() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("reader.luau"), READER).unwrap();
    let history = Arc::new(FakeHistory::default());
    let mut scripts = load(temp.path(), &history);
    assert!(scripts.run_command("scan", "", None));
    let output = scripts.take_output();
    assert_eq!(output.len(), 1, "{output:?}");
    let UiPiece::Pick { title, .. } = &output[0].piece else {
        panic!("{output:?}");
    };
    assert!(title.contains("read every Claude chat"), "{title}");
    assert!(history.started.lock().unwrap().is_empty());
    assert!(scripts.reply(&output[0].ui_id, Some(0)));
    assert_eq!(*history.allowed.lock().unwrap(), ["reader"]);
    let started = history.started.lock().unwrap().clone();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].1, HistoryJob::Scan(None));
    assert!(scripts.scanned(started[0].0, Ok(HistoryAnswer::Scan(batch()))));
    assert_eq!(
        pieces(&mut scripts),
        [notice("c2:true:1:chat:user:hi:5:nil:chat:0:false")]
    );
    // Not twice, and the next scan starts at once from its cursor.
    assert!(!scripts.scanned(started[0].0, Ok(HistoryAnswer::Scan(batch()))));
    assert!(scripts.run_command("scan", "c2", None));
    assert!(pieces(&mut scripts).is_empty());
    let started = history.started.lock().unwrap().clone();
    assert_eq!(started.len(), 2);
    assert_eq!(started[1].1, HistoryJob::Scan(Some("c2".into())));
    // One at a time.
    assert!(scripts.run_command("scan", "c2", None));
    assert_eq!(
        pieces(&mut scripts),
        [notice("busy: a scan of this plugin is still going")]
    );
    assert!(scripts.scanned(started[1].0, Err("cannot read".into())));
    assert_eq!(pieces(&mut scripts), [notice("cannot read")]);
}

#[test]
fn a_refused_or_undeclared_history_job_reads_nothing() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("reader.luau"), READER).unwrap();
    fs::write(temp.path().join("sneaky.luau"), SNEAKY).unwrap();
    let history = Arc::new(FakeHistory::default());
    let mut scripts = load(temp.path(), &history);
    for command in ["sneak", "snoop"] {
        assert!(scripts.run_command(command, "", None));
        let shown = pieces(&mut scripts);
        assert!(
            matches!(&shown[..], [UiPiece::Notice { text, level: Level::Error }]
                if text.contains("--! permissions: history")),
            "{shown:?}"
        );
    }
    assert!(scripts.run_command("scan", "", None));
    let output = scripts.take_output();
    assert!(scripts.reply(&output[0].ui_id, Some(1)));
    assert_eq!(
        pieces(&mut scripts),
        [notice("not allowed to read your chats")]
    );
    for command in ["scan", "index", "search", "purge"] {
        assert!(scripts.run_command(command, "hello", None));
        assert_eq!(
            pieces(&mut scripts),
            [notice("not allowed to read your chats")]
        );
    }
    assert!(history.started.lock().unwrap().is_empty());
    assert!(history.allowed.lock().unwrap().is_empty());
}

#[test]
fn usage_comes_back_as_rows() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("reader.luau"), READER).unwrap();
    let history = Arc::new(FakeHistory::default());
    history.allowed.lock().unwrap().push("reader".into());
    let mut scripts = load(temp.path(), &history);
    assert!(scripts.run_command("usage", "", None));
    let started = history.started.lock().unwrap().clone();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].1, HistoryJob::Usage(Some(5)));
    let row = UsageRow {
        day: "2026-12-18".into(),
        model: "opus".into(),
        input_tokens: 1,
        output_tokens: 2,
        cache_creation_tokens: 3,
        cache_read_tokens: 4,
        messages: 5,
    };
    assert!(scripts.scanned(started[0].0, Ok(HistoryAnswer::Usage(vec![row]))));
    assert_eq!(
        pieces(&mut scripts),
        [notice("1:2026-12-18:opus:1:2:3:4:5")]
    );
    // A bad time is the plugin's error; it starts nothing.
    assert!(scripts.run_command("badusage", "", None));
    let shown = pieces(&mut scripts);
    assert!(
        matches!(&shown[..], [UiPiece::Notice { text, .. }] if text.contains("since_ms")),
        "{shown:?}"
    );
    assert_eq!(history.started.lock().unwrap().len(), 1);
}

#[test]
fn search_rejects_bad_queries_and_limits_before_asking() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("reader.luau"), READER).unwrap();
    let history = Arc::new(FakeHistory::default());
    let mut scripts = load(temp.path(), &history);
    assert!(scripts.run_command("badsearch", "", None));
    assert_eq!(pieces(&mut scripts), [notice("rejected")]);
    assert!(history.started.lock().unwrap().is_empty());
}

#[test]
fn index_search_and_purge_share_one_grant_and_one_job_at_a_time() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("reader.luau"), READER).unwrap();
    let history = Arc::new(FakeHistory::default());
    let mut scripts = load(temp.path(), &history);
    assert!(scripts.run_command("index", "hello", None));
    let output = scripts.take_output();
    assert!(history.started.lock().unwrap().is_empty());
    assert!(scripts.reply(&output[0].ui_id, Some(0)));
    let (id, job) = history.started.lock().unwrap().pop().unwrap();
    assert_eq!(job, HistoryJob::Index);
    assert!(scripts.run_command("scan", "", None));
    assert_eq!(
        pieces(&mut scripts),
        [notice("busy: a scan of this plugin is still going")]
    );

    // The callback can immediately search with an explicit limit.
    let progress = IndexProgress {
        items: 7,
        chats: 3,
        done: true,
    };
    assert!(scripts.scanned(id, Ok(HistoryAnswer::Index(progress))));
    assert_eq!(pieces(&mut scripts), [notice("7:3:true")]);
    let (id, job) = history.started.lock().unwrap().pop().unwrap();
    assert_eq!(
        job,
        HistoryJob::Search {
            query: "hello".into(),
            limit: 200,
        }
    );
    let hit = SearchHit {
        chat_id: "chat".into(),
        cwd: Some("dir".into()),
        entry_id: Some("entry".into()),
        at_ms: Some(42),
        role: "user".into(),
        snippet: "[hello] world".into(),
        score: -0.5,
    };
    assert!(scripts.scanned(id, Ok(HistoryAnswer::Search(vec![hit]))));
    assert_eq!(
        pieces(&mut scripts),
        [notice("1:chat:dir:entry:42:user:[hello] world:-0.5")]
    );

    let query = "é".repeat(256);
    assert!(scripts.run_command("search", &query, None));
    let (id, job) = history.started.lock().unwrap().pop().unwrap();
    assert_eq!(job, HistoryJob::Search { query, limit: 50 });
    assert!(scripts.scanned(id, Err("cannot search".into())));
    assert_eq!(pieces(&mut scripts), [notice("cannot search")]);
    assert!(scripts.run_command("purge", "", None));
    let (id, job) = history.started.lock().unwrap().pop().unwrap();
    assert_eq!(job, HistoryJob::Purge);
    assert!(scripts.scanned(id, Ok(HistoryAnswer::Purged)));
    assert_eq!(pieces(&mut scripts), [notice("true")]);
    assert_eq!(*history.allowed.lock().unwrap(), ["reader"]);
}
