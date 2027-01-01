//! Test helpers for service crates (feature `testing`): a real Warden over a
//! temp workspace, grants minted by a test node key, and fakes.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use futures::StreamExt;
use h7_identity::{
    KeyKind, Keypair, Keyring, Level, Limits, Tools, TrustedIssuers, VerifiedGrant, WorkspaceScope,
    mint, verify,
};
use h7_kernel::{Address, Grant, MsgId};
use h7_services_api::rt;
use h7_store::StoreConfig;
use h7_store::store::Store;
use h7_warden::{MemoryBudgets, NullAudit, StaticWorkspaces, Taint, Warden, WardenConfig};

use crate::ctx::{Answered, CallCtx, NoOutbound, Outbound};

pub const WORKSPACE: &str = "ws://you/laptop/proj";

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

fn trusted(issuer: &Keypair) -> TrustedIssuers {
    let mut issuers = TrustedIssuers::new();
    issuers.trust(issuer.public());
    issuers
}

pub struct TestEnv {
    pub dir: tempfile::TempDir,
    pub node: Address,
    pub warden: Arc<Warden>,
    issuer: Keypair,
    issuers: TrustedIssuers,
}

impl Default for TestEnv {
    fn default() -> Self {
        TestEnv::new()
    }
}

impl TestEnv {
    pub fn new() -> TestEnv {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(dir.path().join("proj")).unwrap();
        std::fs::create_dir_all(dir.path().join("home")).unwrap();
        let proj = std::fs::canonicalize(dir.path().join("proj")).unwrap();
        let issuer = Keypair::from_seed(KeyKind::Node, &[7; 32]);
        let mut book = StaticWorkspaces::new();
        book.insert(WORKSPACE.parse().unwrap(), proj);
        let keyring = Keyring::open(&dir.path().join("home")).unwrap();
        let warden = Arc::new(Warden::new(
            trusted(&issuer),
            keyring,
            Arc::new(book),
            Arc::new(MemoryBudgets::new()),
            Arc::new(NullAudit),
            WardenConfig::default(),
        ));
        let issuers = trusted(&issuer);
        TestEnv {
            dir,
            node: Address::new("you", "laptop").unwrap(),
            warden,
            issuer,
            issuers,
        }
    }

    /// The workspace folder (canonical).
    pub fn root(&self) -> PathBuf {
        std::fs::canonicalize(self.dir.path().join("proj")).unwrap()
    }

    /// A throwaway H7_HOME.
    pub fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }

    /// `thread/t1` or `plugin/notes/agent/2` under this node.
    pub fn addr(&self, path: &str) -> Address {
        let parts: Vec<&str> = path.split('/').collect();
        parts.chunks(2).fold(self.node.clone(), |a, pair| {
            a.child(pair[0], pair[1]).unwrap()
        })
    }

    pub fn limits(&self, level: Level, tools: &[&str], read_only: bool) -> Limits {
        Limits {
            owner: "you".into(),
            tools: if tools == ["*"] {
                Tools::All
            } else {
                Tools::only(tools.iter().copied())
            },
            workspace: Some(WorkspaceScope::new(WORKSPACE, "", read_only).unwrap()),
            token_budget: None,
            wall_budget_ms: None,
            concurrency: None,
            isolation: level,
            expires_at: now_secs() + 3600,
        }
    }

    pub fn verified(&self, limits: &Limits) -> Arc<VerifiedGrant> {
        let token = mint(&self.issuer, limits).unwrap();
        Arc::new(verify(token.as_bytes(), &self.issuers, now_secs()).unwrap())
    }

    pub fn grant(&self, limits: &Limits) -> Grant {
        Grant::Token(Bytes::from(
            mint(&self.issuer, limits).unwrap().into_bytes(),
        ))
    }

    pub fn ctx(&self, caller: &str, limits: Limits) -> CallCtx {
        self.ctx_out(caller, limits, Arc::new(NoOutbound))
    }

    pub fn ctx_out(&self, caller: &str, limits: Limits, out: Arc<dyn Outbound>) -> CallCtx {
        let grant = self.verified(&limits);
        let runs_as = Warden::runs_as(&grant).unwrap();
        let service = self.node.child("svc", "test").unwrap();
        CallCtx::new(
            self.addr(caller),
            service,
            grant,
            runs_as,
            MsgId::generate(),
            now_secs() * 1000,
            Arc::clone(&self.warden),
            out,
        )
    }

    pub fn i0(&self, tools: &[&str]) -> CallCtx {
        self.ctx("thread/t1", self.limits(Level::I0, tools, false))
    }

    pub fn i1(&self, tools: &[&str]) -> CallCtx {
        self.ctx("thread/t1", self.limits(Level::I1, tools, false))
    }

    pub fn store(&self) -> Arc<Store> {
        Arc::new(Store::open(StoreConfig::new(self.home())).unwrap())
    }
}

type Answer = dyn Fn(&Address, &str, &[u8]) -> Result<Vec<u8>, rt::ServiceError> + Send + Sync;

pub struct FakeOutbound {
    calls: Mutex<Vec<(Address, String, Vec<u8>)>>,
    answer: Box<Answer>,
    taint: Taint,
}

impl FakeOutbound {
    pub fn answering(
        f: impl Fn(&Address, &str, &[u8]) -> Result<Vec<u8>, rt::ServiceError> + Send + Sync + 'static,
    ) -> Arc<FakeOutbound> {
        FakeOutbound::answering_tainted(Taint::NONE, f)
    }

    /// Every answer carries `taint`, as a callee that read the web would.
    pub fn answering_tainted(
        taint: Taint,
        f: impl Fn(&Address, &str, &[u8]) -> Result<Vec<u8>, rt::ServiceError> + Send + Sync + 'static,
    ) -> Arc<FakeOutbound> {
        Arc::new(FakeOutbound {
            calls: Mutex::new(Vec::new()),
            answer: Box::new(f),
            taint,
        })
    }

    pub fn calls(&self) -> Vec<(Address, String, Vec<u8>)> {
        self.calls.lock().unwrap().clone()
    }
}

impl Outbound for FakeOutbound {
    fn call<'a>(
        &'a self,
        to: Address,
        method: &'a str,
        args: Vec<u8>,
        _cause: Option<MsgId>,
    ) -> rt::BoxFuture<'a, Answered> {
        let result = (self.answer)(&to, method, &args);
        self.calls
            .lock()
            .unwrap()
            .push((to, method.to_owned(), args));
        let taint = self.taint;
        Box::pin(async move { Answered { result, taint } })
    }
}

pub async fn unary(
    d: Result<rt::Dispatched<'_>, rt::ServiceError>,
) -> Result<Vec<u8>, rt::ServiceError> {
    match d? {
        rt::Dispatched::Unary(answer) => answer.await,
        _ => panic!("not a unary call"),
    }
}

pub async fn collect(
    d: Result<rt::Dispatched<'_>, rt::ServiceError>,
) -> Result<Vec<Vec<u8>>, rt::ServiceError> {
    match d? {
        rt::Dispatched::Stream(mut items) => {
            let mut out = Vec::new();
            while let Some(item) = items.next().await {
                out.push(item?);
            }
            Ok(out)
        }
        _ => panic!("not a stream call"),
    }
}
