#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;

use h7_errors::Coded;
use h7_plugins_host::catalog::{self, SERVICES, UseError, Uses};
use h7_plugins_host::manifest::{Manifest, parse};
use h7_services_api::registry::{EVENTS, GRANTS, METHODS};
use h7_services_api::rt::{Consent, ParamDef, ParamKind, ScopeDef, ServiceGrant};

fn manifest(services: &str) -> Manifest {
    manifest_at(4, services)
}

/// A manifest of `schema` (3 is plugin API 2, read with the 0.5
/// vocabulary; 4 is plugin API 3).
fn manifest_at(schema: u32, services: &str) -> Manifest {
    parse(
        &format!(
            "schema = {schema}\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n[services]\n{services}"
        ),
        "plugin.toml",
    )
    .unwrap()
}

/// The problems the parser finds in these `[services]`, as one text.
fn refused(services: &str) -> Option<String> {
    let toml = format!(
        "schema = 4\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n[services]\n{services}"
    );
    let problems = parse(&toml, "plugin.toml").err()?;
    Some(
        problems
            .iter()
            .map(|p| p.message.clone())
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

fn uses(services: &str) -> Uses {
    catalog::uses(&manifest(services), GRANTS).unwrap()
}

/// The tools of `uses` that start with `prefix`.
fn tools_of(uses: &Uses, prefix: &str) -> Vec<String> {
    (uses.tools.iter())
        .filter(|t| t.starts_with(prefix))
        .cloned()
        .collect()
}

#[test]
fn the_catalog_lists_every_schema_service_by_key_and_name() {
    assert!(SERVICES.windows(2).all(|w| w[0].key < w[1].key));
    let plugins = catalog::by_key("plugins").unwrap();
    assert_eq!(plugins.name, "Plugins");
    assert_eq!(catalog::by_name("Plugins").unwrap().key, "plugins");
    assert!(catalog::by_key("nope").is_none());
}

#[test]
fn the_catalog_holds_the_wire_services_and_no_local_one() {
    let schema = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../services/schema");
    let ir = h7_services_gen::build::load_checked(&schema, &schema.join("fields.lock")).unwrap();
    let mut wire: Vec<&str> = (ir.services.iter())
        .filter(|s| !s.local)
        .map(|s| s.key.as_str())
        .collect();
    wire.sort_unstable();
    let keys: Vec<&str> = SERVICES.iter().map(|s| s.key).collect();
    assert_eq!(keys, wire);
    for s in ir.services.iter().filter(|s| s.local) {
        assert!(catalog::by_key(&s.key).is_none(), "{}", s.key);
    }
}

// ---------------------------------------------------------------- table tests

const fn scope(
    name: &'static str,
    basic: bool,
    implies: &'static [&'static str],
    grantable: bool,
    tiers: &'static [&'static str],
    methods: &'static [&'static str],
) -> ScopeDef {
    ScopeDef {
        name,
        doc: "d",
        basic,
        implies,
        grantable,
        sensitive: false,
        consent: Consent::None,
        eager: false,
        tiers,
        methods,
    }
}

/// A `git` with one scope of each kind: basic, listed, implied, not
/// grantable and tier-limited.
static FAKE: [ServiceGrant; 1] = [ServiceGrant {
    key: "git",
    version: (1, 0, 0),
    local: false,
    scopes: &[
        scope("read", true, &[], true, &[], &["git.status"]),
        scope("write", false, &["read"], true, &[], &["git.add_worktree"]),
        scope("admin", false, &["write"], true, &[], &["git.fetch"]),
        scope("secret", false, &[], false, &[], &["git.delete_branch"]),
        scope("gold", false, &[], true, &["official"], &["git.worktrees"]),
        scope("leak", false, &["secret"], true, &[], &["git.watch"]),
    ],
    params: &[],
}];

fn fake(scopes: &str, tier: Option<&str>) -> Result<BTreeSet<String>, UseError> {
    // The parser knows the real git, so the fake's scopes go in by hand.
    let mut m = manifest("git = { version = \"^1\" }\n");
    if let Some(s) = m.services.get_mut("git") {
        s.scopes = scopes
            .split(',')
            .map(|s| s.trim().trim_matches('"').to_string())
            .filter(|s| !s.is_empty())
            .collect();
    }
    catalog::uses_for(&m, &FAKE, tier).map(|u| u.tools)
}

#[test]
fn a_basic_scope_comes_with_the_service() {
    assert_eq!(
        fake("", None).unwrap(),
        BTreeSet::from(["git:read".to_string()])
    );
}

#[test]
fn a_listed_scope_brings_what_it_implies() {
    let got = fake("\"admin\"", None).unwrap();
    let want: BTreeSet<String> = ["git:admin", "git:read", "git:write"]
        .map(String::from)
        .into();
    assert_eq!(got, want);
}

