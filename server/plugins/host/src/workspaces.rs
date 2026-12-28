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
//! - Write, only with the person's consent at install: git's writes, files
//!   writes, `exec.run`, and `threads.create` in a workspace (its schema
//!   asks only for read, so the host refuses it here without consent).
//! - The calls whose schema is I0 (owner decision, 28 Dec): `exec.run`
//!   (`consent:exec`), `git.fetch` and `git.add_worktree` (`consent:git`),
//!   only with the person's consent at install. The workspace grant then
//!   names the consent tool, and the service host lets a plugin make them
//!   at I1 (`h7_services_host::I1_WITH_CONSENT`).

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use h7_identity::{GrantError, Keypair, Tools, WorkspaceScope, mint};
use h7_kernel::{Grant, WorkspaceRef};

use h7_services_api::{registry, rt};
use h7_services_host::I1_WITH_CONSENT;

use crate::catalog::Uses;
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

/// Whether a plugin with these tools would change files in the person's
/// workspaces: a tool of a call that writes there, or of a
/// [`PLUGIN_WRITES`] call. Its install prompt says so.
pub fn writes(uses: &Uses) -> bool {
    registry::METHODS.iter().any(|m| {
        let write = matches!(m.requires.workspace, rt::Workspace::Write)
            || PLUGIN_WRITES.contains(&(m.service, m.method));
        write && uses.tools.contains(m.requires.tool)
    })
}

/// What the person let a plugin do when they installed it, beyond reading
/// their workspaces. The lock records each (`packages::install`), and
/// `plugins.read_only` takes them all back.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Consents {
    /// Change files in their workspaces (G6).
    pub write: bool,
    /// Run the programs it declares (`consent:exec`).
    pub exec: bool,
    /// Fetch from git remotes and add worktrees (`consent:git`).
    pub git: bool,
}

impl Consents {
    /// What a plugin with these tools would be asked for at install: each
    /// consent one of its tools needs.
    pub fn asked(uses: &Uses) -> Consents {
        let needs = |consent: &str| {
            I1_WITH_CONSENT.iter().any(|(key, method, tool)| {
                *tool == consent
                    && registry::method(key, method)
                        .is_some_and(|m| uses.tools.contains(m.requires.tool))
            })
        };
        Consents {
            write: writes(uses),
            exec: needs(h7_identity::CONSENT_EXEC),
            git: needs(h7_identity::CONSENT_GIT),
        }
    }

    /// Whether it was asked anything.
    pub fn any(self) -> bool {
        self.write || self.exec || self.git
    }

    /// Whether the person gave `leave`.
    pub fn has(self, leave: Leave) -> bool {
        match leave {
            Leave::Exec => self.exec,
            Leave::Git => self.git,
        }
    }

    /// These and `leave`, with write: its calls write in the workspace.
    pub fn with(mut self, leave: Leave) -> Consents {
        match leave {
            Leave::Exec => self.exec = true,
            Leave::Git => self.git = true,
        }
        self.write = true;
        self
    }

    /// The consent tools a workspace grant names.
    fn tools(self) -> impl Iterator<Item = &'static str> {
        [
            (self.exec, h7_identity::CONSENT_EXEC),
            (self.git, h7_identity::CONSENT_GIT),
        ]
        .into_iter()
        .filter_map(|(on, tool)| on.then_some(tool))
    }
}

/// A consent a call whose schema is I0 needs (owner decisions, 28 Dec): an
/// installed plugin is asked at install, a default plugin the first time
/// it makes the call (`first_use`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Leave {
    /// `exec.run` (`consent:exec`).
    Exec,
    /// `git.fetch` and `git.add_worktree` (`consent:git`).
    Git,
}

impl Leave {
    /// The consent `service.method` needs, if any.
    pub fn of_call(service: &str, method: &str) -> Option<Leave> {
        match h7_services_host::consent_tool(service, method)? {
            h7_identity::CONSENT_EXEC => Some(Leave::Exec),
            h7_identity::CONSENT_GIT => Some(Leave::Git),
            _ => None,
        }
    }

    /// What the person is told, as the install prompt says it.
    pub fn sentence(self) -> &'static str {
        match self {
            Leave::Exec => "It may run commands on your machine.",
            Leave::Git => "It may fetch from git remotes and add worktrees.",
        }
    }
}

/// Which consents a default plugin may still be asked for the first time
/// it needs them: neither given nor refused in the lock (a refusal holds
/// until the plugin is reset).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct AskFirst {
    pub exec: bool,
    pub git: bool,
}

impl AskFirst {
    pub fn may(self, leave: Leave) -> bool {
        match leave {
            Leave::Exec => self.exec,
            Leave::Git => self.git,
        }
    }

    pub fn without(mut self, leave: Leave) -> AskFirst {
        match leave {
            Leave::Exec => self.exec = false,
            Leave::Git => self.git = false,
        }
        self
    }
}

/// What the lock says a plugin may do, and may still be asked for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Leaves {
    pub consents: Consents,
    pub ask_first: AskFirst,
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
    /// `consents`: what the person let the plugin do when they installed
    /// it.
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

    /// What the person let the plugin do.
    pub fn consents(&self) -> Consents {
        *self.consents.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The person gave `leave` (asked the first time it was needed): the
    /// grants minted from now on name it.
    pub fn allow(&self, leave: Leave) {
        {
            let mut c = self.consents.lock().unwrap_or_else(PoisonError::into_inner);
            *c = c.with(leave);
        }
        self.minted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    /// The grant for calls into `handle` at `now_secs`: the plugin's own
    /// limits plus the workspace, read-only without write consent, and the
    /// consent tools of its other consents.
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
            read_only: !consents.write,
        });
        if let Tools::Only(tools) = &mut l.tools {
            tools.extend(consents.tools().map(str::to_string));
        }
        let token = mint(&self.key, &l)?;
        let grant = Grant::Token(Bytes::from(token.into_bytes()));
        minted.insert(handle.clone(), (grant.clone(), now_secs));
        Ok(grant)
    }
}
