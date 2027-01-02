//! The frozen 0.6.0 grant facts as plain data, and the only two
//! operations grants need: `meet` (the narrower of two) and `is_within`.
//! For limits with the same owner, `c.is_within(p)` is exactly
//! `c.meet(p) == c`. `meet` keeps `self.owner`, so a caller that combines
//! limits from different owners must refuse the mismatch itself.

use std::collections::BTreeSet;

use h7_errors::codes;
use h7_kernel::{MAX_SEGMENT, WorkspaceRef};
use serde::{Deserialize, Serialize};

/// The tool fact value that means every tool but the [`NAMED_ONLY_TOOLS`].
pub const ALL_TOOLS: &str = "*";

/// Tools that `*` does not cover: a grant has one only when it names it.
/// `logs:read` reads all of `server.log` (`/log`) and `server:stop` stops
/// the server (`h7 stop`), so the local owner's window names them and a
/// paired device does not get them by default. `debug:tap` sees every
/// envelope of every client link (`h7 debug`): only the owner's own debug
/// client is paired with it. [`CONSENT_EXEC`] and [`CONSENT_GIT`] let a
/// plugin make calls whose schema is I0: only a plugin the person
/// consented for at install has one. [`ACCOUNTS_USE`] is for a person's own
/// window or device: no thread or plugin has it at all. `gateway:deliver`
/// sends an intent to any window (`gateway.deliver`): only the plugin host
/// and the commands service call it, so no client grant gets it from `*`.
/// `catalog:follow` rewrites a thread's pick (`catalog.follow_route`): only
/// a thread calls it. `plugins:hooks` runs plugins' hook
/// chains with any input (`plugins.run_hook`): only the thread actor calls
/// it. `plugins:dev` loads a plugin from any folder (`plugins.dev_add`,
/// `h7 plugin dev`): only the command line of the owner's own computer is
/// paired with it. `plugins:reports` takes the daily plugin report
/// (`plugins.reports`): only the `telemetry` plugin names it, so no
/// device can empty the day's report.
pub const NAMED_ONLY_TOOLS: &[&str] = &[
    "logs:read",
    "server:stop",
    "debug:tap",
    "gateway:deliver",
    "catalog:follow",
    "plugins:hooks",
    "plugins:dev",
    "plugins:reports",
    CONSENT_EXEC,
    CONSENT_GIT,
    ACCOUNTS_USE,
];

/// Choosing which of your accounts something runs on. Only a person's own
/// window or device has it: a thread or a plugin never does, or an agent
/// could move your work to another login.
pub const ACCOUNTS_USE: &str = "accounts:use";

/// A plugin may run commands (`exec.run`) at I1: the person said so when
/// they installed it (owner decision, 28 Dec).
pub const CONSENT_EXEC: &str = "consent:exec";
/// A plugin may fetch from git remotes and add worktrees (`git.fetch`,
/// `git.add_worktree`) at I1: the person said so when they installed it.
pub const CONSENT_GIT: &str = "consent:git";

/// The start of a wildcard net tool, `net:*.<domain>`: any host under
/// `<domain>` (see [`Tools::net_wildcard_covers`]).
pub const NET_WILDCARD: &str = "net:*.";

/// Whether `*` leaves `name` out (see [`NAMED_ONLY_TOOLS`]).
pub fn is_named_only(name: &str) -> bool {
    NAMED_ONLY_TOOLS.contains(&name)
}

/// The one isolation type, owned by `h7-config` (Plan 11a): I2 runs as
/// I1 in 0.6.0, I3 and I4 are refused (`Level::enforce`).
pub use h7_config::isolation::{Effective, Enforce, Level};

/// Every isolation level, loosest first.
pub const ALL_LEVELS: [Level; 5] = Level::ALL;

/// The Biscuit `isolation($n)` fact value.
pub(crate) fn level_code(level: Level) -> u8 {
    level.level()
}

