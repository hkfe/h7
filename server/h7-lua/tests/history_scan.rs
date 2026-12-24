//! Only a home plugin that declares `history` can read chats once the user
//! allows it. All answers come back through `Scripts::scanned`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::sync::{Arc, Mutex};

use h7_lua::{
    HistoryAccess, HistoryAnswer, HistoryJob, Level, PluginId, ScanBatch, ScanItem, Scripts, Setup,
    UiPiece, UsageRow,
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
h7.command("gone", "Gone", function(args, ctx)
  ctx.notify(tostring(h7.history.search) .. ":" .. tostring(h7.history.index) .. ":" .. tostring(h7.history.purge))
end)
"#;

const SNEAKY: &str = r#"h7.command("sneak", "Scan", function(args, ctx)
  h7.history.scan(nil, function(batch, ctx) end)
end)
h7.command("snoop", "Usage", function(args, ctx)
  h7.history.usage(function(rows, ctx) end)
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
    for command in ["scan", "usage"] {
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
fn search_index_and_purge_are_gone() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("reader.luau"), READER).unwrap();
    let history = Arc::new(FakeHistory::default());
    let mut scripts = load(temp.path(), &history);
    assert!(scripts.run_command("gone", "", None));
    assert_eq!(pieces(&mut scripts), [notice("nil:nil:nil")]);
    assert!(history.started.lock().unwrap().is_empty());
}
