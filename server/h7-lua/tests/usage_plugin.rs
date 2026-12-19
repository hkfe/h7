//! The opt-in `usage` plugin (`plugin-registry/usage`): `/usage [days]`
//! combines history by day and model with costs recorded for each thread.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use h7_lua::{
    HistoryAccess, HistoryAnswer, HistoryJob, Level, PluginId, Scripts, SessionInfo, Setup, Size,
    StoreBook, UiPiece, UsageRow,
};
use serde_json::{Value, json};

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
        store: Some(StoreBook::new(temp)),
        sessions: Some(Arc::new(|| {
            vec![
                SessionInfo {
                    session_id: "s1".into(),
                    name: Some("Fix the build".into()),
                    title: "First message".into(),
                    cwd: "/work/build".into(),
                    ..SessionInfo::default()
                },
                SessionInfo {
                    session_id: "s2".into(),
                    title: "Update docs".into(),
                    cwd: "/work/docs".into(),
                    ..SessionInfo::default()
                },
                SessionInfo {
                    session_id: "s3".into(),
                    cwd: "C:\\work\\tests\\".into(),
                    ..SessionInfo::default()
                },
            ]
        })),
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

fn text(cell: &Value) -> String {
    (cell.as_array().unwrap().iter())
        .map(|s| s["text"].as_str().unwrap().to_string())
        .collect()
}

