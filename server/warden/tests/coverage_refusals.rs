//! Coverage of the Warden's error paths: every `Refusal` code, the
//! budget refusals driven through `MemoryBudgets`, and the coded errors
//! of the jail, the vault, the action and taint vocabulary and the sender
//! cache.
//!
//! On core-0.6 today only `Budgets::admit` returns a `Refusal`; the other
//! sixteen come from `Warden::check` (Plan 4 Task 11, not merged yet).
//! Until it lands, their code and next step are pinned per variant here,
//! so a swapped or renamed code fails a test. The real triggers move here
//! once `Warden::check` exists.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;

use h7_warden::{
    Action, ActorKind, BudgetCaps, BudgetKey, BudgetLevel, Budgets, Charge, Jail, JailError,
    MAX_VAULT_BYTES, MemoryBudgets, PathAccess, Paths, Refusal, SecretName, SecretSink,
    SecretValue, SenderCache, Taint, Vault, VaultError,
};

/// Every variant with the code it must render and the next step it must
/// give. Pinned text: changing a code is a wire change (Plan 11 registers
/// them), so it should fail here first.
fn pinned() -> Vec<(Refusal, &'static str, &'static str)> {
    const GRANT_FIRST: &str = "send the full grant token on this link first";
    const WORKSPACE: &str = "open the thread in a workspace on this node";
    const BUDGET: &str = "raise the budget or start a new thread";
    const SENDER_BUG: &str = "fix the sender: this is a bug, run /log for details";
    vec![
        (Refusal::GrantMissing, "h7/grant_missing", GRANT_FIRST),
        (
            Refusal::GrantInvalid("bad signature".into()),
            "h7/grant_invalid",
            "ask the owner for a new grant",
        ),
        (
            Refusal::GrantUntrusted,
            "h7/grant_untrusted",
            "trust the issuing node's key, or ask this node for a grant",
        ),
        (
            Refusal::GrantExpired,
            "h7/grant_expired",
            "ask the parent thread or the owner for a fresh grant",
        ),
        (
            Refusal::GrantUnknownRef,
            "h7/grant_unknown_ref",
            GRANT_FIRST,
        ),
        (
            Refusal::GrantSenderMismatch("laptop".into()),
            "h7/grant_sender_mismatch",
            "send from the node this link belongs to; relaying is not supported in 0.6.0",
        ),
        (
            Refusal::GrantOwnerMismatch("mallory".into()),
            "h7/grant_owner_mismatch",
            "use a grant from the receiver's owner",
        ),
        (
            Refusal::IsolationUnavailable("I3".into()),
            "h7/isolation_unavailable",
            "ask for I0, I1 or I2 (I2 runs as I1 in 0.6.0)",
        ),
        (
            Refusal::ToolNotGranted("Bash".into()),
            "h7/tool_not_granted",
            "ask for a grant that lists this tool",
        ),
        (
            Refusal::ToolPathsUnknown("Bash".into()),
            "h7/tool_paths_unknown",
            "run this tool at I0, or use a tool whose paths the approval hook can list",
        ),
        (Refusal::NoWorkspace, "h7/no_workspace", WORKSPACE),
        (
            Refusal::WorkspaceUnknown("ws://you/laptop/h7".into()),
            "h7/workspace_unknown",
            WORKSPACE,
        ),
        (
            Refusal::PathOutsideWorkspace("/etc/passwd".into()),
            "h7/path_outside_workspace",
            "use a path inside the workspace",
        ),
        (
            Refusal::ReadOnly("src/main.rs".into()),
            "h7/read_only",
            "ask for a grant without read-only",
        ),
        (Refusal::TokenBudget, "h7/budget_tokens", BUDGET),
        (Refusal::WallBudget, "h7/budget_wall", BUDGET),
        (
            Refusal::Concurrency(4),
            "h7/budget_concurrency",
            "the thread queues children over the limit; seeing this is a bug in the caller, run /log",
        ),
        (Refusal::UnknownCause, "h7/unknown_cause", SENDER_BUG),
        (Refusal::LinkControl, "h7/link_control", SENDER_BUG),
    ]
}

