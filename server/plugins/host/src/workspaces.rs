//! Plugins in the person's workspaces (owner decision G6, 28 Dec).
//!
//! A grant names at most one workspace (spec 8: the facts are frozen), so a
//! plugin's own grant names none, and every call whose schema needs a
//! workspace carries a grant minted for the workspace that holds the folder
//! the call names: the plugin's grant plus that workspace, read-only unless
//! the person let the plugin write when they installed it. The Warden and
//! the service host then check it as they check every grant: paths outside
//! the workspace are refused, and so are writes under a read-only one.
//!
//! - Read, for every plugin: git status, worktrees and watch, files reads,
//!   `workspace.describe` and `find_up`.
//! - Write, only once the person agreed to a scope that holds a call that
//!   writes there (contract spec 7.4): git's writes, files writes,
//!   `exec.run`, and `threads.create` in a workspace (its schema asks only
//!   for read, so the host refuses it here without consent).
//! - The calls whose schema is I0 (owner decision, 28 Dec): `exec.run`
//!   (`consent:exec`), `git.fetch` and `git.add_worktree` (`consent:git`),
//!   only once the person agreed to their scope. The workspace grant then
//!   names the consent tool, and the service host lets a plugin make them
//!   at I1 (`h7_services_host::I1_WITH_CONSENT`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use h7_identity::{GrantError, Keypair, Tools, WorkspaceScope, mint};
use h7_kernel::{Grant, WorkspaceRef};

use h7_services_api::{registry, rt};
use h7_services_host::I1_WITH_CONSENT;

use crate::catalog::Uses;
use crate::consent::{self, Scope};
use crate::grant::limits;

/// Finds the workspace whose folder holds a path: the node's workspace
/// book (`<home>/workspaces.toml`).
pub trait WorkspaceFinder: Send + Sync {
    /// The workspace that holds the absolute `path`, the deepest when
    /// workspaces nest; `None` outside every workspace.
    fn find(&self, path: &Path) -> Option<WorkspaceRef>;
}

/// No workspaces: every workspace call is refused `h7/no_workspace`.
pub struct NoWorkspaces;

impl WorkspaceFinder for NoWorkspaces {
    fn find(&self, _: &Path) -> Option<WorkspaceRef> {
        None
    }
}

/// The argument that names the folder or file of each call whose schema
/// needs a workspace: `(service, method, field number)`. A test holds it
/// to the schema, so a new workspace call cannot be left out.
pub const FOLDER_ARGS: &[(&str, &str, u32)] = &[
    ("exec", "run", 3),
    ("files", "exists", 1),
    ("files", "list", 1),
    ("files", "read", 1),
    ("files", "read_text", 1),
    ("files", "remove", 1),
    ("files", "stat", 1),
    ("files", "write", 1),
    ("git", "add_worktree", 1),
    ("git", "delete_branch", 1),
    ("git", "fetch", 1),
    ("git", "prune_worktrees", 1),
    ("git", "remove_worktree", 1),
    ("git", "status", 1),
    ("git", "watch", 1),
    ("git", "worktrees", 1),
    ("threads", "create", 4),
    ("workspace", "describe", 1),
    ("workspace", "find_up", 1),
];

/// Calls a plugin makes only with write consent though their schema asks
/// for read: a new thread works in the folder (G6).
pub const PLUGIN_WRITES: &[(&str, &str)] = &[("threads", "create")];

/// What the person agreed to for one plugin (contract spec 7.4): each
/// scope it holds that asks for consent, with the calls the scope held
/// when they agreed. The lock records it (`consented`), and
/// `plugins.read_only` takes it all back.
///
/// Several calls share one scope's tool, so the calls are what is
/// compared: at every start the host builds this from the lock against
/// this H7's schema, and a call a sensitive scope gained since (from a
/// plugin update or an H7 update) is asked for before it goes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Consents {
    /// Each scope agreed to, by tool (`git:write`), with its calls
    /// (`git.add_worktree`).
    pub scopes: BTreeMap<String, BTreeSet<String>>,
    /// The scopes the person said no to when asked on first use: not
    /// asked again until the plugin is reset.
    pub refused: BTreeSet<String>,
    /// Whether the person may be asked at all: only a plugin with a lock
    /// entry, where the answer is kept.
    pub may_ask: bool,
}