pub(crate) fn level_from_code(code: u8) -> Option<Level> {
    Level::from_level(code)
}

/// Which tools a grant allows: every tool but the [`NAMED_ONLY_TOOLS`]
/// (`All`, the `*` fact), that and some named-only tools (`AllAnd`, `*`
/// with their facts), or the named ones (`Only`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Tools {
    All,
    /// Never empty and only named-only tools: build it with
    /// [`Tools::all_and`], and `validate` refuses anything else.
    AllAnd(BTreeSet<String>),
    Only(BTreeSet<String>),
}

impl Tools {
    pub fn only<I, S>(names: I) -> Tools
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        Tools::Only(names.into_iter().map(Into::into).collect())
    }

    /// `*` and the named-only tools among `names`; the others add nothing
    /// to `*` and are dropped. `All` when none is named-only.
    pub fn all_and<I, S>(names: I) -> Tools
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let extra: BTreeSet<String> = names
            .into_iter()
            .map(Into::into)
            .filter(|n| is_named_only(n))
            .collect();
        if extra.is_empty() {
            Tools::All
        } else {
            Tools::AllAnd(extra)
        }
    }

    /// A list as config files write it: with `*` it is [`Tools::all_and`]
    /// of the other names, without it [`Tools::only`].
    pub fn from_list<I, S>(names: I) -> Tools
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let names: Vec<String> = names.into_iter().map(Into::into).collect();
        if names.iter().any(|n| n == ALL_TOOLS) {
            Tools::all_and(names.into_iter().filter(|n| n != ALL_TOOLS))
        } else {
            Tools::Only(names.into_iter().collect())
        }
    }

    pub fn allows(&self, name: &str) -> bool {
        match self {
            Tools::All => !is_named_only(name),
            Tools::AllAnd(extra) => !is_named_only(name) || extra.contains(name),
            Tools::Only(names) => names.contains(name),
        }
    }

    /// Whether a named `net:*.<domain>` tool covers `host` (a lowercase
    /// host as the net service names it): a name strictly under `domain`,
    /// so never `domain` itself, never a lookalike such as
    /// `evilexample.com` for `*.example.com`, and never an IP literal.
    /// Only named tools count: `*` (every tool) already allows every
    /// `net:<host>` by name.
    pub fn net_wildcard_covers(&self, host: &str) -> bool {
        let names = match self {
            Tools::All => return false,
            Tools::AllAnd(names) | Tools::Only(names) => names,
        };
        if host.starts_with('[') || host.parse::<std::net::IpAddr>().is_ok() {
            return false;
        }
        names
            .iter()
            .filter_map(|t| t.strip_prefix(NET_WILDCARD))
            .any(|domain| {
                domain.contains('.')
                    && !domain.contains('*')
                    && host.len() > domain.len() + 1
                    && host.ends_with(domain)
                    && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
            })
    }

    /// These without the tool `name`. `*` itself stays whole, so this is for
    /// the [`NAMED_ONLY_TOOLS`] and for tools held by name.
    #[must_use]
    pub fn without(&self, name: &str) -> Tools {
        let others = |names: &BTreeSet<String>| -> Vec<String> {
            names.iter().filter(|n| *n != name).cloned().collect()
        };
        match self {
            Tools::All => Tools::All,
            Tools::AllAnd(extra) => Tools::all_and(others(extra)),
            Tools::Only(names) => Tools::only(others(names)),
        }
    }

    pub fn meet(&self, other: &Tools) -> Tools {
        match (self, other) {
            (Tools::Only(a), Tools::Only(b)) => Tools::Only(a.intersection(b).cloned().collect()),
            (Tools::Only(a), x) | (x, Tools::Only(a)) => {
                Tools::Only(a.iter().filter(|n| x.allows(n.as_str())).cloned().collect())
            }
            (Tools::All, _) | (_, Tools::All) => Tools::All,
            (Tools::AllAnd(a), Tools::AllAnd(b)) => Tools::all_and(a.intersection(b).cloned()),
        }
    }

    pub fn is_within(&self, parent: &Tools) -> bool {
        match (self, parent) {
            (Tools::Only(c), p) => c.iter().all(|n| p.allows(n)),
            (Tools::All | Tools::AllAnd(_), Tools::Only(_)) => false,
            (Tools::All, _) => true,
            (Tools::AllAnd(c), Tools::All) => c.is_empty(),
            (Tools::AllAnd(c), Tools::AllAnd(p)) => c.is_subset(p),
        }
    }
}

