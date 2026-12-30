#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use bytes::Bytes;
use h7_identity::{
    GrantToken, KeyKind, Keypair, Keyring, Level, Limits, Tools, TrustedIssuers, WorkspaceScope,
    attenuate, mint,
};
use h7_kernel::{Address, Grant, Kind, MsgId, taint};
use h7_warden::{
    Action, ActorKind, Admitted, Decision, GrantSeen, MemoryAudit, MemoryBudgets, Origin,
    PathAccess, Paths, Refusal, Request, StaticWorkspaces, Taint, Warden, WardenConfig,
    budget_chain,
};

const HANDLE: &str = "ws://you/laptop/h7";
const NOW_MS: u64 = 500_000;
const THREAD: &str = "h7://you/laptop/thread/1";
const FILES: &str = "h7://you/laptop/svc/files";

struct Fx {
    warden: Warden,
    audit: Arc<MemoryAudit>,
    issuer: Keypair,
    issuers: TrustedIssuers,
    peer: Keypair,
    dir: tempfile::TempDir,
}

fn keyring_with_peer(f_dir: &std::path::Path, peer: &Keypair) -> Keyring {
    let mut keyring = Keyring::open(&f_dir.join("home")).unwrap();
    keyring.add(peer.public(), KeyKind::Node, "desk").unwrap();
    keyring
}

fn fx() -> Fx {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join("ws/src")).unwrap();
    std::fs::write(dir.path().join("ws/src/main.rs"), "fn main() {}").unwrap();
    std::fs::write(dir.path().join("outside.txt"), "x").unwrap();
    let issuer = Keypair::from_seed(KeyKind::Node, &[1; 32]);
    let peer = Keypair::from_seed(KeyKind::Node, &[2; 32]);
    let mut issuers = TrustedIssuers::new();
    issuers.trust(issuer.public());
    let keyring = keyring_with_peer(dir.path(), &peer);
    let mut workspaces = StaticWorkspaces::new();
    workspaces.insert(HANDLE.parse().unwrap(), dir.path().join("ws"));
    let audit = Arc::new(MemoryAudit::new(64));
    let warden = Warden::new(
        issuers.clone(),
        keyring,
        Arc::new(workspaces),
        Arc::new(MemoryBudgets::new()),
        audit.clone(),
        WardenConfig::default(),
    );
    Fx {
        warden,
        audit,
        issuer,
        issuers,
        peer,
        dir,
    }
}

fn limits(tools: Tools, isolation: Level, read_only: bool) -> Limits {
    Limits {
        owner: "you".into(),
        tools,
        workspace: Some(WorkspaceScope::new(HANDLE, "", read_only).unwrap()),
        token_budget: None,
        wall_budget_ms: None,
        concurrency: None,
        isolation,
        expires_at: 1_000,
    }
}

fn token(f: &Fx, l: &Limits) -> Grant {
    let t: GrantToken = mint(&f.issuer, l).unwrap();
    Grant::Token(Bytes::from(t.into_bytes()))
}

fn reference(g: &Grant) -> Grant {
    match g {
        Grant::Token(b) => Grant::Ref(h7_identity::grant_ref(b)),
        _ => panic!("not a token"),
    }
}

fn addr(s: &str) -> Address {
    s.parse().unwrap()
}

#[allow(clippy::too_many_arguments)]
fn check_full(
    f: &Fx,
    id: MsgId,
    origin: Origin,
    from: &str,
    to: &str,
    grant: &Grant,
    action: &Action,
    now_ms: u64,
) -> Result<Admitted, Refusal> {
    let (from, to) = (addr(from), addr(to));
    // A spawn reaches the Warden as a `call` too; only the action differs.
    let req = Request {
        kind: Kind::Call,
        msg_id: id,
        from: &from,
        to: &to,
        origin,
        grant,
        action,
    };
    f.warden.check(&req, now_ms)
}

fn check(
    f: &Fx,
    from: &str,
    to: &str,
    grant: &Grant,
    action: &Action,
    now_ms: u64,
) -> Result<Admitted, Refusal> {
    check_full(
        f,
        MsgId::generate(),
        Origin::Local,
        from,
        to,
        grant,
        action,
        now_ms,
    )
}

fn tool(name: &str, paths: Vec<PathAccess>) -> Action {
    Action::Tool {
        name: name.into(),
        paths: Paths::Listed(paths),
        web: false,
    }
}

