//! The opt-in `usage` plugin (`plugin-registry/usage`): `/usage [days]`
//! lists what `h7.history.usage` gives by day and by model, with bars and
//! estimated costs.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use h7_lua::{
    HistoryAccess, HistoryAnswer, HistoryJob, Level, PluginId, Scripts, Setup, Size, UiPiece,
    UsageRow,
};
use serde_json::Value;

const SIZE: Size = Size {
    columns: 100,
    rows: 30,
};

type Started = Arc<Mutex<Vec<(u64, HistoryJob)>>>;

/// The plugin as H7 installs it, allowed to read the chats, in window 1.
fn load(temp: &Path) -> (Scripts, Started) {
    let plugin = temp.join("scripts").join("usage");
    fs::create_dir_all(&plugin).unwrap();
    let registry = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/usage");
    for entry in fs::read_dir(&registry).unwrap() {
        let path = entry.unwrap().path();
        fs::copy(&path, plugin.join(path.file_name().unwrap())).unwrap();
    }
    let started: Started = Arc::default();
    let seen = Arc::clone(&started);
    let open: BTreeSet<u64> = [1].into();
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![temp.join("scripts")],
        history: Some(HistoryAccess {
            allowed: Arc::new(|p: &PluginId| p.name == "usage"),
            allow: Arc::new(|_: &PluginId| {}),
            start: Arc::new(move |id, job, _| seen.lock().unwrap().push((id, job))),
        }),
        window: Some(Arc::new(move |id| open.contains(&id).then_some(None))),
        ..Setup::default()
    });
    let errors: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
    assert!(errors.is_empty(), "{errors:?}");
    (scripts, started)
}

fn shown(scripts: &mut Scripts) -> Vec<(Option<u64>, UiPiece)> {
    let ui = scripts.take_output();
    let windows = scripts.take_windows();
    (ui.into_iter())
        .map(|ui| (windows.get(&ui.ui_id).copied(), ui.piece))
        .collect()
}

/// The one list shown, in window 1, as JSON.
fn list(scripts: &mut Scripts) -> Value {
    let shown = shown(scripts);
    assert_eq!(shown.len(), 1, "{shown:?}");
    assert_eq!(shown[0].0, Some(1));
    let wire = serde_json::to_value(&shown[0].1).unwrap();
    assert_eq!(wire["kind"], "list", "{wire}");
    wire
}

/// Each row as (id, tokens, cost, bar length).
fn rows(list: &Value) -> Vec<(String, String, String, f64)> {
    let text = |cell: &Value| -> String {
        (cell.as_array().unwrap().iter())
            .map(|s| s["text"].as_str().unwrap().to_string())
            .collect()
    };
    (list["rows"].as_array().unwrap().iter())
        .map(|row| {
            let cells = &row["cells"];
            (
                row["id"].as_str().unwrap().to_string(),
                text(&cells["tokens"]),
                text(&cells["cost"]),
                cells["bar"]["len"].as_f64().unwrap(),
            )
        })
        .collect()
}

fn row(day: &str, model: &str, input: u64, output: u64) -> UsageRow {
    UsageRow {
        day: day.into(),
        model: model.into(),
        input_tokens: input,
        output_tokens: output,
        cache_creation_tokens: 0,
        cache_read_tokens: 0,
        messages: 1,
    }
}