/// A workspace handle (`ws://owner/node/name[@rev]`), a folder inside it
/// (path segments, empty for its root) and whether writes are refused.
/// The folder is purely lexical; the folder jail resolves real paths.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WorkspaceScope {
    pub handle: WorkspaceRef,
    pub subdir: Vec<String>,
    pub read_only: bool,
}

impl WorkspaceScope {
    pub fn new(handle: &str, subdir: &str, read_only: bool) -> Result<WorkspaceScope, LimitsError> {
        let handle: WorkspaceRef = handle
            .parse()
            .map_err(|_| LimitsError::BadHandle(handle.to_owned()))?;
        let subdir = if subdir.is_empty() {
            Vec::new()
        } else {
            subdir
                .split('/')
                .map(|seg| check_segment(seg, subdir).map(|()| seg.to_owned()))
                .collect::<Result<Vec<_>, _>>()?
        };
        Ok(WorkspaceScope {
            handle,
            subdir,
            read_only,
        })
    }

    /// The folder as `a/b`, `""` for the workspace root.
    pub fn subdir_path(&self) -> String {
        self.subdir.join("/")
    }

    /// Same workspace, the deeper folder when one holds the other, and
    /// read-only if either is. `None` when they share nothing.
    pub fn meet(&self, other: &WorkspaceScope) -> Option<WorkspaceScope> {
        let handle = handle_meet(&self.handle, &other.handle)?;
        let subdir = if other.subdir.starts_with(&self.subdir) {
            other.subdir.clone()
        } else if self.subdir.starts_with(&other.subdir) {
            self.subdir.clone()
        } else {
            return None;
        };
        Some(WorkspaceScope {
            handle,
            subdir,
            read_only: self.read_only || other.read_only,
        })
    }

    pub fn is_within(&self, parent: &WorkspaceScope) -> bool {
        handle_within(&self.handle, &parent.handle)
            && self.subdir.starts_with(&parent.subdir)
            && (self.read_only || !parent.read_only)
    }
}

/// A pinned revision is within the live handle; otherwise only equal
/// handles are.
fn handle_within(child: &WorkspaceRef, parent: &WorkspaceRef) -> bool {
    child == parent || (parent.rev().is_none() && child.latest() == *parent)
}

fn handle_meet(a: &WorkspaceRef, b: &WorkspaceRef) -> Option<WorkspaceRef> {
    if handle_within(a, b) {
        Some(a.clone())
    } else if handle_within(b, a) {
        Some(b.clone())
    } else {
        None
    }
}

/// The frozen 0.6.0 grant facts. The JSON form (attenuation block
/// context) is frozen wire form: unknown fields are refused. A missing
/// `Option` field reads as `None` (unlimited); that is safe because a
/// block is always met with its parent's limits, never trusted alone.
/// Call `validate` on anything deserialized: serde alone does not check
/// owner, tool or folder names.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    /// Owner name as in `h7://<owner>/...`, Plan 1A segment rules.
    pub owner: String,
    pub tools: Tools,
    /// `None`: no file access.
    pub workspace: Option<WorkspaceScope>,
    /// `None`: unlimited.
    pub token_budget: Option<u64>,
    /// `None`: unlimited.
    pub wall_budget_ms: Option<u64>,
    /// Children at once; `None`: unlimited.
    pub concurrency: Option<u32>,
    pub isolation: Level,
    /// Unix seconds.
    pub expires_at: u64,
}