impl Consents {
    /// Every scope that asks for consent, with every call it holds.
    pub fn all() -> Consents {
        let scopes = (registry::GRANTS.iter())
            .flat_map(|g| g.scopes.iter().map(move |s| (g.key, s)))
            .filter(|(_, s)| s.consent != rt::Consent::None)
            .map(|(key, s)| (format!("{key}:{}", s.name), calls(s.methods)))
            .collect();
        Consents {
            scopes,
            ..Consents::default()
        }
    }

    /// What a dev plugin may do: never installed, so never consented to,
    /// with nowhere to keep an answer. An installed folder with no lock
    /// entry gets `Consents::default()` instead: nothing agreed to.
    /// It reads the person's workspaces (G6), uses every scope with no call
    /// that writes there or runs at I0, and is never asked.
    pub fn dev() -> Consents {
        let mut c = Consents::all();
        c.scopes
            .retain(|_, calls| !calls.iter().any(|call| reaches(call)));
        c
    }

    /// Whether the person agreed to `call` (`<service>.<method>`) of
    /// `scope`: one of the calls they agreed to, for a sensitive scope;
    /// any call, for another.
    pub fn has(&self, scope: &Scope, call: &str) -> bool {
        (self.scopes.get(&scope.tool()))
            .is_some_and(|calls| !scope.def.sensitive || calls.contains(call))
    }

    /// Whether the person may be asked for `scope`.
    pub fn may_ask(&self, scope: &Scope) -> bool {
        self.may_ask && !self.refused.contains(&scope.tool())
    }

    /// The person agreed to `scope`, with every call it holds now.
    pub fn allow(&mut self, scope: &Scope) {
        let tool = scope.tool();
        self.refused.remove(&tool);
        self.scopes.insert(tool, calls(scope.def.methods));
    }

    /// The person said no to `scope`.
    pub fn refuse(&mut self, scope: &Scope) {
        self.refused.insert(scope.tool());
    }

    /// The scopes a plugin with these tools holds whose calls the person
    /// has not all agreed to, with those calls: what it is asked for
    /// when it first makes one of them.
    pub fn pending(&self, uses: &Uses) -> Vec<(Scope, Vec<&'static str>)> {
        (consent::held(uses).into_iter())
            .filter_map(|s| {
                let new: Vec<&'static str> = (s.def.methods.iter().copied())
                    .filter(|m| !self.has(&s, m))
                    .collect();
                (!new.is_empty()).then_some((s, new))
            })
            .collect()
    }

    /// Whether the person let it change files in their workspaces (G6):
    /// they agreed to a call that writes there, or to a [`PLUGIN_WRITES`]
    /// call.
    pub fn writes(&self) -> bool {
        registry::METHODS.iter().any(|m| {
            let write = matches!(m.requires.workspace, rt::Workspace::Write)
                || PLUGIN_WRITES.contains(&(m.service, m.method));
            write && self.agreed(m.service, m.method)
        })
    }

    /// Whether the person agreed to `service.method`.
    fn agreed(&self, service: &str, method: &str) -> bool {
        consent::scope_of(service, method)
            .is_some_and(|s| self.has(&s, &format!("{service}.{method}")))
    }

    /// The consent tools a workspace grant names: the I0 calls the person
    /// agreed to, which the service host then admits at I1.
    fn tools(&self) -> BTreeSet<&'static str> {
        (I1_WITH_CONSENT.iter())
            .filter(|(key, method, _)| self.agreed(key, method))
            .map(|(_, _, tool)| *tool)
            .collect()
    }
}

/// Whether `call` (`<service>.<method>`) writes in a workspace or runs at
/// I0 with consent.
fn reaches(call: &str) -> bool {
    let Some((service, method)) = call.split_once('.') else {
        return false;
    };
    let write = registry::method(service, method)
        .is_some_and(|m| matches!(m.requires.workspace, rt::Workspace::Write));
    write
        || PLUGIN_WRITES.contains(&(service, method))
        || (I1_WITH_CONSENT.iter()).any(|(k, m, _)| *k == service && *m == method)
}

/// A scope's calls, owned.
fn calls(methods: &[&str]) -> BTreeSet<String> {
    methods.iter().map(|m| (*m).to_string()).collect()
}