#[test]
fn usage_by_day_and_by_model_with_bars_and_estimates() {
    let temp = tempfile::tempdir().unwrap();
    let (mut scripts, started) = load(temp.path());
    assert!(scripts.run_command_from(Some(1), "usage", "", None));
    // It asks for the last 30 days, and shows nothing until they come (H7
    // may first ask whether it may read the chats).
    assert!(shown(&mut scripts).is_empty());
    // A second /usage meanwhile waits for the first.
    assert!(scripts.run_command_from(Some(1), "usage", "", None));
    let busy = shown(&mut scripts);
    assert!(
        matches!(&busy[..], [(_, UiPiece::Notice { text, .. })] if text.contains("still reading")),
        "{busy:?}"
    );
    let started = started.lock().unwrap().clone();
    assert_eq!(started.len(), 1);
    let HistoryJob::Usage(Some(since)) = started[0].1 else {
        panic!("{:?}", started[0].1);
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    let month = 30 * 86_400_000;
    assert!(
        since + month <= now + 1000 && since + month + 60_000 >= now,
        "{since} {now}"
    );

    let answer = vec![
        row("2026-12-17", "claude-opus-5-5", 1_000_000, 100_000),
        row("2026-12-18", "claude-opus-5-5", 500_000, 0),
        row("2026-12-18", "mystery-model", 0, 100_000),
    ];
    assert!(scripts.scanned(started[0].0, Ok(HistoryAnswer::Usage(answer))));
    let by_day = list(&mut scripts);
    assert_eq!(
        by_day["title"],
        "usage · 30 days · by day · 1.7M tokens · est. $8.00+"
    );
    let days = rows(&by_day);
    assert_eq!(days.len(), 2);
    // Newest first; the day with a model without a price says so.
    assert_eq!(
        (days[0].0.as_str(), days[0].1.as_str(), days[0].2.as_str()),
        ("2026-12-18", "600k", "est. $2.00+")
    );
    assert!((days[0].3 - 6.0 / 11.0).abs() < 1e-9);
    assert_eq!(
        days[1],
        ("2026-12-17".into(), "1.1M".into(), "est. $6.00".into(), 1.0)
    );

    // tab: by model, most tokens first.
    assert!(scripts.view_key_from(Some(1), "usage", "tab", None, SIZE, None));
    let by_model = list(&mut scripts);
    assert_eq!(
        rows(&by_model),
        [
            (
                "claude-opus-5-5".into(),
                "1.6M".into(),
                "est. $8.00".into(),
                1.0
            ),
            (
                "mystery-model".into(),
                "100k".into(),
                "?".into(),
                1.0 / 16.0
            ),
        ]
    );

    // esc closes it.
    assert!(scripts.view_key_from(Some(1), "usage", "esc", None, SIZE, None));
    let closed = shown(&mut scripts);
    assert!(
        matches!(&closed[..], [(_, UiPiece::Close { key })] if key == "usage"),
        "{closed:?}"
    );
}

#[test]
fn a_bad_number_of_days_or_a_refusal_is_a_notice() {
    let temp = tempfile::tempdir().unwrap();
    let (mut scripts, started) = load(temp.path());
    assert!(scripts.run_command_from(Some(1), "usage", "soon", None));
    let shown_now = shown(&mut scripts);
    assert!(
        matches!(&shown_now[..], [(_, UiPiece::Notice { text, level: Level::Warn })]
            if text.contains("whole number of days")),
        "{shown_now:?}"
    );
    assert!(started.lock().unwrap().is_empty());

    assert!(scripts.run_command_from(Some(1), "usage", "7", None));
    assert!(shown(&mut scripts).is_empty());
    let (id, job) = started.lock().unwrap()[0].clone();
    let HistoryJob::Usage(Some(since)) = job else {
        panic!("{job:?}");
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64;
    assert!(since + 7 * 86_400_000 <= now + 1000);
    assert!(scripts.scanned(id, Err("not allowed to read your chats".into())));
    let after = shown(&mut scripts);
    assert!(
        matches!(&after[..], [(_, UiPiece::Close { key }), (_, UiPiece::Notice { text, .. })]
            if key == "usage" && text == "usage: not allowed to read your chats"),
        "{after:?}"
    );

    // The next one reads again.
    assert!(scripts.run_command_from(Some(1), "usage", "1", None));
    assert_eq!(started.lock().unwrap().len(), 2);
    let id = started.lock().unwrap()[1].0;
    assert!(scripts.scanned(id, Ok(HistoryAnswer::Usage(vec![]))));
    let empty = list(&mut scripts);
    assert_eq!(empty["title"], "usage · 1 day · by day");
    assert_eq!(empty["empty"], "no replies from Claude in these days");
}
