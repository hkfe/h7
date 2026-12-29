//! Which client keys may link, under which address, and which browser
//! origins may open the WebSocket bridge (review C5, Plan 8 Task 19).
//!
//! `clients.toml` lives in the server's config folder:
//!
//! ```toml
//! [[client]]
//! name = "tui-1"        # links as h7://<owner>/<node>/client/tui-1
//! key = "<64 hex chars>" # the client's ed25519 public key
//! tools = ["*"]         # or a list; missing or empty means no tools.
//!                       # "*" leaves out the named-only tools
//!                       # (h7_identity::NAMED_ONLY_TOOLS: logs:read,
//!                       # server:stop): list them beside it,
//!                       # ["*", "logs:read", "server:stop"]
//! isolation = "I1"      # I0, I1 or I2 (runs as I1, with a notice,
//!                       # until worktrees ship); default I1
//!
//! [websocket]
//! origins = []          # browser origins allowed to open the bridge
//! ```
//!
//! The server reads it at start, then calls `install_templates` so each
//! paired client's root grant carries its own tools and isolation instead
//! of the gateway's default template. [`LiveAdmission`] reads it again
//! each time a client links or a browser opens the bridge, so `h7-server
//! pair` and `unpair` (and edits by hand) take effect without a restart.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use h7_identity::{Enforce, Level, Limits, PublicKey, Tools};
use h7_kernel::Address;
use serde::Deserialize;

use crate::GatewayError;
use crate::grants::{ClientGrants, client_limits};

/// One paired client: it links as `client/<name>` with `key`.
#[derive(Clone, Debug, PartialEq)]
pub struct Paired {
    pub name: String,
    pub key: PublicKey,
    pub tools: Tools,
    pub isolation: Level,
}