#[test]
fn each_refusal_renders_its_own_pinned_code_and_next_step() {
    let all = pinned();
    assert_eq!(all.len(), Refusal::CODES.len());
    for (i, (r, code, step)) in all.iter().enumerate() {
        assert_eq!(r.code(), *code, "{r:?}");
        assert_eq!(
            Refusal::CODES[i],
            *code,
            "CODES is in declaration order: {r:?}"
        );
        assert_eq!(r.next_step(), *step, "{r:?}");
        assert!(!r.next_step().trim().is_empty(), "{r:?}");
        let msg = r.to_string();
        assert!(!msg.is_empty() && !msg.contains("h7/"), "{msg:?}");
        // Clone and Eq are part of the public vocabulary.
        assert_eq!(r.clone(), *r);
    }
    let codes: BTreeSet<&str> = all.iter().map(|(_, c, _)| *c).collect();
    assert_eq!(codes.len(), all.len(), "codes are unique");
}

#[test]
fn refusal_messages_carry_the_detail_they_name() {
    assert_eq!(
        Refusal::GrantInvalid("bad signature".into()).to_string(),
        "the grant is not valid: bad signature"
    );
    assert_eq!(
        Refusal::Concurrency(4).to_string(),
        "too many children at once (limit 4)"
    );
    assert_eq!(
        Refusal::GrantSenderMismatch("laptop".into()).to_string(),
        "the sender's node \"laptop\" is not the node this link authenticated"
    );
    assert_eq!(
        Refusal::PathOutsideWorkspace("/etc/passwd".into()).to_string(),
        "\"/etc/passwd\" is outside the workspace"
    );
    assert_ne!(Refusal::Concurrency(1), Refusal::Concurrency(2));
    assert_ne!(
        Refusal::ReadOnly("a".into()),
        Refusal::PathOutsideWorkspace("a".into())
    );
}

// ---- budgets: the three refusals the public API produces today ----

fn level(id: u8, caps: BudgetCaps) -> BudgetLevel {
    BudgetLevel {
        key: BudgetKey([id; 32]),
        caps,
        expires_ms: 1_000_000,
    }
}

fn assert_refusal(got: Result<(), Refusal>, code: &str) -> Refusal {
    let r = got.expect_err(code);
    assert_eq!(r.code(), code);
    assert!(!r.next_step().is_empty(), "{code}");
    r
}

#[test]
fn budget_tokens_is_refused_through_admit() {
    let b = MemoryBudgets::new();
    let chain = [level(
        1,
        BudgetCaps {
            tokens: Some(10),
            ..BudgetCaps::default()
        },
    )];
    b.admit(&chain, Charge::Use, 0).unwrap();
    b.record_tokens(&chain, 9);
    b.admit(&chain, Charge::Use, 1).unwrap();
    b.record_tokens(&chain, 1);
    let r = assert_refusal(b.admit(&chain, Charge::Use, 2), "h7/budget_tokens");
    assert_eq!(r, Refusal::TokenBudget);
    // A spawn is refused on tokens too, before the child check.
    assert_refusal(b.admit(&chain, Charge::SpawnChild, 3), "h7/budget_tokens");
}

#[test]
fn a_zero_token_cap_refuses_the_first_envelope() {
    let b = MemoryBudgets::new();
    let chain = [level(
        2,
        BudgetCaps {
            tokens: Some(0),
            ..BudgetCaps::default()
        },
    )];
    assert_refusal(b.admit(&chain, Charge::Use, 0), "h7/budget_tokens");
    assert_eq!(b.levels(), 0, "a refusal keeps no usage");
}

#[test]
fn budget_wall_is_refused_through_admit() {
    let b = MemoryBudgets::new();
    let chain = [level(
        3,
        BudgetCaps {
            wall_ms: Some(100),
            ..BudgetCaps::default()
        },
    )];
    b.admit(&chain, Charge::Use, 1_000).unwrap();
    b.admit(&chain, Charge::Use, 1_099).unwrap();
    let r = assert_refusal(b.admit(&chain, Charge::Use, 1_100), "h7/budget_wall");
    assert_eq!(r, Refusal::WallBudget);
    // A clock that goes backwards counts as no time passed.
    b.admit(&chain, Charge::Use, 500).unwrap();
}

#[test]
fn budget_concurrency_is_refused_through_admit_and_names_the_cap() {
    let b = MemoryBudgets::new();
    let chain = [level(
        4,
        BudgetCaps {
            children: Some(2),
            ..BudgetCaps::default()
        },
    )];
    b.admit(&chain, Charge::SpawnChild, 0).unwrap();
    b.admit(&chain, Charge::SpawnChild, 0).unwrap();
    let r = assert_refusal(
        b.admit(&chain, Charge::SpawnChild, 0),
        "h7/budget_concurrency",
    );
    assert_eq!(r, Refusal::Concurrency(2));
    // A plain envelope is never refused on children.
    b.admit(&chain, Charge::Use, 0).unwrap();
    b.child_done(&chain);
    b.admit(&chain, Charge::SpawnChild, 0).unwrap();
    assert_eq!(b.children(&chain[0].key), 2);
}