#[test]
fn actor_kinds_come_from_addresses() {
    let kind = |s: &str| ActorKind::of(&addr(s));
    assert_eq!(kind("h7://you/laptop"), ActorKind::Node);
    assert_eq!(kind("h7://you/laptop/thread/42"), ActorKind::Thread);
    assert_eq!(kind("h7://you/laptop/thread/42/agent/7"), ActorKind::Agent);
    assert_eq!(kind("h7://you/laptop/plugin/manager"), ActorKind::Plugin);
    assert_eq!(kind("h7://you/laptop/svc/files"), ActorKind::Service);
    assert_eq!(kind("h7://you/laptop/client/tui-1"), ActorKind::Client);
    assert_eq!(kind("h7://you/laptop/placement/main"), ActorKind::Other);
}

#[test]
fn taint_bits_are_the_kernels_frozen_values() {
    assert_eq!(Taint::WEB.bits(), taint::WEB);
    assert_eq!(Taint::OUTSIDE_WORKSPACE.bits(), taint::OUTSIDE_WORKSPACE);
    assert_eq!(Taint::OTHER_AGENT.bits(), taint::OTHER_AGENT);
    assert_eq!(Taint::PLUGIN.bits(), taint::PLUGIN);
    assert_eq!(Taint::NONE.bits(), taint::CLEAN);
}

#[test]
fn no_grant_is_refused_and_audited() {
    let f = fx();
    let id = MsgId::generate();
    let err = check_full(
        &f,
        id,
        Origin::Local,
        THREAD,
        FILES,
        &Grant::None,
        &Action::Call,
        NOW_MS,
    )
    .unwrap_err();
    assert_eq!(err, Refusal::GrantMissing);
    let last = f.audit.last().unwrap();
    assert_eq!(
        last.decision,
        Decision::Refused {
            code: "h7/grant_missing"
        }
    );
    assert_eq!(last.grant, GrantSeen::None);
    assert_eq!(last.msg_id, id.to_bytes());
    assert_eq!(last.kind, "call");
}

#[test]
fn a_token_then_its_reference_are_admitted_for_that_sender_only() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I0, false));
    check(&f, THREAD, FILES, &g, &Action::Call, NOW_MS).unwrap();
    let last = f.audit.last().unwrap();
    assert_eq!(last.decision, Decision::Admitted);
    assert_eq!(last.grant, GrantSeen::Token);
    assert_eq!(last.issuer, Some(f.issuer.fingerprint().to_string()));
    let r = reference(&g);
    check(&f, THREAD, FILES, &r, &Action::Call, NOW_MS).unwrap();
    assert_eq!(f.audit.last().unwrap().grant, GrantSeen::Ref);
    assert_eq!(
        check(
            &f,
            "h7://you/laptop/thread/2",
            FILES,
            &r,
            &Action::Call,
            NOW_MS
        )
        .unwrap_err(),
        Refusal::GrantUnknownRef
    );
}

#[test]
fn a_reference_works_only_on_its_link_and_remote_senders_are_bound_to_it() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I0, false));
    let r = reference(&g);
    let link1 = Origin::Remote {
        link: 1,
        peer: f.peer.public(),
    };
    let link2 = Origin::Remote {
        link: 2,
        peer: f.peer.public(),
    };
    let from = "h7://you/desk/thread/9";
    let id = MsgId::generate;
    check_full(&f, id(), link1, from, FILES, &g, &Action::Call, NOW_MS).unwrap();
    check_full(&f, id(), link1, from, FILES, &r, &Action::Call, NOW_MS).unwrap();
    assert_eq!(
        check_full(&f, id(), link2, from, FILES, &r, &Action::Call, NOW_MS).unwrap_err(),
        Refusal::GrantUnknownRef
    );
    f.warden.link_closed(1);
    assert_eq!(
        check_full(&f, id(), link1, from, FILES, &r, &Action::Call, NOW_MS).unwrap_err(),
        Refusal::GrantUnknownRef
    );
    let spoof = check_full(&f, id(), link1, THREAD, FILES, &g, &Action::Call, NOW_MS).unwrap_err();
    assert_eq!(
        spoof,
        Refusal::GrantSenderMismatch("laptop".into()),
        "the desk link cannot speak for laptop"
    );
    let stranger = Origin::Remote {
        link: 3,
        peer: Keypair::from_seed(KeyKind::Node, &[3; 32]).public(),
    };
    assert!(matches!(
        check_full(&f, id(), stranger, from, FILES, &g, &Action::Call, NOW_MS),
        Err(Refusal::GrantSenderMismatch(_))
    ));
}

