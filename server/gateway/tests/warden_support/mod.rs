//! A real Warden over a throwaway home, for gateway tests.
#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use h7_gateway::grants::{ClientGrants, client_limits};
use h7_identity::{KeyKind, Keypair, Keyring, Tools, TrustedIssuers};
use h7_kernel::Address;
use h7_warden::{MemoryBudgets, NullAudit, StaticWorkspaces, Warden, WardenConfig};

pub const NOW_MS: u64 = 1_700_000_000_000;
pub const OWNER: &str = "you";
pub const GATEWAY: &str = "h7://you/laptop/gateway/main";
pub const CLIENT: &str = "h7://you/laptop/client/tui-1";

pub struct W {
    pub warden: Arc<Warden>,
    pub node_key: Arc<Keypair>,
    pub home: tempfile::TempDir,
}

pub fn warden() -> W {
    let home = tempfile::tempdir().unwrap();
    let node_key = Arc::new(Keypair::from_seed(KeyKind::Node, &[7; 32]));
    let keyring = Keyring::open(home.path()).unwrap();
    let warden = Warden::new(
        issuers(&node_key),
        keyring,
        Arc::new(StaticWorkspaces::new()),
        Arc::new(MemoryBudgets::new()),
        Arc::new(NullAudit),
        WardenConfig::default(),
    );
    W {
        warden: Arc::new(warden),
        node_key,
        home,
    }
}

/// The issuers the fixture's Warden trusts: the node key only.
pub fn issuers(node_key: &Keypair) -> TrustedIssuers {
    let mut issuers = TrustedIssuers::new();
    issuers.trust(node_key.public());
    issuers
}

pub fn grants(w: &W, tools: Tools) -> ClientGrants {
    ClientGrants::new(
        w.node_key.clone(),
        client_limits(OWNER, tools),
        Duration::from_secs(24 * 3600),
    )
}

pub fn a(s: &str) -> Address {
    s.parse().unwrap()
}
