//! The node core: its name, its key, the store, the Warden and the kernel
//! configuration. Everything else hangs off these.
//!
//! The node's owner and name come from the OS user and host name at first
//! start and are kept in `<home>/node.toml`, so addresses never change when
//! the host is renamed. Only one server runs per home: the store's home
//! lock is taken first, so a second server fails with `h7/store_locked`
//! before it writes anything.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_errors::{Code, H7Error};
use h7_identity::{IdentityError, KeyKind, KeyStore, Keypair, Keyring, TrustedIssuers};
use h7_kernel::notice::NoticeSink;
use h7_kernel::{Address, Body, KernelConfig, Letter, SpanHook};
use h7_store::store::Store;
use h7_store::{StoreConfig, StoreError};
use h7_warden::{
    AuditEntry, AuditSink, Budgets, Classify, Decision, MemoryBudgets, StaticWorkspaces, Warden,
    WardenConfig, WardenGate, Workspaces,
};
use serde::{Deserialize, Serialize};

use crate::boot::Booted;
use crate::error::ServerError;

/// `<home>/node.toml`: owner and node, fixed at first start.
pub const NAME_FILE: &str = "node.toml";

/// The longest owner or node name. The node name is also the node key's
/// file name and keyring petname, so it follows the identity rule (1 to 64
/// of `a-z 0-9 - _`), which is stricter than an address segment
/// (`h7_kernel::MAX_SEGMENT`).
const NAME_MAX: usize = 64;

/// Names Windows keeps for devices; the identity crate refuses them as key
/// names, so a sanitized name never ends up as one.
const DEVICE_NAMES: [&str; 24] = [
    "con", "prn", "aux", "nul", "com0", "com1", "com2", "com3", "com4", "com5", "com6", "com7",
    "com8", "com9", "lpt0", "lpt1", "lpt2", "lpt3", "lpt4", "lpt5", "lpt6", "lpt7", "lpt8", "lpt9",
];

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeName {
    pub owner: String,
    pub node: String,
}

/// A hand-edited `node.toml` with a name the sanitizer would not make.
#[derive(Debug, thiserror::Error)]
#[error("{field} {value:?} is not 1 to 64 of a-z 0-9 - _")]
pub struct BadNodeName {
    pub field: &'static str,
    pub value: String,
}

/// Lowercase ASCII letters, digits and `_` are kept; every run of other
/// ASCII characters becomes one `-`; anything else is dropped. Trimmed of
/// `-`, cut at [`NAME_MAX`]; `fallback` when nothing is left.
fn segment(raw: Option<&str>, fallback: &str) -> String {
    let mut out = String::new();
    for c in raw.unwrap_or("").chars().flat_map(char::to_lowercase) {
        if c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' {
            out.push(c);
        } else if c.is_ascii() && !out.ends_with('-') {
            out.push('-');
        }
    }
    let trimmed = out.trim_matches('-');
    let cut = trimmed.get(..NAME_MAX).unwrap_or(trimmed).trim_matches('-');
    if cut.is_empty() {
        fallback.to_string()
    } else if DEVICE_NAMES.contains(&cut) {
        format!("{cut}-{fallback}")
    } else {
        cut.to_string()
    }
}

/// The OS host name: `COMPUTERNAME` (Windows), `HOSTNAME`, then on Unix
/// the first line of `/etc/hostname` (most shells do not export `HOSTNAME`).
fn host_name() -> Option<String> {
    let from_env = ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()));
    if from_env.is_some() || !cfg!(unix) {
        return from_env;
    }
    let text = std::fs::read_to_string("/etc/hostname").ok()?;
    text.lines()
        .next()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(str::to_string)
}

fn user_name() -> Option<String> {
    ["USERNAME", "USER"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.trim().is_empty()))
}

impl NodeName {
    /// Sanitized names; `me` and `this` when unknown.
    pub fn from_env(user: Option<&str>, host: Option<&str>) -> NodeName {
        NodeName {
            owner: segment(user, "me"),
            node: segment(host, "this"),
        }
    }

    /// Reads `<home>/node.toml`, or makes it from the OS user and host name.
    pub fn load_or_create(home: &Path) -> Result<NodeName, ServerError> {
        let path = home.join(NAME_FILE);
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                let name: NodeName =
                    toml::from_str(&text).map_err(|e| ServerError::start("node.toml", e))?;
                name.check()?;
                Ok(name)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                let name = NodeName::from_env(user_name().as_deref(), host_name().as_deref());
                let text =
                    toml::to_string(&name).map_err(|e| ServerError::start("node.toml", e))?;
                h7_store::atomic::write(&path, text.as_bytes())
                    .map_err(|e| ServerError::start("node.toml", e))?;
                Ok(name)
            }
            Err(e) => Err(ServerError::start("node.toml", e)),
        }
    }

    /// `h7://<owner>/<node>`.
    pub fn address(&self) -> Result<Address, ServerError> {
        Address::new(&self.owner, &self.node).map_err(|e| ServerError::start("node.toml", e))
    }

    /// Each field must be what the sanitizer makes of it, so a hand-edited
    /// file fails here, naming node.toml, and not later at the node key.
    fn check(&self) -> Result<(), ServerError> {
        for (field, value) in [("owner", &self.owner), ("node", &self.node)] {
            if segment(Some(value), "") != *value {
                return Err(ServerError::start(
                    "node.toml",
                    BadNodeName {
                        field,
                        value: value.clone(),
                    },
                ));
            }
        }
        Ok(())
    }
}

/// What other systems give the Warden.
pub struct Parts {
    pub workspaces: Arc<dyn Workspaces>,
    pub budgets: Arc<dyn Budgets>,
    pub audit: Arc<dyn AuditSink>,
}