#[test]
fn an_implied_scope_no_plugin_may_hold_is_left_out() {
    let got = fake("\"leak\"", None).unwrap();
    assert!(got.contains("git:leak"), "{got:?}");
    assert!(!got.contains("git:secret"), "{got:?}");
}

#[test]
fn a_listed_scope_that_is_unknown_or_not_grantable_names_the_choices() {
    let err = fake("\"wrte\"", None).unwrap_err();
    let UseError::NoSuchScope { choices, .. } = &err else {
        panic!("{err:?}")
    };
    assert_eq!(choices, &["read", "write", "admin", "gold", "leak"]);
    assert_eq!(err.code(), "h7/manifest_invalid");
    assert!(err.next_step().unwrap().contains("read, write, admin"));
    let err = fake("\"secret\"", None).unwrap_err();
    assert!(matches!(err, UseError::NotGrantable { .. }), "{err:?}");
    assert!(err.next_step().unwrap().contains("read, write"));
}

#[test]
fn a_tier_limited_scope_is_only_for_its_tiers() {
    let err = fake("\"gold\"", Some("community")).unwrap_err();
    assert!(matches!(err, UseError::Tier { .. }), "{err:?}");
    assert!(fake("\"gold\"", Some("official")).is_ok());
    // A dev folder or `plugin check` does not know the tier.
    assert!(fake("\"gold\"", None).is_ok());
}

static NO_BASIC: [ServiceGrant; 1] = [ServiceGrant {
    key: "exec",
    version: (1, 0, 0),
    local: false,
    scopes: &[scope("run", false, &[], true, &[], &["exec.run"])],
    params: &[ParamDef {
        name: "programs",
        kind: ParamKind::Programs,
        required: true,
        values: &[],
        token_tiers: &[],
    }],
}];

#[test]
fn a_tool_no_held_scope_holds_is_never_granted() {
    let m = manifest("exec = { version = \"^1\", programs = [\"git\"] }\n");
    let got = catalog::uses(&m, &NO_BASIC).unwrap();
    assert!(got.tools.is_empty(), "{:?}", got.tools);
}

// ---------------------------------------------------------------- the schema

#[test]
fn git_with_no_scopes_reads_only() {
    // git has no events, so no git:subscribe.
    assert!(!EVENTS.iter().any(|e| e.service == "git"));
    assert_eq!(
        tools_of(&uses("git = { version = \"^1\" }\n"), "git:"),
        ["git:read"]
    );
}

#[test]
fn a_declared_scope_brings_the_scopes_it_implies() {
    let write = uses("git = { version = \"^1\", scopes = [\"write\"] }\n");
    assert_eq!(tools_of(&write, "git:"), ["git:read", "git:write"]);
    let remote = uses("git = { version = \"^1\", scopes = [\"remote\"] }\n");
    assert_eq!(tools_of(&remote, "git:"), ["git:read", "git:remote"]);
}

#[test]
fn exec_run_with_programs_grants_each_program() {
    let m = "exec = { version = \"^1\", scopes = [\"run\"], programs = [\"gh\", \"git\"] }\n";
    assert_eq!(
        tools_of(&uses(m), "exec:"),
        ["exec:gh", "exec:git", "exec:run"]
    );
    // Without run, the programs grant nothing.
    let m = "exec = { version = \"^1\", programs = [\"gh\", \"git\"] }\n";
    assert!(tools_of(&uses(m), "exec:").is_empty());
}

#[test]
fn net_request_with_hosts_grants_the_net_tool_of_each_host_or_wildcard() {
    let m = "net = { version = \"^1\", scopes = [\"request\"], hosts = [\"API.Example.com\", \"*.cdn.example.com\", \"http://localhost:8080\"] }\n";
    assert_eq!(
        tools_of(&uses(m), "net:"),
        [
            "net:*.cdn.example.com",
            "net:api.example.com",
            "net:localhost",
            "net:request"
        ]
    );
    let m = "net = { version = \"^1\", hosts = [\"api.example.com\"] }\n";
    assert!(tools_of(&uses(m), "net:").is_empty());
    assert_eq!(
        catalog::net_tool("https://[::1]:8443").as_deref(),
        Some("net:[::1]")
    );
    assert_eq!(
        catalog::net_tool("*.example.com").as_deref(),
        Some("net:*.example.com")
    );
}

/// Every tool the hand table never granted (0.6.0's list) is a scope no
/// plugin may hold, or no scope at all, and listing it is refused.
const NEVER: &[&str] = &[
    "plugins:manage",
    "logs:read",
    "server:stop",
    "debug:tap",
    "secrets:read",
    "secrets:write",
    "thread:approve",
    "thread:init",
    "thread:spawn",
    "thread:close",
    "gateway:deliver",
    "catalog:follow",
];