#[test]
fn an_untrusted_or_broken_grant_is_refused() {
    let f = fx();
    let stranger = Keypair::from_seed(KeyKind::Node, &[9; 32]);
    let t = mint(&stranger, &limits(Tools::All, Level::I0, false)).unwrap();
    let g = Grant::Token(Bytes::from(t.into_bytes()));
    assert_eq!(
        check(&f, THREAD, FILES, &g, &Action::Call, NOW_MS).unwrap_err(),
        Refusal::GrantUntrusted
    );
    let junk = Grant::Token(Bytes::from(vec![1u8; 100]));
    assert!(matches!(
        check(&f, THREAD, FILES, &junk, &Action::Call, NOW_MS),
        Err(Refusal::GrantInvalid(_))
    ));
}

#[test]
fn expiry_is_checked_on_every_envelope() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I0, false));
    check(&f, THREAD, FILES, &g, &Action::Call, NOW_MS).unwrap();
    let late = 1_001_000;
    assert_eq!(
        check(&f, THREAD, FILES, &g, &Action::Call, late).unwrap_err(),
        Refusal::GrantExpired
    );
    assert_eq!(
        check(&f, THREAD, FILES, &reference(&g), &Action::Call, late).unwrap_err(),
        Refusal::GrantExpired
    );
}

#[test]
fn a_grant_only_admits_envelopes_to_its_owner() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I0, false));
    let err = check(
        &f,
        THREAD,
        "h7://mallory/laptop/svc/files",
        &g,
        &Action::Call,
        NOW_MS,
    )
    .unwrap_err();
    assert_eq!(err, Refusal::GrantOwnerMismatch("you".into()));
}

#[test]
fn tools_outside_the_grant_are_refused_even_at_i0() {
    let f = fx();
    let g = token(&f, &limits(Tools::only(["Read"]), Level::I0, false));
    assert_eq!(
        check(&f, THREAD, FILES, &g, &tool("Bash", vec![]), NOW_MS).unwrap_err(),
        Refusal::ToolNotGranted("Bash".into())
    );
    check(&f, THREAD, FILES, &g, &tool("Read", vec![]), NOW_MS).unwrap();
}

#[test]
fn unlisted_paths_are_refused_at_i1_and_allowed_at_i0() {
    let f = fx();
    let shell = Action::Tool {
        name: "Bash".into(),
        paths: Paths::Unknown,
        web: false,
    };
    let i1 = token(&f, &limits(Tools::All, Level::I1, false));
    assert_eq!(
        check(&f, THREAD, FILES, &i1, &shell, NOW_MS).unwrap_err(),
        Refusal::ToolPathsUnknown("Bash".into())
    );
    let pathless = Action::Tool {
        name: "WebSearch".into(),
        paths: Paths::None,
        web: true,
    };
    check(&f, THREAD, FILES, &i1, &pathless, NOW_MS).unwrap();
    let i0 = token(&f, &limits(Tools::All, Level::I0, false));
    check(&f, THREAD, FILES, &i0, &shell, NOW_MS).unwrap();
}

#[test]
fn i1_jails_paths_to_the_workspace() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I1, false));
    let read = tool("Read", vec![PathAccess::read("src/main.rs")]);
    let ok = check(&f, THREAD, FILES, &g, &read, NOW_MS).unwrap();
    assert!(ok.paths[0].ends_with("src/main.rs"));
    assert_eq!(ok.isolation.runs_as, Level::I1);
    assert!(ok.taint.is_clean());
    for bad in [
        PathAccess::read("../outside.txt"),
        PathAccess::read(f.dir.path().join("outside.txt")),
    ] {
        let action = tool("Read", vec![bad]);
        assert!(matches!(
            check(&f, THREAD, FILES, &g, &action, NOW_MS),
            Err(Refusal::PathOutsideWorkspace(_))
        ));
    }
}

#[test]
fn read_only_refuses_writes() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I1, true));
    let write = tool("Write", vec![PathAccess::write("src/new.rs")]);
    assert!(matches!(
        check(&f, THREAD, FILES, &g, &write, NOW_MS),
        Err(Refusal::ReadOnly(_))
    ));
    let read = tool("Read", vec![PathAccess::read("src/main.rs")]);
    check(&f, THREAD, FILES, &g, &read, NOW_MS).unwrap();
}

