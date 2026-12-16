//! The example plugins in `examples/plugins`, on protocol events.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::path::Path;

use h7_lua::{Scripts, UiPiece};
use h7_protocol::{Event, Style};

fn examples() -> Scripts {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/plugins");
    assert!(
        dir.join("model.luau").exists(),
        "{} has no model.luau",
        dir.display()
    );
    let mut scripts = Scripts::load(vec![dir]);
    // Loading shows nothing, not even an error.
    assert_eq!(scripts.take_output(), []);
    scripts
}

/// The status segments the scripts set for `event`, as (key, text, style).
fn segments(scripts: &mut Scripts, event: &Event) -> Vec<(String, String, Option<Style>)> {
    scripts.dispatch(event, None);
    scripts
        .take_output()
        .into_iter()
        .map(|ui| match ui.piece {
            UiPiece::Status {
                key, text, style, ..
            } => (key, text, style),
            other => panic!("not a status piece: {other:?}"),
        })
        .collect()
}

fn status(model: &str) -> Event {
    Event::Status {
        model: Some(model.into()),
        mode: "default".into(),
        busy: false,
    }
}

fn dim() -> Option<Style> {
    Some(Style {
        fg: Some("dim".into()),
        ..Style::default()
    })
}

#[test]
fn the_model_viewer_shows_a_short_model_name() {
    let mut scripts = examples();
    for (model, shown) in [
        ("claude-opus-5-5", "opus 5.5"),
        ("claude-opus-5-5[1m]", "opus 5.5"),
        ("claude-sonnet-4-5-20250929", "sonnet 4.5"),
        ("claude-3-5-haiku-20241022", "haiku 3.5"),
        ("opus", "opus"),
    ] {
        assert_eq!(
            segments(&mut scripts, &status(model)),
            [("model.luau".into(), shown.into(), None)],
            "{model}"
        );
    }
    let started = Event::Started {
        session_id: "s".into(),
        model: "claude-fable-5-2".into(),
        cwd: ".".into(),
        tools: vec![],
        mcp_servers: vec![],
        slash_commands: vec![],
    };
    assert_eq!(
        segments(&mut scripts, &started),
        [("model.luau".into(), "fable 5.2".into(), None)]
    );
}

#[test]
fn context_and_cost_show_after_a_turn() {
    let mut scripts = examples();
    let ended = |used: u64, cost: f64| Event::TurnEnded {
        usage: serde_json::json!({}),
        cost_usd: cost,
        duration_ms: 900,
        context_used: used,
        context_window: 200_000,
    };
    let mut shown = segments(&mut scripts, &ended(24_000, 0.042));
    shown.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(
        shown,
        [
            ("context.luau".into(), "12% context".into(), dim()),
            ("cost.luau".into(), "$0.04".into(), dim()),
            // Without a session the model viewer has no model to show.
            ("model.luau".into(), String::new(), None),
        ]
    );
    let red = Some(Style {
        fg: Some("red".into()),
        ..Style::default()
    });
    let shown = segments(&mut scripts, &ended(170_000, 0.0));
    assert!(shown.contains(&("context.luau".into(), "85% context".into(), red)));
    assert!(!shown.iter().any(|(key, ..)| key == "cost.luau"));
}