#[test]
fn every_former_never_granted_tool_is_refused_when_listed() {
    for tool in NEVER {
        let (key, scope) = tool.split_once(':').unwrap();
        let held = catalog::scope_of_tool(tool);
        assert!(held.is_none_or(|s| !s.grantable), "{tool} is grantable");
        if catalog::by_key(key).is_none() {
            continue;
        }
        let text = refused(&format!(
            "{key} = {{ version = \"*\", scopes = [\"{scope}\"] }}\n"
        ))
        .unwrap_or_else(|| panic!("{tool} was taken"));
        assert!(text.contains(scope), "{tool}: {text}");
    }
}

#[test]
fn no_grant_holds_a_tool_no_plugin_may_hold() {
    // Every service declared with every scope a plugin may list.
    let mut text = String::new();
    // Schedule is never listed: a job declares it.
    for g in (GRANTS.iter()).filter(|g| !g.local && g.key != "plugin" && g.key != "schedule") {
        // Context's provide is never listed: a source declares it.
        let scopes: Vec<String> = (g.scopes.iter())
            .filter(|s| s.grantable && !(g.key == "context" && s.name == "provide"))
            .map(|s| format!("\"{}\"", s.name))
            .collect();
        let scopes = if scopes.is_empty() {
            String::new()
        } else {
            format!(", scopes = [{}]", scopes.join(", "))
        };
        let params: String = (g.params.iter())
            .filter(|p| p.required)
            .map(|p| match p.kind {
                ParamKind::Hosts => format!(", {} = [\"example.com\"]", p.name),
                _ => format!(", {} = [\"git\"]", p.name),
            })
            .collect();
        text.push_str(&format!(
            "{} = {{ version = \"*\"{scopes}{params} }}\n",
            g.key
        ));
    }
    text.push_str("[schedule.job]\nwhy = \"w\"\n");
    text.push_str("[context.x]\ndoc = \"d\"\nmodel_doc = \"m\"\nkinds = [\"text\"]\n");
    let all = uses(&text);
    for tool in NEVER {
        assert!(!all.tools.contains(*tool), "{tool}");
    }
    for m in METHODS {
        let scope = catalog::scope_of_tool(m.requires.tool);
        if scope.is_none_or(|s| !s.grantable) {
            assert!(!all.tools.contains(m.requires.tool), "{}", m.requires.tool);
        }
    }
}

#[test]
fn declaring_thread_grants_only_the_listed_thread_actions() {
    // G4: each action a plugin takes on a thread is a scope it lists.
    assert_eq!(
        tools_of(&uses("thread = { version = \"^1\" }\n"), "thread:"),
        ["thread:subscribe"]
    );
    let all = uses(
        "thread = { version = \"^1\", scopes = [\"send\", \"control\", \"edit\", \"fork\"] }\n",
    );
    assert_eq!(
        tools_of(&all, "thread:"),
        [
            "thread:control",
            "thread:edit",
            "thread:fork",
            "thread:send",
            "thread:subscribe"
        ]
    );
}

#[test]
fn a_plugin_never_holds_the_vaults_tools() {
    let got = uses("secrets = { version = \"^1\", scopes = [\"redact\"] }\n");
    assert!(got.names.contains("Secrets"));
    let grant = h7_identity::Tools::Only(got.tools.clone());
    for tool in ["secrets:read", "secrets:write"] {
        assert!(!grant.allows(tool), "{tool}: {:?}", got.tools);
    }
}

#[test]
fn a_declared_service_with_events_gets_its_subscribe_tool() {
    let got = uses("plugins = { version = \"^1\" }\n");
    assert!(got.names.contains("Plugins"));
    assert_eq!(
        tools_of(&got, "plugins:"),
        ["plugins:read", "plugins:subscribe"]
    );
    assert!(got.forced.is_none());
}

#[test]
fn an_eager_scope_is_reported_only_when_held() {
    let got = uses("approvals = { version = \"^1\", scopes = [\"write\"] }\n");
    assert_eq!(got.forced, Some(("Approvals", "write")));
    assert!(uses("approvals = { version = \"^1\" }\n").forced.is_none());
}

#[test]
fn a_local_service_grants_its_scopes_and_no_name() {
    let got = uses("ui = \"^3.0\"\n");
    assert!(got.names.is_empty(), "{got:?}");
    assert!(got.tools.iter().all(|t| t.starts_with("ui:")), "{got:?}");
    assert!(!got.tools.contains("ui:broadcast"), "{got:?}");
    let theme = uses("theme = \"^3.0\"\n");
    assert!(theme.names.is_empty(), "{theme:?}");
}