#[test]
fn i1_without_a_known_workspace_refuses_paths() {
    let f = fx();
    let mut none = limits(Tools::All, Level::I1, false);
    none.workspace = None;
    let g = token(&f, &none);
    let read = tool("Read", vec![PathAccess::read("src/main.rs")]);
    assert_eq!(
        check(&f, THREAD, FILES, &g, &read, NOW_MS).unwrap_err(),
        Refusal::NoWorkspace
    );
    check(&f, THREAD, FILES, &g, &Action::Call, NOW_MS).unwrap();
    let mut elsewhere = limits(Tools::All, Level::I1, false);
    elsewhere.workspace = Some(WorkspaceScope::new("ws://you/laptop/other", "", false).unwrap());
    let g = token(&f, &elsewhere);
    assert!(matches!(
        check(&f, THREAD, FILES, &g, &read, NOW_MS),
        Err(Refusal::WorkspaceUnknown(_))
    ));
}

#[test]
fn i0_allows_outside_paths_but_marks_them() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I0, false));
    let outside = f.dir.path().join("outside.txt");
    let read = tool("Read", vec![PathAccess::read(&outside)]);
    let ok = check(&f, THREAD, FILES, &g, &read, NOW_MS).unwrap();
    assert!(ok.taint.contains(Taint::OUTSIDE_WORKSPACE));
    assert_eq!(ok.paths, vec![outside]);
    assert_eq!(ok.isolation.runs_as, Level::I0);
    assert!(
        f.audit
            .last()
            .unwrap()
            .taint
            .contains(Taint::OUTSIDE_WORKSPACE)
    );
}

#[test]
fn i2_runs_as_i1_and_i3_is_refused() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I2, false));
    let outside = tool("Read", vec![PathAccess::read("../outside.txt")]);
    assert!(matches!(
        check(&f, THREAD, FILES, &g, &outside, NOW_MS),
        Err(Refusal::PathOutsideWorkspace(_))
    ));
    let ok = check(&f, THREAD, FILES, &g, &Action::Call, NOW_MS).unwrap();
    assert_eq!(ok.isolation.runs_as, Level::I1);
    assert!(ok.isolation.fell_back());
    for level in [Level::I3, Level::I4] {
        let g = token(&f, &limits(Tools::All, level, false));
        assert_eq!(
            check(&f, THREAD, FILES, &g, &Action::Call, NOW_MS).unwrap_err(),
            Refusal::IsolationUnavailable(level.to_string())
        );
    }
}

#[test]
fn the_audit_entry_says_when_i2_ran_as_i1() {
    let f = fx();
    let i2 = token(&f, &limits(Tools::All, Level::I2, false));
    check(&f, THREAD, FILES, &i2, &Action::Call, NOW_MS).unwrap();
    let e = f.audit.last().unwrap();
    assert_eq!(e.decision, Decision::Admitted);
    assert!(e.isolation.unwrap().fell_back());
    assert_eq!(e.isolation_label(), "I2 as I1");
    let i1 = token(&f, &limits(Tools::All, Level::I1, false));
    check(&f, THREAD, FILES, &i1, &Action::Call, NOW_MS).unwrap();
    assert_eq!(f.audit.last().unwrap().isolation_label(), "I1");
    let i3 = token(&f, &limits(Tools::All, Level::I3, false));
    check(&f, THREAD, FILES, &i3, &Action::Call, NOW_MS).unwrap_err();
    let refused = f.audit.last().unwrap();
    assert_eq!(refused.isolation, None, "a refusal ran at no level");
    assert_eq!(refused.isolation_label(), "");
}

#[test]
fn taint_marks_plugins_web_and_other_agents() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I0, false));
    let plugin = "h7://you/laptop/plugin/manager";
    let t = check(&f, plugin, FILES, &g, &Action::Call, NOW_MS)
        .unwrap()
        .taint;
    assert!(t.contains(Taint::PLUGIN));
    let web = Action::Tool {
        name: "WebFetch".into(),
        paths: Paths::None,
        web: true,
    };
    let t = check(&f, THREAD, FILES, &g, &web, NOW_MS).unwrap().taint;
    assert!(t.contains(Taint::WEB));
    let agent = "h7://you/laptop/thread/1/agent/7";
    let t = check(&f, agent, THREAD, &g, &Action::Call, NOW_MS)
        .unwrap()
        .taint;
    assert!(t.contains(Taint::OTHER_AGENT));
    let t = check(&f, THREAD, FILES, &g, &Action::Call, NOW_MS)
        .unwrap()
        .taint;
    assert!(t.is_clean());
}