/// Each row as (id, tokens, cost, bar length).
fn rows(list: &Value) -> Vec<(String, String, String, f64)> {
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

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn utc_day(ms: u64) -> String {
    mlua::Lua::new()
        .load(format!("return os.date('!%Y-%m-%d', {})", ms / 1000))
        .eval()
        .unwrap()
}

fn usage(scripts: &mut Scripts, started: &Started, days: &str, answer: Vec<UsageRow>) -> Value {
    assert!(scripts.run_command_from(Some(1), "usage", days, None));
    assert!(shown(scripts).is_empty());
    let id = started.lock().unwrap()[0].0;
    assert!(scripts.scanned(id, Ok(HistoryAnswer::Usage(answer))));
    list(scripts)
}

fn tab(scripts: &mut Scripts) -> Value {
    assert!(scripts.view_key_from(Some(1), "usage", "tab", None, SIZE, None));
    list(scripts)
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
    let now = now_ms();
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
    let by_model = tab(&mut scripts);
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
fn threads_rank_by_reported_cost_and_count_each_turn_once() {
    let temp = tempfile::tempdir().unwrap();
    let (mut scripts, started) = load(temp.path());
    let now = now_ms();
    let events = [
        json!({"kind": "turn_ended", "session_id": "s1", "chat_id": "b", "id": "s1:1:1",
               "at_ms": now - 2_000, "cost_delta_usd": 0.25, "cost_usd": 10.0,
               "usage": {"input_tokens": 100, "output_tokens": 10,
                         "cache_read_input_tokens": 50, "cache_creation_input_tokens": 5}}),
        json!({"kind": "turn_ended", "session_id": "s1", "chat_id": "b", "id": "s1:1:2",
               "at_ms": now - 1_000, "cost_delta_usd": 0.75, "cost_usd": 10.75,
               "usage": {"input_tokens": 10, "output_tokens": 2}}),
        json!({"kind": "turn_ended", "session_id": "s2", "chat_id": "a", "id": "s2:1:1",
               "at_ms": now, "cost_delta_usd": 0.5, "usage": {"input_tokens": 500}}),
    ];
    for event in &events {
        scripts.dispatch(event, None);
    }
    // The last turn of b replays after a different chat finished.
    scripts.dispatch(&events[1], None);

    let by_day = usage(&mut scripts, &started, "7", vec![]);
    let by_model = tab(&mut scripts);
    assert_eq!(by_model["title"], "usage · 7 days · by model");
    let threads = tab(&mut scripts);
    assert_eq!(
        threads["title"],
        "usage · 7 days · by thread · 677 tokens · $1.50"
    );
    assert_eq!(
        rows(&threads),
        [
            ("b".into(), "177".into(), "$1.00".into(), 1.0),
            ("a".into(), "500".into(), "$0.50".into(), 0.5),
        ]
    );
    let first = &threads["rows"][0]["cells"];
    assert_eq!(text(&first["name"]), "Fix the build");
    assert_eq!(text(&first["turns"]), "2 turns");
    assert_eq!(text(&threads["rows"][1]["cells"]["name"]), "Update docs");
    assert_eq!(tab(&mut scripts), by_day);
}

#[test]
fn enter_shows_recent_turns_newest_first_and_esc_returns_to_the_thread() {
    let temp = tempfile::tempdir().unwrap();
    let (mut scripts, started) = load(temp.path());
    let now = now_ms();
    let events = [
        json!({"kind": "turn_ended", "session_id": "s3", "chat_id": "c", "id": "s3:1:1",
               "at_ms": now - 5_000, "duration_ms": 320, "model": "one",
               "usage": {"input_tokens": 5, "output_tokens": 7}}),
        json!({"kind": "turn_ended", "session_id": "s3", "chat_id": "c", "id": "s3:1:2",
               "at_ms": now, "duration_ms": 2_500, "model": "two", "cost_delta_usd": 0.0123}),
    ];
    for event in events {
        scripts.dispatch(&event, None);
    }
    usage(&mut scripts, &started, "", vec![]);
    tab(&mut scripts);
    let threads = tab(&mut scripts);
    let thread = &threads["rows"][0];
    assert_eq!(text(&thread["cells"]["name"]), "tests");
    assert_eq!(text(&thread["cells"]["turns"]), "2 turns");
    let selected = Some(thread["id"].as_str().unwrap().to_string());
    assert!(scripts.view_key_from(Some(1), "usage", "enter", None, SIZE, selected));
    let turns = list(&mut scripts);
    assert_eq!(turns["columns"][0]["kind"], "ago");
    let recent = turns["rows"].as_array().unwrap();
    assert_eq!(recent.len(), 2);
    assert_eq!(turns["selected"], recent[0]["id"]);
    let latest = &recent[0]["cells"];
    assert_eq!(latest["time"]["ago_ms"], now);
    assert_eq!(text(&latest["model"]), "two");
    assert_eq!(text(&latest["duration"]), "2.5s");
    assert_eq!(text(&latest["tokens"]), "0");
    assert_eq!(text(&latest["cost"]), "$0.0123");
    let earlier = &recent[1]["cells"];
    assert_eq!(earlier["time"]["ago_ms"], now - 5_000);
    assert_eq!(text(&earlier["model"]), "one");
    assert_eq!(text(&earlier["duration"]), "320ms");
    assert_eq!(text(&earlier["tokens"]), "12");
    assert_eq!(text(&earlier["cost"]), "$0.0000");

    assert!(scripts.view_key_from(Some(1), "usage", "esc", None, SIZE, None));
    assert_eq!(list(&mut scripts), threads);
}

#[test]
fn todays_cost_outlives_recent_turns_and_other_days_keep_their_estimates() {
    let temp = tempfile::tempdir().unwrap();
    let (mut scripts, started) = load(temp.path());
    let now = now_ms();
    let today = utc_day(now);
    let yesterday = utc_day(now - 86_400_000);
    for turn in 1..=51 {
        scripts.dispatch(
            &json!({"kind": "turn_ended", "session_id": "s1", "chat_id": "b",
                    "id": format!("s1:1:{turn}"), "at_ms": now, "cost_delta_usd": 0.25,
                    "usage": {"input_tokens": turn}}),
            None,
        );
    }
    let other = json!({"kind": "turn_ended", "session_id": "s2", "chat_id": "a",
                       "id": "s2:1:1", "at_ms": now, "cost_delta_usd": 0.25});
    scripts.dispatch(&other, None);
    scripts.dispatch(&other, None);
    let answer = vec![
        row(&yesterday, "claude-opus-5-5", 1_000_000, 0),
        row(&today, "claude-opus-5-5", 500_000, 0),
        row(&today, "mystery-model", 0, 100_000),
    ];
    let by_day = usage(&mut scripts, &started, "", answer);
    let days = rows(&by_day);
    assert_eq!(days[0].0, today);
    assert_eq!(days[0].2, "$13.00");
    assert_eq!(days[1].0, yesterday);
    assert_eq!(days[1].2, "est. $4.00");
    assert_eq!(
        by_day["title"],
        "usage · 30 days · by day · 1.6M tokens · est. $17.00"
    );
    let by_model = tab(&mut scripts);
    assert_eq!(rows(&by_model)[0].2, "est. $6.00");
    let threads = tab(&mut scripts);
    assert_eq!(rows(&threads)[0].2, "$12.75");
    let selected = Some("b".to_string());
    assert!(scripts.view_key_from(Some(1), "usage", "enter", None, SIZE, selected));
    let turns = list(&mut scripts);
    let recent = turns["rows"].as_array().unwrap();
    assert_eq!(recent.len(), 50);
    assert_eq!(text(&recent[0]["cells"]["tokens"]), "51");
    assert_eq!(text(&recent[49]["cells"]["tokens"]), "2");
}

#[test]
fn a_turn_without_a_chat_is_ignored_and_old_chats_stay_out_of_the_window() {
    let temp = tempfile::tempdir().unwrap();
    let (mut scripts, started) = load(temp.path());
    let now = now_ms();
    scripts.dispatch(
        &json!({"kind": "turn_ended", "session_id": "s1", "id": "s1:1:1",
                "at_ms": now, "cost_delta_usd": 1.0}),
        None,
    );
    scripts.dispatch(
        &json!({"kind": "turn_ended", "session_id": "s2", "chat_id": "old", "id": "s2:1:1",
                "at_ms": now - 2 * 86_400_000, "cost_delta_usd": 2.0}),
        None,
    );
    let answer = vec![row(&utc_day(now), "claude-opus-5-5", 500_000, 0)];
    let by_day = usage(&mut scripts, &started, "1", answer);
    assert_eq!(rows(&by_day)[0].2, "est. $2.00");
    tab(&mut scripts);
    let empty = tab(&mut scripts);
    assert_eq!(empty["title"], "usage · 1 day · by thread");
    assert_eq!(empty["rows"], json!([]));
    assert_eq!(
        empty["empty"],
        "no turns recorded yet: costs are kept from now on"
    );
}

#[test]
fn the_newest_300_chats_and_400_days_are_kept_independently() {
    let temp = tempfile::tempdir().unwrap();
    let (mut scripts, started) = load(temp.path());
    let start = now_ms() - 400_u64 * 86_400_000;
    for day in 0..=400_u64 {
        // The oldest chat sorts last. The newest one spans the last 101 days.
        let chat = 300_u64.saturating_sub(day);
        scripts.dispatch(
            &json!({"kind": "turn_ended", "session_id": "s1", "chat_id": format!("c{chat:03}"),
                    "id": format!("s1:1:{day}"), "at_ms": start + day * 86_400_000,
                    "cost_delta_usd": 1.0}),
            None,
        );
    }
    let answer = vec![
        row(&utc_day(start), "claude-opus-5-5", 500_000, 0),
        row(&utc_day(start + 86_400_000), "claude-opus-5-5", 500_000, 0),
    ];
    let days = rows(&usage(&mut scripts, &started, "401", answer));
    assert_eq!(days[0].2, "$1.00");
    assert_eq!(days[1].2, "est. $2.00");
    tab(&mut scripts);
    let chats = rows(&tab(&mut scripts));
    assert_eq!(chats.len(), 300);
    assert_eq!(chats[0].0, "c000");
    assert_eq!(chats[0].2, "$101.00");
    assert!(!chats.iter().any(|chat| chat.0 == "c300"));
}

#[test]
fn a_full_store_drops_the_50_oldest_chats_and_retries_the_turn() {
    let temp = tempfile::tempdir().unwrap();
    let now = now_ms();
    let mut data = json!({"pad": ""});
    for age in 0..51_u64 {
        data[format!("chat/c{age}")] = json!({
            "name": "Older thread", "cwd": "/work", "first_ms": now - age, "last_ms": now - age,
            "turns": 1, "cost": 1.0, "input": 1, "output": 0, "cache_read": 0, "cache_write": 0,
            "recent": []
        });
    }
    let used = serde_json::to_vec(&data).unwrap().len();
    data["pad"] = json!("x".repeat(1024 * 1024 - used));
    let dir = temp.path().join("plugin-data/usage");
    fs::create_dir_all(&dir).unwrap();
    let file = json!({"version": 0, "data": data});
    fs::write(dir.join("store.json"), serde_json::to_vec(&file).unwrap()).unwrap();

    let (mut scripts, started) = load(temp.path());
    let answer = vec![row(&utc_day(now), "claude-opus-5-5", 500_000, 0)];
    usage(&mut scripts, &started, "", answer);
    scripts.dispatch(
        &json!({"kind": "turn_ended", "session_id": "s1", "chat_id": "new", "id": "s1:1:1",
                "at_ms": now, "cost_delta_usd": 2.0}),
        None,
    );
    tab(&mut scripts);
    let chats = rows(&tab(&mut scripts));
    assert_eq!(chats.len(), 2);
    assert_eq!(chats[0].0, "new");
    assert_eq!(chats[0].2, "$2.00");
    assert_eq!(chats[1].0, "c0");
    assert_eq!(rows(&tab(&mut scripts))[0].2, "$2.00");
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
    let now = now_ms();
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