#[test]
fn a_local_service_at_a_0_5_range_is_refused_at_start() {
    // One version space (contract spec 7.5): `ui = "^2.0"` asked for the
    // 0.5 UI. Schema 3 still reads it; the grant calculator refuses it.
    let err = catalog::uses(&manifest_at(3, "ui = \"^2.0\"\n"), GRANTS).unwrap_err();
    assert_eq!(err.code(), "h7/plugin_service_version");
}

#[test]
fn schema_4_refuses_0_5_ranges_and_services_with_the_migrate_step() {
    for (services, says) in [
        ("ui = \"^2.0\"\n", "write \"^3.0\""),
        ("storage = \"^2.0\"\n", "write \"^1.0\""),
        (
            "sessions = { version = \"^2.0\", scopes = [\"read\"] }\n",
            "a 0.5 service",
        ),
    ] {
        let text = refused(services).expect(services);
        assert!(text.contains(says), "{services}: {text}");
        assert!(
            text.contains("h7-server plugin migrate"),
            "{services}: {text}"
        );
    }
}

#[test]
fn an_unknown_key_and_a_wrong_version_are_refused_with_codes() {
    // `clipboard` is a 0.5 service with no 0.6 schema service.
    let err = catalog::uses(
        &manifest_at(3, "clipboard = { version = \"^1\" }\n"),
        GRANTS,
    )
    .unwrap_err();
    assert_eq!(
        err,
        UseError::NoSuchService {
            key: "clipboard".into()
        }
    );
    assert_eq!(err.code(), "h7/plugin_service_unknown");
    assert!(err.next_step().is_some());
    let err =
        catalog::uses(&manifest_at(3, "plugins = { version = \"^9\" }\n"), GRANTS).unwrap_err();
    assert_eq!(err.code(), "h7/plugin_service_version");
}

#[test]
fn the_plugin_service_is_reserved() {
    let err = catalog::uses(&manifest("plugin = { version = \"^1\" }\n"), GRANTS).unwrap_err();
    assert_eq!(err, UseError::Reserved);
}

#[test]
fn every_schema_key_takes_scopes_and_the_parser_names_the_choices() {
    let m = manifest("plugins = { version = \"^1\", why = \"to list them\" }\n");
    assert_eq!(m.services["plugins"].why.as_deref(), Some("to list them"));
    // A schema service the 0.5 vocabulary never had takes scopes too.
    let m = manifest("search = { version = \"^1\", scopes = [\"admin\"] }\n");
    assert_eq!(m.services["search"].scopes, ["admin", "query"]);
    let text = refused("search = { version = \"^1\", scopes = [\"x\"] }\n").unwrap();
    assert!(
        text.contains("the scopes of Search are admin, query"),
        "{text}"
    );
    let text = refused("plugins = { version = \"^1\", scopes = [\"manage\"] }\n").unwrap();
    assert!(text.contains("no plugin may hold"), "{text}");
    assert!(text.contains("the scopes of Plugins are read"), "{text}");
    assert!(
        refused("nope = \"^1\"\n").is_some(),
        "a key that is no schema service is still refused"
    );
    assert!(refused("Nope = \"^1\"\n").is_some());
}

#[test]
fn a_0_5_range_on_a_shared_key_keeps_the_0_5_vocabulary_in_schema_3() {
    // `approvals = "^2.0"` is the 0.5 service: in schema 3 its 0.5 scope
    // `narrow` still parses, and the host refuses the range at start.
    let m = manifest_at(
        3,
        "approvals = { version = \"^2.0\", scopes = [\"narrow\"] }\n",
    );
    assert!(
        m.services["approvals"]
            .scopes
            .contains(&"narrow".to_string())
    );
    let err = catalog::uses(&m, GRANTS).unwrap_err();
    assert_eq!(err.code(), "h7/plugin_service_version");
}

/// Which login pays is the person's choice: a plugin sees the accounts when
/// it names the service, and can never choose one.
#[test]
fn a_plugin_reads_accounts_and_never_chooses_one() {
    let got = uses("accounts = \"^1\"\n");
    assert_eq!(
        tools_of(&got, "accounts:"),
        ["accounts:read", "accounts:subscribe"]
    );
    let why = refused("accounts = { version = \"^1\", scopes = [\"use\"] }\n").unwrap();
    assert!(why.contains("no plugin may hold"), "{why}");
    for (service, scopes) in [("thread", "\"control\""), ("catalog", "\"select\"")] {
        let got = uses(&format!(
            "{service} = {{ version = \"*\", scopes = [{scopes}] }}\n"
        ));
        assert!(tools_of(&got, "accounts:").is_empty(), "{service}");
    }
}