#[test]
fn token_budgets_run_out() {
    let f = fx();
    let mut l = limits(Tools::All, Level::I0, false);
    l.token_budget = Some(100);
    let g = token(&f, &l);
    let ok = check(&f, THREAD, FILES, &g, &Action::Call, NOW_MS).unwrap();
    f.warden.record_tokens(&ok.grant, 100);
    assert_eq!(
        check(&f, THREAD, FILES, &g, &Action::Call, NOW_MS).unwrap_err(),
        Refusal::TokenBudget
    );
}

#[test]
fn spawns_respect_concurrency() {
    let f = fx();
    let mut l = limits(Tools::All, Level::I0, false);
    l.concurrency = Some(1);
    let g = token(&f, &l);
    let ok = check(&f, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
    assert_eq!(
        check(&f, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap_err(),
        Refusal::Concurrency(1)
    );
    f.warden.child_done(&ok.grant);
    check(&f, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
}

#[test]
fn a_retried_spawn_takes_one_slot_and_release_gives_it_back() {
    let f = fx();
    let mut l = limits(Tools::All, Level::I0, false);
    l.concurrency = Some(1);
    let g = token(&f, &l);
    let id = MsgId::generate();
    let local = Origin::Local;
    let first = check_full(&f, id, local, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
    let retry = check_full(&f, id, local, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
    assert_eq!(retry.msg_id, first.msg_id);
    assert!(
        Arc::ptr_eq(&retry.grant, &first.grant),
        "the retry gets the first admission back"
    );
    assert_eq!(
        f.audit.last().unwrap().issuer,
        Some(f.issuer.fingerprint().to_string()),
        "a replayed spawn is audited with its issuer"
    );
    assert_eq!(
        check(&f, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap_err(),
        Refusal::Concurrency(1)
    );
    f.warden.release(&first);
    check(&f, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
}

#[test]
fn an_attenuated_child_grant_is_narrower() {
    let f = fx();
    let parent = mint(&f.issuer, &limits(Tools::All, Level::I0, false)).unwrap();
    let child_limits = limits(Tools::only(["Read"]), Level::I1, false);
    let child = attenuate(&parent, &f.issuers, &child_limits, NOW_MS / 1000).unwrap();
    let g = Grant::Token(Bytes::from(child.into_bytes()));
    let agent = "h7://you/laptop/thread/1/agent/7";
    assert_eq!(
        check(&f, agent, FILES, &g, &tool("Bash", vec![]), NOW_MS).unwrap_err(),
        Refusal::ToolNotGranted("Bash".into())
    );
    let ok = check(&f, agent, FILES, &g, &tool("Read", vec![]), NOW_MS).unwrap();
    assert_eq!(budget_chain(&ok.grant).len(), 2);
    assert_eq!(ok.isolation.runs_as, Level::I1);
}

// Hardening beyond the plan's tests.

#[test]
fn a_spawn_id_replayed_by_another_sender_is_checked_afresh() {
    let f = fx();
    let mut l = limits(Tools::All, Level::I0, false);
    l.concurrency = Some(1);
    let g = token(&f, &l);
    let id = MsgId::generate();
    let local = Origin::Local;
    check_full(&f, id, local, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
    let other = "h7://you/laptop/thread/2";
    let replay = check_full(
        &f,
        id,
        local,
        other,
        FILES,
        &Grant::None,
        &Action::Spawn,
        NOW_MS,
    );
    assert_eq!(
        replay.unwrap_err(),
        Refusal::GrantMissing,
        "another sender never gets the first sender's admission back"
    );
    let replay = check_full(&f, id, local, other, FILES, &g, &Action::Spawn, NOW_MS);
    assert_eq!(replay.unwrap_err(), Refusal::Concurrency(1));
}

#[test]
fn set_trust_drops_cached_grants() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I0, false));
    check(&f, THREAD, FILES, &g, &Action::Call, NOW_MS).unwrap();
    let keyring = keyring_with_peer(f.dir.path(), &f.peer);
    f.warden.set_trust(TrustedIssuers::new(), keyring);
    assert_eq!(
        check(&f, THREAD, FILES, &reference(&g), &Action::Call, NOW_MS).unwrap_err(),
        Refusal::GrantUnknownRef
    );
    assert_eq!(
        check(&f, THREAD, FILES, &g, &Action::Call, NOW_MS).unwrap_err(),
        Refusal::GrantUntrusted
    );
}

#[test]
fn the_warden_is_send_and_sync() {
    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<Warden>();
}

#[test]
fn a_spawn_id_replayed_to_another_owner_is_checked_afresh() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I0, false));
    let id = MsgId::generate();
    let local = Origin::Local;
    check_full(&f, id, local, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
    let mallory = "h7://mallory/laptop/svc/files";
    let replay = check_full(&f, id, local, THREAD, mallory, &g, &Action::Spawn, NOW_MS);
    assert_eq!(
        replay.unwrap_err(),
        Refusal::GrantOwnerMismatch("you".into()),
        "a remembered spawn is only returned for the same target"
    );
}

#[test]
fn a_remembered_spawn_is_refused_once_its_grant_expires() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I0, false));
    let id = MsgId::generate();
    let local = Origin::Local;
    check_full(&f, id, local, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
    let late = 1_001_000;
    assert_eq!(
        check_full(&f, id, local, THREAD, FILES, &g, &Action::Spawn, late).unwrap_err(),
        Refusal::GrantExpired
    );
}

#[test]
fn set_trust_forgets_remembered_spawns() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I0, false));
    let id = MsgId::generate();
    let local = Origin::Local;
    check_full(&f, id, local, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
    let keyring = keyring_with_peer(f.dir.path(), &f.peer);
    f.warden.set_trust(TrustedIssuers::new(), keyring);
    assert_eq!(
        check_full(&f, id, local, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap_err(),
        Refusal::GrantUntrusted,
        "a revoked issuer's spawn cannot be replayed from memory"
    );
}

#[test]
fn a_spawn_resent_on_a_new_link_takes_one_slot() {
    let f = fx();
    let mut l = limits(Tools::All, Level::I0, false);
    l.concurrency = Some(1);
    let g = token(&f, &l);
    let link = |link| Origin::Remote {
        link,
        peer: f.peer.public(),
    };
    let from = "h7://you/desk/thread/9";
    let id = MsgId::generate();
    let first = check_full(&f, id, link(1), from, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
    let resent = check_full(&f, id, link(2), from, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
    assert!(Arc::ptr_eq(&resent.grant, &first.grant));
    let other = MsgId::generate();
    assert_eq!(
        check_full(&f, other, link(2), from, FILES, &g, &Action::Spawn, NOW_MS).unwrap_err(),
        Refusal::Concurrency(1)
    );
}

#[test]
fn concurrent_checks_of_one_spawn_take_one_slot() {
    const THREADS: usize = 8;
    let f = fx();
    let mut l = limits(Tools::All, Level::I0, false);
    l.concurrency = Some(THREADS as u32);
    let g = token(&f, &l);
    let id = MsgId::generate();
    let gate = std::sync::Barrier::new(THREADS);
    let (warden, from, to) = (&f.warden, addr(THREAD), addr(FILES));
    let req = Request {
        kind: Kind::Call,
        msg_id: id,
        from: &from,
        to: &to,
        origin: Origin::Local,
        grant: &g,
        action: &Action::Spawn,
    };
    let admitted: Vec<Admitted> = std::thread::scope(|s| {
        let handles: Vec<_> = (0..THREADS)
            .map(|_| {
                s.spawn(|| {
                    gate.wait();
                    warden.check(&req, NOW_MS).unwrap()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).collect()
    });
    for a in &admitted {
        assert!(Arc::ptr_eq(&a.grant, &admitted[0].grant));
    }
    for _ in 1..THREADS {
        check(&f, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap();
    }
    assert_eq!(
        check(&f, THREAD, FILES, &g, &Action::Spawn, NOW_MS).unwrap_err(),
        Refusal::Concurrency(THREADS as u32)
    );
}

#[test]
fn a_peer_key_removed_by_set_trust_is_refused() {
    let f = fx();
    let g = token(&f, &limits(Tools::All, Level::I0, false));
    let link = Origin::Remote {
        link: 1,
        peer: f.peer.public(),
    };
    let from = "h7://you/desk/thread/9";
    let id = MsgId::generate;
    check_full(&f, id(), link, from, FILES, &g, &Action::Call, NOW_MS).unwrap();
    let empty = Keyring::open(&f.dir.path().join("home2")).unwrap();
    f.warden.set_trust(f.issuers.clone(), empty);
    assert_eq!(
        check_full(&f, id(), link, from, FILES, &g, &Action::Call, NOW_MS).unwrap_err(),
        Refusal::GrantSenderMismatch("desk".into())
    );
}