#[test]
fn the_root_level_refuses_before_a_roomier_child_level() {
    let b = MemoryBudgets::new();
    let root = level(
        5,
        BudgetCaps {
            children: Some(1),
            ..BudgetCaps::default()
        },
    );
    let child = level(
        6,
        BudgetCaps {
            children: Some(5),
            ..BudgetCaps::default()
        },
    );
    b.admit(&[root, child], Charge::SpawnChild, 0).unwrap();
    let r = assert_refusal(
        b.admit(&[root, child], Charge::SpawnChild, 0),
        "h7/budget_concurrency",
    );
    assert_eq!(r, Refusal::Concurrency(1), "the root's cap is named");
    assert_eq!(b.children(&child.key), 1, "the refusal took no slot");
    assert_eq!(b.tokens_used(&BudgetKey([99; 32])), 0);
    assert_eq!(b.children(&BudgetKey([99; 32])), 0);
}

#[test]
fn budgets_work_behind_the_trait_object() {
    let b: Arc<dyn Budgets> = Arc::new(MemoryBudgets::new());
    let chain = [level(
        7,
        BudgetCaps {
            tokens: Some(1),
            wall_ms: Some(10),
            children: Some(1),
        },
    )];
    b.admit(&chain, Charge::Use, 0).unwrap();
    b.record_tokens(&chain, 1);
    assert_refusal(b.admit(&chain, Charge::Use, 1), "h7/budget_tokens");
}

// ---- jail: the errors Task 11 maps to path_outside_workspace ----

fn jail() -> (tempfile::TempDir, Jail) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("src")).unwrap();
    std::fs::write(dir.path().join("src").join("a.rs"), b"fn main() {}").unwrap();
    let jail = Jail::new(dir.path()).unwrap();
    (dir, jail)
}

#[test]
fn each_jail_error_is_reachable_and_names_the_path() {
    let (dir, jail) = jail();
    let missing = dir.path().join("nope");
    match Jail::new(&missing) {
        Err(JailError::Root(shown)) => assert!(shown.ends_with("nope"), "{shown}"),
        other => panic!("{other:?}"),
    }
    let file = dir.path().join("src").join("a.rs");
    assert!(matches!(Jail::new(&file), Err(JailError::Root(_))));
    match jail.resolve(Path::new("../../x")) {
        Err(e @ JailError::Outside(_)) => {
            assert!(e.to_string().contains("outside the jail"), "{e}")
        }
        other => panic!("{other:?}"),
    }
    match jail.resolve(Path::new("a\0b")) {
        Err(e @ JailError::BadPath(_)) => {
            assert!(e.to_string().contains("not a usable path"), "{e}")
        }
        other => panic!("{other:?}"),
    }
    assert!(!jail.contains(Path::new("../x")));
}

#[test]
fn the_jail_accepts_the_root_itself_and_missing_tails_inside() {
    let (_dir, jail) = jail();
    assert_eq!(jail.resolve(Path::new("")).unwrap(), jail.root());
    assert_eq!(jail.resolve(Path::new(".")).unwrap(), jail.root());
    let deep = jail.resolve(Path::new("src/new/deeper/file.rs")).unwrap();
    assert_eq!(
        deep,
        jail.root()
            .join("src")
            .join("new")
            .join("deeper")
            .join("file.rs")
    );
    // A missing name under an existing file still lands inside the root:
    // the jail is lexical below the deepest existing ancestor.
    assert!(jail.contains(Path::new("src/a.rs/child")));
    let abs = jail.root().join("src").join("a.rs");
    assert_eq!(jail.resolve(&abs).unwrap(), abs);
    let clone = jail.clone();
    assert_eq!(clone, jail);
}

#[test]
fn climbing_above_the_filesystem_top_is_outside() {
    let (_dir, jail) = jail();
    let mut up = jail.root().to_path_buf();
    for _ in 0..64 {
        up.push("..");
    }
    up.push("etc");
    assert!(matches!(jail.resolve(&up), Err(JailError::Outside(_))));
}

// ---- vault: every VaultError code ----

fn name(n: &str) -> SecretName {
    SecretName::new(n).unwrap()
}

