#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeMap;

use h7_kernel::{AddrPattern, Address, LogEntry};
use h7_services_api::pb::catalog as c;
use h7_services_api::registry;
use h7_statetree::Value;
use h7_statetree::derive::{DeriveError, Deriver, Op, Tx};
use h7_statetree::traits::TreeRead;
use h7_svc_catalog::{CatalogDeriver, KINDS};
use prost::Message;

struct Empty;

impl TreeRead for Empty {
    fn get(&self, _addr: &Address, _prop: &str) -> Option<&Value> {
        None
    }

    fn exists(&self, _addr: &Address) -> bool {
        false
    }
}

fn a(s: &str) -> Address {
    s.parse().unwrap()
}

fn catalog() -> Address {
    a("h7://you/laptop/catalog/main")
}

fn entry(kind: &str, payload: Vec<u8>) -> LogEntry {
    LogEntry {
        seq: 1,
        prev_hash: h7_kernel::Hash::default(),
        time_ms: 0,
        cause: None,
        actor: a("h7://you/laptop/svc/catalog"),
        kind: kind.into(),
        taint: 0,
        payload: payload.into(),
    }
}

fn derive(owner: &Address, kind: &str, msg: &impl Message) -> Result<Vec<Op>, DeriveError> {
    let mut tx = Tx::new(&Empty);
    CatalogDeriver.derive(owner, &entry(kind, msg.encode_to_vec()), &mut tx)?;
    Ok(tx.into_ops())
}

fn set(addr: &str, prop: &str, value: impl Into<Value>) -> Op {
    Op::Set {
        addr: a(addr),
        prop: prop.into(),
        value: value.into(),
    }
}

#[test]
fn the_kinds_are_catalog_log_kinds_and_the_name_is_fixed() {
    for k in KINDS {
        let e = registry::event_by_log_kind(k).unwrap_or_else(|| panic!("{k} is not logged"));
        assert_eq!(e.service, "catalog");
    }
    assert_eq!(CatalogDeriver.kinds(), &KINDS);
    assert_eq!(CatalogDeriver.name(), "h7-svc-catalog/catalog");
}