impl Limits {
    /// The narrower of the two, field by field. Keeps `self.owner`.
    pub fn meet(&self, other: &Limits) -> Limits {
        Limits {
            owner: self.owner.clone(),
            tools: self.tools.meet(&other.tools),
            workspace: match (&self.workspace, &other.workspace) {
                (Some(a), Some(b)) => a.meet(b),
                _ => None,
            },
            token_budget: min_opt(self.token_budget, other.token_budget),
            wall_budget_ms: min_opt(self.wall_budget_ms, other.wall_budget_ms),
            concurrency: min_opt(self.concurrency, other.concurrency),
            isolation: self.isolation.max(other.isolation),
            expires_at: self.expires_at.min(other.expires_at),
        }
    }

    /// True when every fact is at most the parent's and the owner matches.
    pub fn is_within(&self, parent: &Limits) -> bool {
        self.owner == parent.owner
            && self.tools.is_within(&parent.tools)
            && match (&self.workspace, &parent.workspace) {
                (None, _) => true,
                (Some(_), None) => false,
                (Some(c), Some(p)) => c.is_within(p),
            }
            && le_opt(self.token_budget, parent.token_budget)
            && le_opt(self.wall_budget_ms, parent.wall_budget_ms)
            && le_opt(self.concurrency, parent.concurrency)
            && self.isolation >= parent.isolation
            && self.expires_at <= parent.expires_at
    }

    /// Checks what serde cannot: owner and tool names, that the workspace
    /// belongs to the owner, and that numbers fit a Biscuit integer.
    pub fn validate(&self) -> Result<(), LimitsError> {
        const MAX: u64 = i64::MAX.unsigned_abs();
        if self.owner.is_empty() {
            return Err(LimitsError::NoOwner);
        }
        if !is_segment(&self.owner) {
            return Err(LimitsError::BadOwner(self.owner.clone()));
        }
        let bad_name = |n: &String| {
            n.is_empty()
                || n.len() > MAX_TOOL_NAME
                || n.as_str() == ALL_TOOLS
                || n.trim() != n.as_str()
                || n.chars().any(char::is_control)
        };
        match &self.tools {
            Tools::All => {}
            Tools::Only(names) => {
                if let Some(bad) = names.iter().find(|n| bad_name(n)) {
                    return Err(LimitsError::BadTool(bad.clone()));
                }
            }
            Tools::AllAnd(extra) => {
                if extra.is_empty() {
                    return Err(LimitsError::BadTool(ALL_TOOLS.to_string()));
                }
                if let Some(bad) = extra.iter().find(|n| bad_name(n) || !is_named_only(n)) {
                    return Err(LimitsError::BadTool(bad.clone()));
                }
            }
        }
        if let Some(ws) = &self.workspace {
            if ws.handle.owner() != self.owner {
                return Err(LimitsError::OwnerMismatch(ws.handle.to_string()));
            }
            let whole = ws.subdir_path();
            for seg in &ws.subdir {
                check_segment(seg, &whole)?;
            }
        }
        if self.token_budget.is_some_and(|n| n > MAX) {
            return Err(LimitsError::TooLarge("token_budget"));
        }
        if self.wall_budget_ms.is_some_and(|n| n > MAX) {
            return Err(LimitsError::TooLarge("wall_budget_ms"));
        }
        if self.expires_at > MAX {
            return Err(LimitsError::TooLarge("expires_at"));
        }
        Ok(())
    }
}

/// Why a set of grant limits is refused. Messages carry no code; `code()`
/// returns it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum LimitsError {
    #[error("{0:?} is not ws://owner/node/name[@rev]")]
    BadHandle(String),
    #[error("{0:?} must be plain folder names joined by /")]
    BadSubdir(String),
    #[error("tool name {0:?} is not valid")]
    BadTool(String),
    #[error("a grant needs an owner")]
    NoOwner,
    #[error("{0:?} must be 1 to 128 of A-Z a-z 0-9 - _ . ~, not . or ..")]
    BadOwner(String),
    #[error("workspace {0} belongs to another owner")]
    OwnerMismatch(String),
    #[error("{0} is over i64::MAX")]
    TooLarge(&'static str),
}