fn starts_with_code(e: &VaultError, code: &str) {
    let msg = e.to_string();
    assert!(msg.starts_with(&format!("{code}: ")), "{msg}");
}

#[derive(Default)]
struct Recorder(Vec<String>);

impl SecretSink for Recorder {
    fn put_secret(&mut self, key: &str, value: &str) {
        self.0.push(format!("{key}={}", value.len()));
    }
}

#[test]
fn vault_name_key_and_missing_errors_carry_their_codes() {
    let long = "x".repeat(65);
    for bad in ["", "a b", "a/b", "ü", long.as_str()] {
        let e = SecretName::new(bad).unwrap_err();
        starts_with_code(&e, "h7/vault_bad_name");
    }
    assert_eq!(name(&"x".repeat(64)).as_str().len(), 64);
    assert_eq!(name("A.b-c_9").to_string(), "A.b-c_9");

    let mut v = Vault::new();
    v.insert(name("TOKEN"), SecretValue::new("s3cret".into()));
    let mut sink = Recorder::default();
    for key in ["", "A=B", "A\0B"] {
        let e = v.inject(&[(key, &name("TOKEN"))], &mut sink).unwrap_err();
        starts_with_code(&e, "h7/vault_bad_env_key");
    }
    let e = v
        .inject(&[("OK", &name("TOKEN")), ("X", &name("GONE"))], &mut sink)
        .unwrap_err();
    starts_with_code(&e, "h7/vault_missing");
    assert_eq!(e, VaultError::Missing("GONE".into()));
    assert!(sink.0.is_empty(), "all or nothing");
    v.inject(&[("OK", &name("TOKEN"))], &mut sink).unwrap();
    assert_eq!(sink.0, ["OK=6"]);
    assert!(v.remove(&name("TOKEN")));
    assert!(!v.remove(&name("TOKEN")));
    assert!(!v.contains(&name("TOKEN")));
    assert_eq!(v.names().count(), 0);
    assert!(SecretValue::new(String::new()).is_empty());
    let value = SecretValue::new("abc".into());
    assert!(!value.is_empty());
    assert_eq!(value.len(), 3);
}

fn write_private(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
}

#[test]
fn vault_io_errors_carry_their_code() {
    let dir = tempfile::tempdir().unwrap();
    // A path under a regular file: on Unix the open fails with "not a
    // directory", not "not found" (Windows reports it as not found).
    #[cfg(unix)]
    {
        let file = dir.path().join("plain");
        write_private(&file, b"");
        let e = Vault::load(&file.join("vault.toml")).unwrap_err();
        starts_with_code(&e, "h7/vault_io");
    }
    // A folder is not a vault.
    let e = Vault::load(dir.path()).unwrap_err();
    starts_with_code(&e, "h7/vault_io");
    // Over the size cap.
    let big = dir.path().join("big.toml");
    write_private(&big, &vec![b'#'; MAX_VAULT_BYTES + 1]);
    let e = Vault::load(&big).unwrap_err();
    starts_with_code(&e, "h7/vault_io");
    assert!(e.to_string().contains("larger than"), "{e}");
}

#[test]
fn vault_parse_errors_carry_their_code_and_never_echo_values() {
    let dir = tempfile::tempdir().unwrap();
    let cases: [(&str, &[u8]); 5] = [
        ("utf8", b"[secrets]\nA = \"\xff\xfe\"\n"),
        ("toml", b"[secrets]\nA = \"hunter2\"\nB = = hunter2\n"),
        ("table", b"secrets = \"hunter2\"\n"),
        ("value", b"[secrets]\nA = 42\n"),
        ("name", b"[secrets]\n\"bad name\" = \"hunter2\"\n"),
    ];
    for (label, bytes) in cases {
        let path = dir.path().join(format!("{label}.toml"));
        write_private(&path, bytes);
        let e = Vault::load(&path).unwrap_err();
        starts_with_code(&e, "h7/vault_parse");
        assert!(!e.to_string().contains("hunter2"), "{label}: {e}");
    }
    let path = dir.path().join("toml.toml");
    let e = Vault::load(&path).unwrap_err();
    assert!(e.to_string().contains("line 3"), "{e}");
}

#[test]
fn a_vault_with_no_secrets_table_is_empty() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.toml");
    write_private(&path, b"[other]\nA = \"b\"\n");
    let v = Vault::load(&path).unwrap();
    assert_eq!(v.names().count(), 0);
    assert_eq!(format!("{v:?}"), "Vault { names: [] }");
}

