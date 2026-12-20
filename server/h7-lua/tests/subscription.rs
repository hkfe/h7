//! `h7.on` returns a subscription; `:off()` stops its handler.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_lua::{Scripts, UiPiece};

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn off_stops_one_handler_and_is_idempotent() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("p.luau"),
        r#"local function heard(e, ctx) ctx.notify("a " .. e.kind) end
local a = h7.on("ping", heard)
local b = h7.on("ping", function(e, ctx) ctx.notify("b " .. e.kind) end)
h7.command("off", "off", function(args, ctx)
  a:off()
  a:off()
  ctx.notify(type(b.off))
end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    scripts.dispatch(&serde_json::json!({"kind": "ping"}), None);
    assert_eq!(notices(&mut scripts), ["a ping", "b ping"]);
    assert!(scripts.run_command("off", "", None));
    assert_eq!(notices(&mut scripts), ["function"]);
    scripts.dispatch(&serde_json::json!({"kind": "ping"}), None);
    assert_eq!(notices(&mut scripts), ["b ping"]);
}