#[test]
fn a_provider_set_replaces_the_provider_and_all_its_models() {
    let p = c::ProviderSetEvent {
        id: "claude".into(),
        label: "Claude".into(),
        enabled: true,
        order: 2,
        models: vec![
            c::ModelEntry {
                id: "opus".into(),
                label: "Opus".into(),
                default: true,
                context_window: Some(200_000),
                ..Default::default()
            },
            c::ModelEntry {
                id: "haiku".into(),
                label: "Haiku".into(),
                hidden: true,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let ops = derive(&catalog(), "catalog.provider_set", &p).unwrap();
    let node = "h7://you/laptop/catalog/main/provider/claude";
    let opus = "h7://you/laptop/catalog/main/provider/claude/model/opus";
    let haiku = "h7://you/laptop/catalog/main/provider/claude/model/haiku";
    assert_eq!(
        ops[0],
        Op::Remove { addr: a(node) },
        "the old models go first"
    );
    for op in [
        set(node, "label", "Claude"),
        set(node, "enabled", true),
        set(node, "order", 2u64),
        set(opus, "id", "opus"),
        set(opus, "label", "Opus"),
        set(opus, "default", true),
        set(opus, "order", 0u64),
        set(opus, "context_window", 200_000u64),
        set(opus, "options", Value::List(Vec::new())),
        set(haiku, "order", 1u64),
        set(haiku, "hidden", true),
    ] {
        assert!(ops.contains(&op), "{op:?} is missing from {ops:?}");
    }
    let unset = |addr: &str, prop: &str| {
        !ops.iter()
            .any(|op| matches!(op, Op::Set { addr: x, prop: p, .. } if *x == a(addr) && p == prop))
    };
    assert!(unset(node, "reason"), "an enabled provider has no reason");
    assert!(unset(opus, "hidden"), "a shown model leaves hidden unset");
}

/// The Model node's last segment is the id encoded
/// (`catalog_rules::model_segment`); its `id` prop is the real id.
#[test]
fn a_model_node_keeps_the_real_id_and_ends_in_the_encoded_one() {
    let p = c::ProviderSetEvent {
        id: "claude".into(),
        label: "Claude".into(),
        enabled: true,
        models: vec![c::ModelEntry {
            id: "opus[1m]".into(),
            label: "Opus".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let ops = derive(&catalog(), "catalog.provider_set", &p).unwrap();
    let opus = "h7://you/laptop/catalog/main/provider/claude/model/opus~5B1m~5D";
    for op in [set(opus, "id", "opus[1m]"), set(opus, "label", "Opus")] {
        assert!(ops.contains(&op), "{op:?} is missing from {ops:?}");
    }
}

#[test]
fn a_removed_provider_removes_its_node() {
    let ops = derive(
        &catalog(),
        "catalog.provider_removed",
        &c::ProviderRemovedEvent { id: "codex".into() },
    )
    .unwrap();
    assert_eq!(
        ops,
        [Op::Remove {
            addr: a("h7://you/laptop/catalog/main/provider/codex")
        }]
    );
}

#[test]
fn the_merged_lists_are_written_whole_as_encoded_items() {
    let commands = vec![
        c::Command {
            name: "help".into(),
            source: "builtin".into(),
            ..Default::default()
        },
        c::Command {
            name: "ship".into(),
            source: "plugin:ship".into(),
            ..Default::default()
        },
    ];
    let ops = derive(
        &catalog(),
        "catalog.commands_set",
        &c::CommandsSetEvent {
            commands: commands.clone(),
        },
    )
    .unwrap();
    let [Op::Set { addr, prop, value }] = ops.as_slice() else {
        panic!("one set: {ops:?}");
    };
    assert_eq!((addr, prop.as_str()), (&catalog(), "commands"));
    let Value::List(items) = value else {
        panic!("a list: {value:?}")
    };
    let back: Vec<c::Command> = items
        .iter()
        .map(|v| match v {
            Value::Bytes(b) => c::Command::decode(b.as_ref()).unwrap(),
            other => panic!("not bytes: {other:?}"),
        })
        .collect();
    assert_eq!(back, commands);
}

#[test]
fn the_actions_list_is_written_whole_to_catalog_main() {
    let actions = vec![c::Action {
        id: "actions.threads".into(),
        label: "Threads".into(),
        keys: vec!["ctrl+b".into()],
        mode: c::ActionMode::Global as i32,
        source: "builtin".into(),
        ..Default::default()
    }];
    let ops = derive(
        &catalog(),
        "catalog.actions_set",
        &c::ActionsSetEvent {
            actions: actions.clone(),
        },
    )
    .unwrap();
    let [Op::Set { addr, prop, value }] = ops.as_slice() else {
        panic!("one set: {ops:?}");
    };
    assert_eq!((addr, prop.as_str()), (&catalog(), "actions"));
    let Value::List(items) = value else {
        panic!("a list: {value:?}")
    };
    let back: Vec<c::Action> = items
        .iter()
        .map(|v| match v {
            Value::Bytes(b) => c::Action::decode(b.as_ref()).unwrap(),
            other => panic!("not bytes: {other:?}"),
        })
        .collect();
    assert_eq!(back, actions);
}

/// A tree where catalog/main holds a conflicts list.
struct WithConflicts(Value);

impl TreeRead for WithConflicts {
    fn get(&self, _addr: &Address, prop: &str) -> Option<&Value> {
        (prop == "conflicts").then_some(&self.0)
    }

    fn exists(&self, _addr: &Address) -> bool {
        true
    }
}

#[test]
fn the_conflicts_list_is_written_whole_and_none_unsets_it() {
    let row = c::Conflict {
        name: "deploy".into(),
        kind: c::ConflictKind::Command as i32,
        winner: "plugin:alpha".into(),
        losers: vec!["plugin:zed".into()],
    };
    let ev = c::ConflictsSetEvent {
        conflicts: vec![row.clone()],
    };
    let ops = derive(&catalog(), "catalog.conflicts_set", &ev).unwrap();
    let listed = Value::List(vec![Value::Bytes(row.encode_to_vec().into())]);
    assert_eq!(
        ops,
        [set(
            "h7://you/laptop/catalog/main",
            "conflicts",
            listed.clone()
        )]
    );

    let none = c::ConflictsSetEvent::default();
    assert!(
        derive(&catalog(), "catalog.conflicts_set", &none)
            .unwrap()
            .is_empty(),
        "nothing to unset"
    );
    let tree = WithConflicts(listed);
    let mut tx = Tx::new(&tree);
    CatalogDeriver
        .derive(
            &catalog(),
            &entry("catalog.conflicts_set", none.encode_to_vec()),
            &mut tx,
        )
        .unwrap();
    assert_eq!(
        tx.into_ops(),
        [set(
            "h7://you/laptop/catalog/main",
            "conflicts",
            Value::Null
        )]
    );
}

#[test]
fn a_selection_goes_to_the_threads_selection_node() {
    let s = c::SelectedEvent {
        thread: "h7://you/laptop/thread/t1".into(),
        provider: "claude".into(),
        model: "opus".into(),
        options: BTreeMap::from([("effort".to_owned(), "high".to_owned())]),
        account: None,
    };
    let ops = derive(&catalog(), "catalog.selected", &s).unwrap();
    let node = "h7://you/laptop/thread/t1/selection/current";
    assert_eq!(
        ops,
        [
            set(node, "provider", "claude"),
            set(node, "model", "opus"),
            set(
                node,
                "options",
                Value::Map(BTreeMap::from([(
                    "effort".to_owned(),
                    Value::Str("high".into())
                )]))
            ),
        ]
    );
}

#[test]
fn a_selection_names_its_account() {
    let s = c::SelectedEvent {
        thread: "h7://you/laptop/thread/t1".into(),
        provider: "claude".into(),
        model: "opus".into(),
        account: Some("work".into()),
        ..Default::default()
    };
    let ops = derive(&catalog(), "catalog.selected", &s).unwrap();
    let node = "h7://you/laptop/thread/t1/selection/current";
    assert!(ops.contains(&set(node, "account", "work")), "{ops:?}");

    // A later pick without one goes back to the default login.
    let later = c::SelectedEvent { account: None, ..s };
    let tree = WithAccount(Value::Str("work".into()));
    let mut tx = Tx::new(&tree);
    CatalogDeriver
        .derive(
            &catalog(),
            &entry("catalog.selected", later.encode_to_vec()),
            &mut tx,
        )
        .unwrap();
    assert!(
        tx.into_ops().contains(&set(node, "account", Value::Null)),
        "the old account is cleared"
    );
}

/// A tree where every node holds an account.
struct WithAccount(Value);

impl TreeRead for WithAccount {
    fn get(&self, _addr: &Address, prop: &str) -> Option<&Value> {
        (prop == "account").then_some(&self.0)
    }

    fn exists(&self, _addr: &Address) -> bool {
        true
    }
}

#[test]
fn a_provider_lists_its_accounts_and_none_leaves_the_prop_unset() {
    let work = c::Account {
        id: "work".into(),
        label: "Work".into(),
    };
    let p = c::ProviderSetEvent {
        id: "claude".into(),
        label: "Claude".into(),
        enabled: true,
        accounts: vec![work.clone()],
        ..Default::default()
    };
    let ops = derive(&catalog(), "catalog.provider_set", &p).unwrap();
    let node = "h7://you/laptop/catalog/main/provider/claude";
    let accounts = set(
        node,
        "accounts",
        Value::List(vec![Value::Bytes(work.encode_to_vec().into())]),
    );
    assert!(ops.contains(&accounts), "{ops:?}");

    let none = c::ProviderSetEvent {
        accounts: Vec::new(),
        ..p
    };
    let ops = derive(&catalog(), "catalog.provider_set", &none).unwrap();
    assert!(
        !ops.iter()
            .any(|op| matches!(op, Op::Set { prop, .. } if prop == "accounts")),
        "{ops:?}"
    );
}

#[test]
fn a_provider_lists_its_hook_coverage() {
    let tool_check = c::HookCoverage {
        point: "tool.check".into(),
        reach: c::HookReach::Asked as i32,
    };
    let p = c::ProviderSetEvent {
        id: "codex".into(),
        label: "Codex".into(),
        enabled: true,
        hook_coverage: vec![tool_check.clone()],
        ..Default::default()
    };
    let ops = derive(&catalog(), "catalog.provider_set", &p).unwrap();
    let node = "h7://you/laptop/catalog/main/provider/codex";
    let coverage = set(
        node,
        "hook_coverage",
        Value::List(vec![Value::Bytes(tool_check.encode_to_vec().into())]),
    );
    assert!(ops.contains(&coverage), "{ops:?}");

    // A provider from before 1.7 says nothing: the prop stays unset.
    let old = c::ProviderSetEvent {
        hook_coverage: Vec::new(),
        ..p
    };
    let ops = derive(&catalog(), "catalog.provider_set", &old).unwrap();
    assert!(
        !ops.iter()
            .any(|op| matches!(op, Op::Set { prop, .. } if prop == "hook_coverage")),
        "{ops:?}"
    );
}

#[test]
fn a_thread_lists_its_selection_and_a_selection_subscription_sees_it() {
    let thread = registry::NODES
        .iter()
        .find(|n| n.service == "tree" && n.node == "Thread")
        .unwrap();
    assert!(thread.children.contains(&"catalog.Selection"));
    // What a client subscribes to (contract 6.3), not `**`.
    let me = a("h7://you/laptop/client/tui-1");
    let selections = AddrPattern::parse("thread/*/selection/*", &me).unwrap();
    let threads = AddrPattern::parse("thread/*", &me).unwrap();
    let s = c::SelectedEvent {
        thread: "h7://you/laptop/thread/t1".into(),
        provider: "codex".into(),
        model: "gpt-5".into(),
        options: BTreeMap::from([
            ("effort".to_owned(), "high".to_owned()),
            ("mode".to_owned(), "plan".to_owned()),
        ]),
        account: None,
    };
    let ops = derive(&catalog(), "catalog.selected", &s).unwrap();
    assert!(!ops.is_empty());
    for op in &ops {
        let Op::Set { addr, .. } = op else {
            panic!("a selection only sets props: {op:?}");
        };
        assert!(selections.matches(addr), "{addr}");
        assert!(!threads.matches(addr), "{addr} is not the thread itself");
    }
}

#[test]
fn a_log_that_is_not_the_catalogs_is_an_address_error_with_no_ops() {
    let err = derive(
        &a("h7://you/laptop/plugin/notes"),
        "catalog.provider_removed",
        &c::ProviderRemovedEvent { id: "x".into() },
    )
    .unwrap_err();
    assert!(matches!(err, DeriveError::Address(_)), "{err:?}");
}

/// The provider facts land on its node when the backend gave them; an old
/// entry without them leaves them unset, which reads as false.
/// How the provider's agent gets plugin tools (plugin API v3 14.1): a
/// thread on a `none` provider shows its plugin tools as not available.
#[test]
fn a_provider_says_how_its_agent_gets_plugin_tools() {
    let p = c::ProviderSetEvent {
        id: "api".into(),
        label: "Claude API".into(),
        enabled: true,
        plugin_tools: Some(c::PluginTools::Native as i32),
        ..Default::default()
    };
    let ops = derive(&catalog(), "catalog.provider_set", &p).unwrap();
    let node = "h7://you/laptop/catalog/main/provider/api";
    let native = Value::I64(i64::from(c::PluginTools::Native as i32));
    assert!(ops.contains(&set(node, "plugin_tools", native)), "{ops:?}");

    let none = c::ProviderSetEvent {
        plugin_tools: Some(c::PluginTools::None as i32),
        ..p.clone()
    };
    let ops = derive(&catalog(), "catalog.provider_set", &none).unwrap();
    let unavailable = Value::I64(i64::from(c::PluginTools::None as i32));
    assert!(
        ops.contains(&set(node, "plugin_tools", unavailable)),
        "{ops:?}"
    );

    // A provider from before 1.8 says nothing: the prop stays unset.
    let old = c::ProviderSetEvent {
        plugin_tools: None,
        ..p
    };
    let ops = derive(&catalog(), "catalog.provider_set", &old).unwrap();
    assert!(
        !ops.iter()
            .any(|op| matches!(op, Op::Set { prop, .. } if prop == "plugin_tools")),
        "{ops:?}"
    );
}

#[test]
fn takes_over_and_default_are_written_on_the_provider_node() {
    let node = "h7://you/laptop/catalog/main/provider/claude";
    let p = c::ProviderSetEvent {
        id: "claude".into(),
        label: "Claude".into(),
        enabled: true,
        takes_over: Some(true),
        default: Some(false),
        ..Default::default()
    };
    let ops = derive(&catalog(), "catalog.provider_set", &p).unwrap();
    assert!(ops.contains(&set(node, "takes_over", true)), "{ops:?}");
    assert!(ops.contains(&set(node, "default", false)), "{ops:?}");
    let old = c::ProviderSetEvent {
        takes_over: None,
        default: None,
        ..p
    };
    let ops = derive(&catalog(), "catalog.provider_set", &old).unwrap();
    assert!(
        !ops.iter().any(
            |op| matches!(op, Op::Set { prop, .. } if prop == "takes_over" || prop == "default")
        ),
        "{ops:?}"
    );
}