#[cfg(unix)]
#[test]
fn a_too_open_vault_carries_its_code() {
    use std::os::unix::fs::PermissionsExt;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("vault.toml");
    std::fs::write(&path, b"[secrets]\nA = \"b\"\n").unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o640)).unwrap();
    let e = Vault::load(&path).unwrap_err();
    starts_with_code(&e, "h7/vault_too_open");
    assert!(e.to_string().contains("chmod 600"), "{e}");
}

// ---- action, taint, cache: the vocabulary Task 11 checks against ----

#[test]
fn every_actor_kind_is_distinct_and_hashable() {
    let kinds = [
        ActorKind::Client,
        ActorKind::Thread,
        ActorKind::Agent,
        ActorKind::Plugin,
        ActorKind::Service,
        ActorKind::Node,
        ActorKind::Other,
    ];
    let set: std::collections::HashSet<ActorKind> = kinds.iter().copied().collect();
    assert_eq!(set.len(), kinds.len());
    assert_eq!(format!("{:?}", ActorKind::Plugin), "Plugin");
}

#[test]
fn every_action_shape_compares_by_value() {
    let read = PathAccess::read("src/a.rs");
    let write = PathAccess::write("src/a.rs");
    assert!(!read.write && write.write);
    assert_eq!(read.path, write.path);
    assert_ne!(read, write);
    let tool = |paths: Paths, web: bool| Action::Tool {
        name: "Edit".into(),
        paths,
        web,
    };
    let listed = tool(Paths::Listed(vec![read.clone(), write.clone()]), false);
    assert_eq!(listed.clone(), listed);
    assert_ne!(listed, tool(Paths::Listed(vec![read]), false));
    assert_ne!(tool(Paths::None, false), tool(Paths::None, true));
    assert_ne!(tool(Paths::Unknown, false), tool(Paths::None, false));
    assert_ne!(Action::Call, Action::Spawn);
    assert!(format!("{:?}", Action::Spawn).contains("Spawn"));
    assert!(matches!(
        tool(Paths::Unknown, true),
        Action::Tool {
            paths: Paths::Unknown,
            web: true,
            ..
        }
    ));
}

#[test]
fn taint_contains_every_subset_and_nothing_else() {
    let all = [
        Taint::WEB,
        Taint::OUTSIDE_WORKSPACE,
        Taint::OTHER_AGENT,
        Taint::PLUGIN,
    ];
    for mask in 0u32..16 {
        let t = all
            .iter()
            .enumerate()
            .filter(|(i, _)| mask & (1 << i) != 0)
            .fold(Taint::NONE, |acc, (_, b)| acc | *b);
        assert_eq!(t.bits(), mask);
        assert_eq!(t.is_clean(), mask == 0);
        assert!(t.contains(Taint::NONE), "every mark holds the empty set");
        for (i, bit) in all.iter().enumerate() {
            assert_eq!(t.contains(*bit), mask & (1 << i) != 0, "{mask} {i}");
        }
    }
    assert_eq!(Taint::default(), Taint::NONE);
    let mut t = Taint(0);
    t |= Taint::OTHER_AGENT;
    t |= Taint::OTHER_AGENT;
    assert_eq!(t, Taint::OTHER_AGENT, "marking twice is idempotent");
    assert!(!Taint::WEB.contains(Taint::WEB | Taint::PLUGIN));
}

#[test]
fn the_sender_cache_retains_and_reports_its_size() {
    let cache: SenderCache<(u8, u8), &str> = SenderCache::new(4, 2);
    assert!(cache.is_empty());
    assert!(cache.insert(&(1, 1), 10, Arc::new("a")));
    assert!(cache.insert(&(1, 2), 10, Arc::new("b")));
    assert!(cache.insert(&(2, 1), 10, Arc::new("c")));
    assert!(!cache.insert(&(2, 1), 10, Arc::new("dup")));
    assert_eq!(cache.len(), 3);
    // Link 1 closes: both of its senders go, link 2 stays.
    cache.retain_senders(|(link, _)| *link != 1);
    assert_eq!(cache.len(), 1);
    assert!(cache.get(&(1, 1), 10).is_none());
    assert_eq!(*cache.get(&(2, 1), 10).unwrap(), "c");
    cache.forget_sender(&(2, 1));
    cache.forget_sender(&(9, 9));
    assert!(cache.is_empty());
}
