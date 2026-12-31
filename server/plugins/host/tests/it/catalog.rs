#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_errors::Coded;
use h7_plugins_host::catalog::{self, SERVICES, UseError};
use h7_plugins_host::manifest::parse;
use h7_services_api::registry::{EVENTS, METHODS};

fn manifest(services: &str) -> h7_plugins_host::manifest::Manifest {
    parse(
        &format!(
            "schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n[services]\n{services}"
        ),
        "plugin.toml",
    )
    .unwrap()
}

fn refused(services: &str) -> bool {
    let toml = format!(
        "schema = 3\nname = \"p\"\nversion = \"1.0.0\"\ndescription = \"d\"\n[services]\n{services}"
    );
    parse(&toml, "plugin.toml").is_err()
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

#[test]
fn a_declared_service_grants_its_calls_tools_and_its_name() {
    let m = manifest("plugins = { version = \"^1\" }\n");
    let uses = catalog::uses(&m).unwrap();
    assert!(uses.names.contains("Plugins"));
    assert!(uses.tools.contains("plugins:read"), "{:?}", uses.tools);
    assert!(uses.forced.is_none());
}

#[test]
fn no_plugin_is_ever_granted_plugins_manage() {
    // Declaring `plugins` to call List must not hand out install, update,
    // remove and reload (review C2).
    let uses = catalog::uses(&manifest("plugins = { version = \"^1\" }\n")).unwrap();
    assert!(!uses.tools.contains("plugins:manage"), "{:?}", uses.tools);
    for tool in catalog::NEVER_GRANTED {
        assert!(!uses.tools.contains(*tool));
    }
}

/// Declaring `secrets` (for `Secrets:Get`) never lets a plugin list or
/// change the vault: the Warden's tool check refuses `Secrets:Names`,
/// `Set` and `Remove` for its grant.
#[test]
fn a_plugin_never_holds_the_vaults_tools() {
    let uses = catalog::uses(&manifest("secrets = { version = \"^1\" }\n")).unwrap();
    assert!(uses.names.contains("Secrets"));
    let grant = h7_identity::Tools::Only(uses.tools.clone());
    for tool in ["secrets:read", "secrets:write"] {
        assert!(!grant.allows(tool), "{tool}: {:?}", uses.tools);
    }
}

#[test]
fn declaring_thread_grants_the_thread_actions_but_never_approve() {
    // G4: each action a plugin takes on a thread is a tool of the grant,
    // so the install prompt lists it and the Warden checks it.
    let uses = catalog::uses(&manifest("thread = { version = \"^1\" }\n")).unwrap();
    assert!(uses.names.contains("Thread"));
    for tool in [
        "thread:send",
        "thread:control",
        "thread:edit",
        "thread:fork",
    ] {
        assert!(uses.tools.contains(tool), "{tool}: {:?}", uses.tools);
    }
    for tool in [
        "thread:approve",
        "thread:init",
        "thread:spawn",
        "thread:close",
    ] {
        assert!(!uses.tools.contains(tool), "{tool}: {:?}", uses.tools);
    }
}

#[test]
fn a_plugin_that_does_not_declare_thread_gets_no_thread_tool() {
    let uses = catalog::uses(&manifest("threads = { version = \"^1\" }\n")).unwrap();
    assert!(
        uses.tools.iter().all(|t| !t.starts_with("thread:")),
        "{:?}",
        uses.tools
    );
}

#[test]
fn tools_for_never_grants_the_owners_tools() {
    // Declaring `commands` to run /help must not hand out server.log or
    // the server's stop.
    let calls = ["commands:list", "commands:run", "logs:read", "server:stop"];
    let got = catalog::tools_for("commands", &declared(&[]), &[], calls);
    assert_eq!(
        got.into_iter().collect::<Vec<_>>(),
        ["commands:list", "commands:run"]
    );
}

#[test]
fn tools_for_never_grants_debug_tap() {
    // `debug` sees every client link's envelopes: no plugin gets it.
    let got = catalog::tools_for("debug", &declared(&[]), &[], ["debug:tap"]);
    assert!(got.is_empty(), "{got:?}");
}

#[test]
fn a_plugin_reads_accounts_and_never_chooses_one() {
    let calls = ["accounts:read", "accounts:use"];
    for scopes in [&[][..], &["use"], &["read", "use"]] {
        let got = catalog::tools_for("accounts", &declared(scopes), &["read", "use"], calls);
        assert!(!got.contains("accounts:use"), "{scopes:?}");
    }
    let uses = catalog::uses(&manifest("accounts = { version = \"^1\" }\n")).unwrap();
    assert!(uses.tools.contains("accounts:read"));
    assert!(!uses.tools.contains("accounts:use"));
}

#[test]
fn tools_for_never_grants_gateway_deliver() {
    // Delivery sends intents to any window: the host and the commands
    // service call it with their own grants, never a plugin's.
    let got = catalog::tools_for(
        "gateway",
        &declared(&[]),
        &[],
        ["gateway:deliver", "gateway:read"],
    );
    assert_eq!(got.into_iter().collect::<Vec<_>>(), ["gateway:read"]);
}

#[test]
fn tools_for_never_grants_catalog_follow() {
    // Only a thread tells the catalog which route it runs.
    let got = catalog::tools_for(
        "catalog",
        &declared(&[]),
        &[],
        ["catalog:follow", "catalog:select"],
    );
    assert_eq!(got.into_iter().collect::<Vec<_>>(), ["catalog:select"]);
}

#[test]
fn an_unknown_key_and_a_wrong_version_are_refused_with_codes() {
    // `clipboard` is a 0.5 service with no 0.6 schema service.
    let err = catalog::uses(&manifest("clipboard = { version = \"^1\" }\n")).unwrap_err();
    assert_eq!(
        err,
        UseError::NoSuchService {
            key: "clipboard".into()
        }
    );
    assert_eq!(err.code(), "h7/service_unknown");
    assert!(err.next_step().is_some());
    let err = catalog::uses(&manifest("plugins = { version = \"^9\" }\n")).unwrap_err();
    assert_eq!(err.code(), "h7/service_version");
}

#[test]
fn the_plugin_service_is_reserved() {
    let err = catalog::uses(&manifest("plugin = { version = \"^1\" }\n")).unwrap_err();
    assert_eq!(err, UseError::Reserved);
}

#[test]
fn the_parser_accepts_a_schema_key_it_does_not_know_and_refuses_scopes_on_it() {
    let m = manifest("plugins = { version = \"^1\", why = \"to list them\" }\n");
    assert_eq!(m.services["plugins"].why.as_deref(), Some("to list them"));
    assert!(refused(
        "plugins = { version = \"^1\", scopes = [\"x\"] }\n"
    ));
    // A schema service the 0.5 vocabulary never had takes the new branch.
    let m = manifest("search = { version = \"^1\", why = \"w\" }\n");
    assert_eq!(m.services["search"].why.as_deref(), Some("w"));
    assert!(m.services["search"].scopes.is_empty());
    assert!(refused("search = { version = \"^1\", scopes = [\"x\"] }\n"));
    assert!(
        refused("nope = \"^1\"\n"),
        "a key that is no schema service is still refused"
    );
    assert!(refused("Nope = \"^1\"\n"));
}

#[test]
fn a_declared_service_with_events_gets_its_subscribe_tool() {
    let uses = catalog::uses(&manifest("plugins = { version = \"^1\" }\n")).unwrap();
    assert!(uses.tools.contains("plugins:subscribe"), "{:?}", uses.tools);
}

#[test]
fn a_local_table_key_grants_nothing_and_is_not_refused() {
    let uses = catalog::uses(&manifest("ui = \"^2.0\"\n")).unwrap();
    assert!(uses.names.is_empty() && uses.tools.is_empty(), "{uses:?}");
}

fn declared(scopes: &[&str]) -> Vec<String> {
    scopes.iter().map(|s| s.to_string()).collect()
}

#[test]
fn a_tool_named_after_an_undeclared_0_5_scope_is_not_granted() {
    // `narrow` is a 0.5 scope of `approvals`; `read` is not a 0.5 scope.
    let calls = ["approvals:narrow", "approvals:read", "approvals:widen"];
    let vocab = ["narrow", "widen"];
    let none = catalog::tools_for("approvals", &declared(&[]), &vocab, calls);
    assert_eq!(none.into_iter().collect::<Vec<_>>(), ["approvals:read"]);
    let some = catalog::tools_for("approvals", &declared(&["narrow"]), &vocab, calls);
    assert_eq!(
        some.into_iter().collect::<Vec<_>>(),
        ["approvals:narrow", "approvals:read"]
    );
}

#[test]
fn a_declared_scope_brings_the_scopes_it_implies() {
    // git's `write` implies `read`: dispatch declares `write` and reads
    // the status and worktrees it changes.
    let write = catalog::uses(&manifest(
        "git = { version = \"^1\", scopes = [\"write\"] }\n",
    ))
    .unwrap();
    assert!(write.tools.contains("git:write"), "{:?}", write.tools);
    assert!(write.tools.contains("git:read"), "{:?}", write.tools);
    // `read` implies nothing: it never brings `write`.
    let read = catalog::uses(&manifest(
        "git = { version = \"^1\", scopes = [\"read\"] }\n",
    ))
    .unwrap();
    assert!(read.tools.contains("git:read"), "{:?}", read.tools);
    assert!(!read.tools.contains("git:write"), "{:?}", read.tools);
    // Undeclared, neither is granted (decision 5).
    let none = catalog::uses(&manifest("git = { version = \"^1\" }\n")).unwrap();
    assert!(
        !none.tools.contains("git:read") && !none.tools.contains("git:write"),
        "{:?}",
        none.tools
    );
}

#[test]
fn with_implied_follows_implies_through_and_keeps_each_scope_once() {
    use h7_plugins_host::manifest::v2_services::Scope;
    const fn scope(name: &'static str, implies: &'static [&'static str]) -> Scope {
        Scope {
            name,
            implies,
            tiers: &[],
            eager: false,
        }
    }
    let scopes = [
        scope("admin", &["write"]),
        scope("write", &["read"]),
        scope("read", &[]),
    ];
    assert_eq!(
        catalog::with_implied(&declared(&["admin"]), &scopes),
        ["admin", "write", "read"]
    );
    assert_eq!(
        catalog::with_implied(&declared(&["read", "write"]), &scopes),
        ["read", "write"]
    );
    assert_eq!(
        catalog::with_implied(&declared(&["other"]), &scopes),
        ["other"]
    );
}

#[test]
fn tools_for_never_grants_plugins_manage_even_when_declared() {
    let calls = ["plugins:read", "plugins:manage"];
    let got = catalog::tools_for("plugins", &declared(&["manage"]), &["manage"], calls);
    assert_eq!(got.into_iter().collect::<Vec<_>>(), ["plugins:read"]);
}

#[test]
fn a_forced_eager_scope_is_reported_only_when_declared() {
    assert_eq!(
        catalog::forced_for("approvals", "Approvals", &declared(&["narrow"])),
        Some(("Approvals", "narrow"))
    );
    assert_eq!(
        catalog::forced_for("approvals", "Approvals", &declared(&[])),
        None
    );
    assert_eq!(
        catalog::forced_for("plugins", "Plugins", &declared(&["narrow"])),
        None
    );
}

#[test]
fn no_local_key_is_a_schema_service_with_calls_or_events() {
    // `uses` skips local keys before the catalog, so a schema service with
    // one of these keys and calls or events would silently get no grant.
    // No local key is a schema service today: the client actions live in
    // the `actions` service.
    for key in catalog::LOCAL_KEYS {
        if catalog::by_key(key).is_none() {
            continue;
        }
        assert!(
            !METHODS.iter().any(|m| m.service == *key),
            "{key} is a local key and a schema service with calls"
        );
        assert!(
            !EVENTS.iter().any(|e| e.service == *key),
            "{key} is a local key and a schema service with events"
        );
    }
}

#[test]
fn net_hosts_grant_the_net_tool_of_each_host_or_wildcard() {
    let m = manifest(
        "net = { version = \"^1\", hosts = [\"API.Example.com\", \"*.cdn.example.com\", \"http://localhost:8080\"] }\n",
    );
    let uses = catalog::uses(&m).unwrap();
    assert!(uses.tools.contains("net:request"), "{:?}", uses.tools);
    assert!(
        uses.tools.contains("net:api.example.com"),
        "{:?}",
        uses.tools
    );
    assert!(uses.tools.contains("net:localhost"), "{:?}", uses.tools);
    // A wildcard gives the net service's wildcard tool.
    assert!(
        uses.tools.contains("net:*.cdn.example.com"),
        "{:?}",
        uses.tools
    );
    assert_eq!(
        catalog::net_tool("https://[::1]:8443").as_deref(),
        Some("net:[::1]")
    );
    assert_eq!(
        catalog::net_tool("*.example.com").as_deref(),
        Some("net:*.example.com")
    );
}