/// The folder or file `request` (an encoded `<Call>Request`) names, for a
/// call in [`FOLDER_ARGS`]; `None` for any other call, or when it names none.
pub fn folder_arg(service: &str, method: &str, request: &[u8]) -> Option<String> {
    let (_, _, field) = FOLDER_ARGS
        .iter()
        .find(|(s, m, _)| *s == service && *m == method)?;
    string_field(request, *field)
}

/// The string at field `want` of a protobuf message: every workspace
/// call's folder is a plain `string` field.
fn string_field(mut b: &[u8], want: u32) -> Option<String> {
    let mut found = None;
    while !b.is_empty() {
        let key = varint(&mut b)?;
        let field = u32::try_from(key >> 3).ok()?;
        match key & 7 {
            0 => {
                varint(&mut b)?;
            }
            1 => b = b.get(8..)?,
            2 => {
                let len = usize::try_from(varint(&mut b)?).ok()?;
                let value = b.get(..len)?;
                if field == want {
                    // The last one wins, as a decoder reads a repeated
                    // singular field.
                    found = Some(String::from_utf8(value.to_vec()).ok()?);
                }
                b = b.get(len..)?;
            }
            5 => b = b.get(4..)?,
            _ => return None,
        }
    }
    found.filter(|f| !f.is_empty())
}

fn varint(b: &mut &[u8]) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0u32..70).step_by(7) {
        let (&byte, rest) = b.split_first()?;
        *b = rest;
        value |= u64::from(byte & 0x7f).checked_shl(shift)?;
        if byte < 0x80 {
            return Some(value);
        }
    }
    None
}

/// A running plugin's workspace grants (G6): minted the first time it
/// calls into a workspace, and again once half their lifetime has passed.
pub struct WorkspaceGrants {
    key: Arc<Keypair>,
    owner: String,
    uses: Uses,
    plugin_agents: u32,
    lifetime: Duration,
    consents: Mutex<Consents>,
    minted: Mutex<HashMap<WorkspaceRef, (Grant, u64)>>,
}

impl WorkspaceGrants {
    /// `consents`: what the person agreed to.
    pub fn new(
        key: Arc<Keypair>,
        owner: &str,
        uses: Uses,
        plugin_agents: u32,
        lifetime: Duration,
        consents: Consents,
    ) -> WorkspaceGrants {
        WorkspaceGrants {
            key,
            owner: owner.to_string(),
            uses,
            plugin_agents,
            lifetime,
            consents: Mutex::new(consents),
            minted: Mutex::default(),
        }
    }

    /// What the person agreed to.
    pub fn consents(&self) -> Consents {
        self.consents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Whether the plugin's grant holds `tool`.
    pub fn holds(&self, tool: &str) -> bool {
        self.uses.tools.contains(tool)
    }

    /// The person agreed to `scope` (asked the first time it was needed):
    /// the grants minted from now on show it.
    pub fn allow(&self, scope: &Scope) {
        self.consents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .allow(scope);
        self.minted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// The person said no to `scope`: it is not asked again.
    pub fn refuse(&self, scope: &Scope) {
        self.consents
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .refuse(scope);
    }

    /// The grant for calls into `handle` at `now_secs`: the plugin's own
    /// limits plus the workspace, read-only without write consent, and the
    /// consent tools of the I0 calls the person agreed to.
    pub fn grant(&self, handle: &WorkspaceRef, now_secs: u64) -> Result<Grant, GrantError> {
        let mut minted = self.minted.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some((grant, at)) = minted.get(handle)
            && now_secs.saturating_sub(*at) < self.lifetime.as_secs() / 2
        {
            return Ok(grant.clone());
        }
        let consents = self.consents();
        let mut l = limits(
            &self.owner,
            &self.uses,
            self.plugin_agents,
            now_secs,
            self.lifetime,
        );
        l.workspace = Some(WorkspaceScope {
            handle: handle.clone(),
            subdir: Vec::new(),
            read_only: !consents.writes(),
        });
        if let Tools::Only(tools) = &mut l.tools {
            tools.extend(consents.tools().into_iter().map(str::to_string));
        }
        let token = mint(&self.key, &l)?;
        let grant = Grant::Token(Bytes::from(token.into_bytes()));
        minted.insert(handle.clone(), (grant.clone(), now_secs));
        Ok(grant)
    }
}