/// Paired clients and allowed WebSocket origins. `Default` pairs nobody
/// and allows no browser origin.
#[derive(Clone, Debug, Default)]
pub struct ClientAdmission {
    paired: Vec<Paired>,
    origins: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    #[serde(default)]
    client: Vec<ClientRow>,
    #[serde(default)]
    websocket: Ws,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ClientRow {
    name: String,
    key: String,
    #[serde(default)]
    tools: Vec<String>,
    #[serde(default)]
    isolation: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct Ws {
    #[serde(default)]
    origins: Vec<String>,
}

fn bad(path: &Path, what: impl std::fmt::Display) -> GatewayError {
    GatewayError::BadRequest(format!("{}: {what}", path.display()))
}

/// Lower-case, without one trailing `/`: the form an `Origin` header is
/// compared in.
fn normalise_origin(origin: &str) -> String {
    let lower = origin.trim().to_ascii_lowercase();
    match lower.strip_suffix('/') {
        Some(s) => s.to_string(),
        None => lower,
    }
}

/// `null` is what sandboxed iframes and `file:` pages send; listing it
/// (or `*`) would let any page in.
fn origin_never_allowed(origin: &str) -> bool {
    origin.is_empty() || origin == "null" || origin == "*" || !origin.contains("://")
}

fn parse_row(path: &Path, row: ClientRow) -> Result<Paired, GatewayError> {
    let name = row.name;
    Address::new("owner", "node")
        .and_then(|n| n.child("client", &name))
        .map_err(|e| {
            bad(
                path,
                format!("client name {name:?} is not a valid address segment: {e}"),
            )
        })?;
    let key = PublicKey::from_hex(&row.key.to_ascii_lowercase())
        .map_err(|e| bad(path, format!("client {name}: key: {e}")))?;
    let tools = Tools::from_list(row.tools);
    let isolation = match row.isolation.as_deref() {
        None => Level::I1,
        Some(text) => text
            .parse::<Level>()
            .ok()
            .filter(|l| l.enforce(Enforce::V0_6).is_some())
            .ok_or_else(|| {
                bad(
                    path,
                    format!("client {name}: isolation {text:?} is not available; use I0, I1 or I2"),
                )
            })?,
    };
    let check = Limits {
        isolation,
        ..client_limits("owner", tools.clone())
    };
    check
        .validate()
        .map_err(|e| bad(path, format!("client {name}: {e}")))?;
    Ok(Paired {
        name,
        key,
        tools,
        isolation,
    })
}

impl ClientAdmission {
    /// Origins are compared lower-case without a trailing `/`.
    pub fn new(paired: Vec<Paired>, origins: Vec<String>) -> ClientAdmission {
        ClientAdmission {
            paired,
            origins: origins.iter().map(|o| normalise_origin(o)).collect(),
        }
    }

    /// Reads `clients.toml`. A missing file pairs nobody. Anything the
    /// file gets wrong (bad key, bad name, duplicate name, one key paired
    /// under two names, an isolation
    /// level 0.6.0 cannot enforce, an unknown field, a `null` or `*`
    /// origin) is `BadRequest`, never silently skipped.
    pub fn load(path: &Path) -> Result<ClientAdmission, GatewayError> {
        let text = match std::fs::read_to_string(path) {
            Ok(t) => t,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(ClientAdmission::default());
            }
            Err(e) => return Err(bad(path, e)),
        };
        ClientAdmission::parse(path, &text)
    }

    /// Parses the text of a `clients.toml` at `path` (named in errors), as
    /// [`ClientAdmission::load`] does.
    fn parse(path: &Path, text: &str) -> Result<ClientAdmission, GatewayError> {
        let file: File = toml::from_str(text).map_err(|e| bad(path, e))?;
        let mut names = BTreeSet::new();
        let mut keys: BTreeMap<[u8; 32], String> = BTreeMap::new();
        let mut paired = Vec::with_capacity(file.client.len());
        for row in file.client {
            let p = parse_row(path, row)?;
            if !names.insert(p.name.clone()) {
                return Err(bad(path, format!("client {} is paired twice", p.name)));
            }
            // One key, one address, one template: a key under two names
            // could pick the wider template at link time.
            if let Some(other) = keys.insert(p.key.to_bytes(), p.name.clone()) {
                return Err(bad(
                    path,
                    format!("client {}: key is already paired as {other}", p.name),
                ));
            }
            paired.push(p);
        }
        let mut origins = Vec::with_capacity(file.websocket.origins.len());
        for o in &file.websocket.origins {
            let norm = normalise_origin(o);
            if origin_never_allowed(&norm) {
                return Err(bad(
                    path,
                    format!(
                        "[websocket] origin {o:?} is not allowed; list full origins such as https://app.example"
                    ),
                ));
            }
            origins.push(norm);
        }
        Ok(ClientAdmission { paired, origins })
    }

    pub fn paired(&self) -> &[Paired] {
        &self.paired
    }

    /// True for a paired key linking as `client/<its name>` directly under
    /// a node. Pure, as Plan 3's `Admit` requires; Plan 3 already checks
    /// that the node is the acceptor's own.
    ///
    /// This does not check the owner or node segment: call it only from
    /// the wire handshake's `Admit` callback, after `check_hello` has
    /// refused a node that is not the acceptor's own.
    pub fn admit(&self, addr: &Address, key: &PublicKey) -> bool {
        addr.depth() == 1
            && addr.kind() == Some("client")
            && self
                .paired
                .iter()
                .any(|p| p.key == *key && Some(p.name.as_str()) == addr.id())
    }

    /// Gives each paired client its own grant template on `grants`: its
    /// tools and isolation, owned by `owner`, keyed by the address it
    /// links as (`<node>/client/<name>`). `node` may be the node address
    /// or any address under it (such as the gateway's own); only its
    /// owner and node segments are used. Any token already cached for
    /// that client is dropped, so the next one is minted from the new
    /// template. A name that is not an address segment (only possible
    /// through `new`, since `load` refuses it) is skipped.
    ///
    /// `owner` should be `node`'s owner; the server binary passes both
    /// from the same config.
    pub fn install_templates(&self, grants: &ClientGrants, owner: &str, node: &Address) {
        let node = node.node_address();
        for p in &self.paired {
            let Ok(holder) = node.child("client", &p.name) else {
                continue;
            };
            let limits = Limits {
                isolation: p.isolation,
                ..client_limits(owner, p.tools.clone())
            };
            grants.set_template(&holder, limits);
        }
    }

    /// WebSocket upgrade: no `Origin` is a native client; a browser's
    /// `Origin` must be listed in `[websocket] origins`. `null` is never
    /// allowed.
    pub fn check_origin(&self, origin: Option<&str>) -> Result<(), GatewayError> {
        let Some(o) = origin else {
            return Ok(());
        };
        let norm = normalise_origin(o);
        if !origin_never_allowed(&norm) && self.origins.contains(&norm) {
            return Ok(());
        }
        Err(GatewayError::NotGranted(format!(
            "WebSocket origin {o:?} is not in [websocket] origins"
        )))
    }
}

/// `clients.toml` as it is now. [`LiveAdmission::current`] reads the file
/// again, and when its text changed, installs the new rows' templates on
/// the grants and takes the templates of rows that are gone. The server
/// calls it each time a client links or a browser opens the bridge, so a
/// pairing made, changed or removed while it runs counts from the next
/// link on, with no restart and no timer. A link already up keeps its
/// connection; its next token comes from the new template (a removed
/// client's from the default one).
///
/// A file that no longer reads or parses changes nothing: the last good
/// pairings stay, and the server log says why once per bad text.
pub struct LiveAdmission {
    path: PathBuf,
    grants: Arc<ClientGrants>,
    owner: String,
    node: Address,
    state: Mutex<Seen>,
}

struct Seen {
    /// The text last read; `None` while there is no file.
    text: Option<String>,
    current: Arc<ClientAdmission>,
}

impl LiveAdmission {
    /// Reads `path` as [`ClientAdmission::load`] (any error fails, as a
    /// bad file fails the server's start) and installs its templates on
    /// `grants`. `owner` and `node` as for
    /// [`ClientAdmission::install_templates`].
    pub fn load(
        path: &Path,
        grants: Arc<ClientGrants>,
        owner: &str,
        node: &Address,
    ) -> Result<LiveAdmission, GatewayError> {
        let text = read_text(path).map_err(|e| bad(path, e))?;
        let current = match &text {
            Some(t) => ClientAdmission::parse(path, t)?,
            None => ClientAdmission::default(),
        };
        current.install_templates(&grants, owner, node);
        Ok(LiveAdmission {
            path: path.to_path_buf(),
            grants,
            owner: owner.to_string(),
            node: node.node_address(),
            state: Mutex::new(Seen {
                text,
                current: Arc::new(current),
            }),
        })
    }

