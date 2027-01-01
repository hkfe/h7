//! The trust card (plugin API v3 17.3): the card the host builds for a
//! plugin, line by line, for the kinds of plugin the card must tell apart.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_plugins_host::backends::Shipped;
use h7_plugins_host::catalog;
use h7_plugins_host::grant_diff::{GrantDiff, Held};
use h7_plugins_host::manifest::{Manifest, parse};
use h7_plugins_host::trust_card::{Checks, Facts, TrustCard};
use h7_services_api::registry::GRANTS;

fn manifest(version: &str, body: &str) -> Manifest {
    let text =
        format!("schema = 4\nname = \"p\"\nversion = \"{version}\"\ndescription = \"d\"\n{body}");
    parse(&text, "plugin.toml").unwrap()
}

fn held(m: &Manifest, shipped: &Shipped) -> Held {
    Held::of(m, &catalog::uses(m, GRANTS).unwrap()).with_presets(shipped)
}

/// The card of a community plugin from the registry that the index
/// checked nothing of.
fn card(m: &Manifest, shipped: &Shipped, since: Option<(&str, &GrantDiff)>) -> TrustCard {
    TrustCard::build(&Facts {
        manifest: m,
        held: &held(m, shipped),
        shipped,
        since,
        tier: "community",
        checks: &Checks::default(),
        dev: false,
        revoked: false,
    })
}

fn kiro() -> Shipped {
    let text = "[backend]\nid = \"kiro\"\nname = \"Kiro\"\nkind = \"cli\"\nprotocol = \"acp\"\n\
                [install]\nprogram = \"kiro-cli\"\nargs = [\"acp\"]\n";
    Shipped::from_files([("backends/kiro.toml", text.as_bytes())]).unwrap()
}

#[test]
fn a_sandboxed_plugin_checked_by_the_registry() {
    let m = manifest(
        "1.0.0",
        "authors = [\"Ann\"]\n[services]\n\
         storage = { version = \"^1\", scopes = [\"write\"] }\n\
         net = { version = \"^1\", scopes = [\"request\"], hosts = [\"api.example.com\"] }\n",
    );
    let shipped = Shipped::default();
    let checks = Checks {
        scan: Some("passed".into()),
        quality: Some("gold".into()),
        works_with: vec!["0.6.0".into(), "0.6.1".into()],
        attestation: Some("42".into()),
        commit: Some("0123456789abcdef0123456789abcdef01234567".into()),
    };
    let card = TrustCard::build(&Facts {
        manifest: &m,
        held: &held(&m, &shipped),
        shipped: &shipped,
        since: None,
        tier: "official",
        checks: &checks,
        dev: false,
        revoked: false,
    });
    assert_eq!(
        card.text(),
        "What it can do: Send HTTP requests to the hosts it lists. \
         Read the plugin's own stored data. Change the plugin's own stored data.\n\
         Network: api.example.com\n\
         Author: Ann, verified\n\
         Checks: scan passed; gold; works with H7 0.6.0, 0.6.1; built by H7 CI from 0123456789ab\n\
         Labels: sandboxed"
    );
    let pb = card.to_pb();
    assert_eq!(pb.quality, "gold");
    assert_eq!(pb.attestation, "42");
    assert!(pb.verified);
    assert_eq!(pb.labels, ["sandboxed"]);
}

#[test]
fn a_plugin_with_an_acp_preset_runs_outside_the_sandbox() {
    let m = manifest(
        "1.0.0",
        "[services]\nbackends = { version = \"^1\", scopes = [\"preset\"] }\n",
    );
    let card = card(&m, &kiro(), None);
    assert_eq!(
        card.text(),
        "What it can do: Add agents to the backend list: each runs a program the plugin \
         names, with the arguments it gives. See the backends and their models.\n\
         Programs: kiro-cli\n\
         Outside the sandbox: kiro-cli acp"
    );
    assert!(card.labels.is_empty(), "not sandboxed: {:?}", card.labels);
}

#[test]
fn a_plugin_holding_hooks_check_shows_the_point_and_its_why() {
    let m = manifest(
        "1.0.0",
        "[services]\ngit = { version = \"^1\" }\n\
         [hooks.tool_check]\nwhy = \"Stops pushes to main.\"\n",
    );
    let card = card(&m, &Shipped::default(), None);
    let check = catalog::scope_of_tool("hooks:check").unwrap().doc;
    assert_eq!(
        card.text(),
        format!(
            "What it can do: See the status and worktrees of repositories in your workspaces. \
             {check}\n\
             Hooks: tool_check (Stops pushes to main.)\n\
             Labels: sandboxed"
        )
    );
}

#[test]
fn an_update_shows_what_it_adds_and_drops_since_your_version() {
    let shipped = Shipped::default();
    let old = manifest(
        "1.0.0",
        "[services]\ngit = { version = \"^1\" }\n\
         storage = { version = \"^1\", scopes = [\"write\"] }\n",
    );
    let new = manifest(
        "1.1.0",
        "[services]\ngit = { version = \"^1\" }\n\
         net = { version = \"^1\", scopes = [\"request\"], hosts = [\"api.github.com\"] }\n",
    );
    let diff = GrantDiff::between(&held(&old, &shipped), &held(&new, &shipped));
    let card = card(&new, &shipped, Some(("1.0.0", &diff)));
    assert_eq!(card.since, "1.0.0");
    assert_eq!(
        card.text(),
        "What it can do: See the status and worktrees of repositories in your workspaces. \
         Send HTTP requests to the hosts it lists.\n\
         Network: api.github.com\n\
         Since your version: 1.0.0: adds: send HTTP requests to the hosts it lists; \
         send requests to api.github.com. drops: read the plugin's own stored data; \
         change the plugin's own stored data\n\
         Labels: sandboxed"
    );
}

#[test]
fn each_model_tool_shows_its_description() {
    let m = manifest(
        "1.0.0",
        "[services]\ntools = \"^1.0\"\n[tools.count]\ndescription = \"Counts your notes.\"\n",
    );
    let card = card(&m, &Shipped::default(), None);
    let tools: Vec<(&str, &str)> = (card.tools.iter())
        .map(|e| (e.label.as_str(), e.detail.as_str()))
        .collect();
    assert_eq!(tools, [("count", "Counts your notes.")]);
    assert!(
        card.lines()
            .contains(&("Model tools", "count (Counts your notes.)".to_string())),
        "{}",
        card.text()
    );
}

#[test]
fn a_dev_or_revoked_plugin_is_labelled_so() {
    let m = manifest("1.0.0", "");
    let shipped = Shipped::default();
    let card = TrustCard::build(&Facts {
        manifest: &m,
        held: &held(&m, &shipped),
        shipped: &shipped,
        since: None,
        tier: "",
        checks: &Checks::default(),
        dev: true,
        revoked: true,
    });
    assert_eq!(card.labels, ["sandboxed", "dev", "revoked"]);
    assert!(!card.verified);
    assert_eq!(card.text(), "Labels: sandboxed, dev, revoked");
}
