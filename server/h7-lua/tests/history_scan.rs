//! `h7.history.scan`: only a home plugin that declares `history`, once the
//! user lets it; the batch comes back through `Scripts::scanned`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::sync::{Arc, Mutex};

use h7_lua::{HistoryAccess, Level, PluginId, ScanBatch, ScanItem, Scripts, Setup, UiPiece};

#[derive(Default)]
struct FakeHistory {
    allowed: Mutex<Vec<String>>,
    started: Mutex<Vec<(u64, Option<String>)>>,
}

impl FakeHistory {
    fn access(self: &Arc<Self>) -> HistoryAccess {
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        HistoryAccess {
            allowed: Arc::new(move |p: &PluginId| a.allowed.lock().unwrap().contains(&p.name)),
            allow: Arc::new(move |p: &PluginId| b.allowed.lock().unwrap().push(p.name.clone())),
            scan: Arc::new(move |id, cursor, _| c.started.lock().unwrap().push((id, cursor))),
        }
    }
}

const READER: &str = r#"--! permissions: history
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
"#;

const SNEAKY: &str = r#"h7.command("sneak", "Scan", function(args, ctx)
  h7.history.scan(nil, function(batch, ctx) end)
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
    assert_eq!(started[0].1, None);
    assert!(scripts.scanned(started[0].0, Ok(batch())));
    assert_eq!(
        pieces(&mut scripts),
        [notice("c2:true:1:chat:user:hi:5:nil:chat:0:false")]
    );
    // Not twice, and the next scan starts at once from its cursor.
    assert!(!scripts.scanned(started[0].0, Ok(batch())));
    assert!(scripts.run_command("scan", "c2", None));
    assert!(pieces(&mut scripts).is_empty());
    let started = history.started.lock().unwrap().clone();
    assert_eq!(started.len(), 2);
    assert_eq!(started[1].1.as_deref(), Some("c2"));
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
fn a_refused_or_undeclared_scan_reads_nothing() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("reader.luau"), READER).unwrap();
    fs::write(temp.path().join("sneaky.luau"), SNEAKY).unwrap();
    let history = Arc::new(FakeHistory::default());
    let mut scripts = load(temp.path(), &history);
    assert!(scripts.run_command("sneak", "", None));
    let shown = pieces(&mut scripts);
    assert!(
        matches!(&shown[..], [UiPiece::Notice { text, level: Level::Error }]
            if text.contains("--! permissions: history")),
        "{shown:?}"
    );
    assert!(scripts.run_command("scan", "", None));
    let output = scripts.take_output();
    assert!(scripts.reply(&output[0].ui_id, Some(1)));
    assert_eq!(
        pieces(&mut scripts),
        [notice("not allowed to read your chats")]
    );
    assert!(scripts.run_command("scan", "", None));
    assert_eq!(
        pieces(&mut scripts),
        [notice("not allowed to read your chats")]
    );
    assert!(history.started.lock().unwrap().is_empty());
    assert!(history.allowed.lock().unwrap().is_empty());
}