impl Default for Parts {
    fn default() -> Parts {
        Parts {
            workspaces: Arc::new(StaticWorkspaces::new()),
            budgets: Arc::new(MemoryBudgets::new()),
            audit: Arc::new(TraceAudit),
        }
    }
}

/// What a system sees when it gives its parts: the store is open and its
/// home lock held.
pub struct PartsCtx<'a> {
    pub home: &'a Path,
    pub name: &'a NodeName,
    pub node: &'a Address,
    pub store: &'a Arc<Store>,
    pub booted: &'a Booted,
}

/// The Warden's audit as `tracing` events at target `h7::audit`, so it
/// lands in server.log: refusals warn, admissions debug. An entry holds no
/// grant bytes, payloads or secrets.
pub struct TraceAudit;

impl AuditSink for TraceAudit {
    fn record(&self, e: AuditEntry) {
        match &e.decision {
            Decision::Refused { code } => tracing::warn!(
                target: "h7::audit",
                code = *code,
                kind = e.kind,
                from = %e.from,
                to = %e.to,
                action = %e.action,
                grant = ?e.grant,
                issuer = e.issuer.as_deref(),
                taint = e.taint.bits(),
                "refused"
            ),
            Decision::Admitted => tracing::debug!(
                target: "h7::audit",
                kind = e.kind,
                from = %e.from,
                to = %e.to,
                action = %e.action,
                grant = ?e.grant,
                issuer = e.issuer.as_deref(),
                taint = e.taint.bits(),
                isolation = %e.isolation_label(),
                "admitted"
            ),
        }
    }
}

pub struct Core {
    pub home: PathBuf,
    pub name: NodeName,
    pub node: Address,
    pub key: Arc<Keypair>,
    pub store: Arc<Store>,
    pub warden: Arc<Warden>,
}

/// A store error with the store's own code and next step (`h7/store_locked`:
/// another server holds this home).
pub fn store_error(e: StoreError) -> ServerError {
    match Code::parse(e.code()) {
        Ok(code) => {
            let (message, next) = (e.to_string(), e.next_step());
            ServerError::Coded(H7Error::new(code, message).with_next(next).with_source(e))
        }
        Err(_) => ServerError::start("the store", e),
    }
}

fn identity_error(e: IdentityError) -> ServerError {
    ServerError::Coded(H7Error::from(e))
}

impl Core {
    /// The store (and its home lock) first, then `node.toml`, the key and
    /// the keyring, then `parts`, then the Warden. Needs a tokio runtime and
    /// blocks (the store may wait up to 2 s for its lock). If `parts` fails,
    /// its error is returned and the store dropped, which frees the lock.
    pub fn open(
        booted: &Booted,
        parts: impl FnOnce(&PartsCtx<'_>, &mut Parts) -> Result<(), ServerError>,
    ) -> Result<Core, ServerError> {
        let home = booted.home.clone();
        let limits = booted.config.limits();
        let cfg = StoreConfig::new(&home).with_sync_window_ms(u64::from(limits.sync_window_ms));
        let store = Arc::new(Store::open(cfg).map_err(store_error)?);
        let name = NodeName::load_or_create(&home)?;
        let node = name.address()?;
        let key = KeyStore::open(&home)
            .load_or_create(KeyKind::Node, &name.node)
            .map_err(identity_error)?;
        let mut ring = Keyring::open(&home).map_err(identity_error)?;
        if !ring.contains(&key.public()) {
            // A node key file deleted by hand leaves its public key in the
            // keyring under the same petname: replace it, so the server
            // starts and the lost key stops being a trusted issuer.
            if let Some(old) = ring.by_petname(KeyKind::Node, &name.node) {
                let old = old.key.fingerprint();
                tracing::warn!(
                    target: "h7::identity",
                    old = %old,
                    new = %key.fingerprint(),
                    "the node key changed; the keyring entry for the old key is replaced"
                );
                ring.remove(&old);
            }
            ring.add(key.public(), KeyKind::Node, &name.node)
                .map_err(identity_error)?;
            ring.save().map_err(identity_error)?;
        }
        let mut given = Parts::default();
        let ctx = PartsCtx {
            home: &home,
            name: &name,
            node: &node,
            store: &store,
            booted,
        };
        parts(&ctx, &mut given)?;
        let mut issuers = TrustedIssuers::new();
        for known in ring.of_kind(KeyKind::Node) {
            issuers.trust(known.key);
        }
        let warden = Warden::new(
            issuers,
            ring,
            given.workspaces,
            given.budgets,
            given.audit,
            WardenConfig::default(),
        );
        Ok(Core {
            home,
            name,
            node,
            key: Arc::new(key),
            store,
            warden: Arc::new(warden),
        })
    }

    /// The kernel's configuration: the store's logs, the Warden as the
    /// gate, coded notices, the mailbox limit and the trace hook.
    pub fn kernel_config(
        &self,
        classify: Arc<dyn Classify<Body>>,
        notices: Arc<dyn NoticeSink>,
        mailbox: usize,
    ) -> KernelConfig {
        let gate = WardenGate::new(self.warden.clone(), classify);
        KernelConfig::new(Arc::new(self.store.logs().clone()), Arc::new(gate))
            .with_mailbox(mailbox.max(1))
            .with_notices(notices)
            .with_span_hook(span_hook())
    }
}

/// One span per letter, parented on its cause, in its tree's trace
/// (spec 10.3).
pub fn span_hook() -> SpanHook {
    Arc::new(|letter: &Letter| {
        let to = letter.to.to_string();
        h7_trace::cause::CauseSpans::global().span(
            letter.id.to_bytes(),
            letter.cause.map(|c| c.to_bytes()),
            h7_trace::cause::tree_root(&to),
            letter.kind.as_str(),
        )
    })
}