    /// The pairings as the file has them now (see the type's doc).
    pub fn current(&self) -> Arc<ClientAdmission> {
        let mut seen = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let text = match read_text(&self.path) {
            Ok(t) => t,
            Err(e) => {
                // A read that failed (a file being replaced, say) is tried
                // again at the next link.
                tracing::warn!(path = %self.path.display(), "cannot read clients.toml; keeping the pairings it had: {e}");
                return Arc::clone(&seen.current);
            }
        };
        if text == seen.text {
            return Arc::clone(&seen.current);
        }
        let parsed = match &text {
            Some(t) => ClientAdmission::parse(&self.path, t),
            None => Ok(ClientAdmission::default()),
        };
        seen.text = text;
        match parsed {
            Ok(next) => {
                for gone in &seen.current.paired {
                    if !next.paired.iter().any(|p| p.name == gone.name)
                        && let Ok(holder) = self.node.child("client", &gone.name)
                    {
                        self.grants.drop_template(&holder);
                    }
                }
                next.install_templates(&self.grants, &self.owner, &self.node);
                tracing::info!(
                    clients = next.paired.len(),
                    "clients.toml changed: pairings reloaded"
                );
                seen.current = Arc::new(next);
            }
            Err(e) => {
                tracing::warn!(
                    "clients.toml changed but does not load; keeping the pairings it had: {e}"
                );
            }
        }
        Arc::clone(&seen.current)
    }

    /// [`ClientAdmission::admit`] on the file as it is now.
    pub fn admit(&self, addr: &Address, key: &PublicKey) -> bool {
        self.current().admit(addr, key)
    }

    /// [`ClientAdmission::check_origin`] on the file as it is now.
    pub fn check_origin(&self, origin: Option<&str>) -> Result<(), GatewayError> {
        self.current().check_origin(origin)
    }
}

/// The file's text, `None` when there is no file.
fn read_text(path: &Path) -> std::io::Result<Option<String>> {
    match std::fs::read_to_string(path) {
        Ok(t) => Ok(Some(t)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