impl LimitsError {
    pub fn code(&self) -> &'static str {
        match self {
            LimitsError::BadHandle(_) => codes::BAD_WORKSPACE_HANDLE.as_str(),
            LimitsError::BadSubdir(_) => codes::BAD_WORKSPACE_SUBDIR.as_str(),
            LimitsError::BadTool(_) => codes::BAD_TOOL_NAME.as_str(),
            LimitsError::NoOwner => codes::GRANT_NO_OWNER.as_str(),
            LimitsError::BadOwner(_) => codes::GRANT_BAD_OWNER.as_str(),
            LimitsError::OwnerMismatch(_) => codes::GRANT_OWNER_MISMATCH.as_str(),
            LimitsError::TooLarge(_) => codes::GRANT_VALUE_TOO_LARGE.as_str(),
        }
    }

    /// Word for word the registry's `next` for `code()` (spec 10.2: one
    /// registry); a test holds the two together.
    pub fn next_step(&self) -> &'static str {
        match self {
            LimitsError::BadHandle(_) | LimitsError::BadSubdir(_) | LimitsError::BadTool(_) => {
                "update the client or plugin that sent it, or tell its author"
            }
            LimitsError::NoOwner => "give the grant an owner",
            LimitsError::BadOwner(_) => "use 1 to 128 of A-Z a-z 0-9 - _ . ~, not . or ..",
            LimitsError::OwnerMismatch(_) => "use a grant from the receiver's owner",
            LimitsError::TooLarge(_) => "use a value at most i64::MAX",
        }
    }
}

fn min_opt<T: Ord + Copy>(a: Option<T>, b: Option<T>) -> Option<T> {
    match (a, b) {
        (None, x) | (x, None) => x,
        (Some(a), Some(b)) => Some(a.min(b)),
    }
}

fn le_opt<T: Ord + Copy>(child: Option<T>, parent: Option<T>) -> bool {
    match (child, parent) {
        (_, None) => true,
        (None, Some(_)) => false,
        (Some(c), Some(p)) => c <= p,
    }
}

/// Plan 1A's address segment rule (1 to `MAX_SEGMENT` of
/// `A-Z a-z 0-9 - _ . ~`, not `.` or `..`), which owner names follow; a
/// test checks parity with `Address::new`.
fn is_segment(s: &str) -> bool {
    (1..=MAX_SEGMENT).contains(&s.len())
        && s != "."
        && s != ".."
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~'))
}

/// Longest folder name a subdir segment may have, in bytes.
const MAX_SUBDIR_SEGMENT: usize = 255;

/// Longest tool name a grant may list, in bytes.
const MAX_TOOL_NAME: usize = 128;

/// One plain folder name. Refuses separators (`/`, `\`), drive and stream
/// markers (`:`), `.` and `..`, control characters, and names Windows
/// would alias to another (trailing `.` or space, leading space). The
/// serde form reaches here without `WorkspaceScope::new`'s split, so `/`
/// must be refused here too or a block could name `../..` as one segment.
fn check_segment(seg: &str, whole: &str) -> Result<(), LimitsError> {
    let ok = !seg.is_empty()
        && seg.len() <= MAX_SUBDIR_SEGMENT
        && seg != "."
        && seg != ".."
        && !seg.contains(['/', '\\', ':'])
        && !seg.chars().any(char::is_control)
        && !seg.ends_with(['.', ' '])
        && !seg.starts_with(' ');
    if ok {
        Ok(())
    } else {
        Err(LimitsError::BadSubdir(whole.to_owned()))
    }
}
