//! `h7.api.version` and `h7.api.has` from a plugin.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;

use h7_lua::{API_VERSION, Scripts, UiPiece};

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

#[test]
fn a_plugin_reads_the_api_version_and_probes_features() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("probe.luau"),
        r#"h7.command("probe", "probe", function(args, ctx)
  ctx.notify(h7.api.version)
  ctx.notify(tostring(h7.api.has("no-such-feature")) .. " " .. tostring(h7.api.has("future")))
  ctx.notify(tostring(pcall(function() h7.api.version = "9.9.9" end)))
end)"#,
    )
    .unwrap();
    let mut scripts = Scripts::load(vec![dir.path().into()]);
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    assert!(scripts.run_command("probe", "", None));
    assert_eq!(notices(&mut scripts), [API_VERSION, "false true", "false"]);
}

#[test]
fn has_matches_the_features_table() {
    for feature in h7_lua::api_version::KNOWN {
        assert_eq!(
            h7_lua::api_version::has(feature),
            h7_lua::api_version::FEATURES.contains(feature)
        );
    }
}
