//! The plugin host (spec 12, Plan 10 Task 16): reads the installed and dev
//! plugin folders, registers the plugin route and `svc/plugins`, starts the
//! eager plugins, and wakes eager plugins whose hold has ended.
//!
//! The host's own locks (`specs`, `broken`, `eager`, `asks`, `waking`) are
//! held for map edits only, never across an `.await`, as `Books` does.
//! The host keeps the kernel weakly: `svc/plugins` lives in the kernel's
//! routes and holds the host, so a strong handle would be a cycle.
//!
//! `reload`, `adopt`, `forget`, `dev_add` and `dev_remove` change the
//! specs and park or start plugins, so they take the `manage` lock (a
//! `tokio` mutex) for their whole run: a reload never puts back a plugin a
//! remove is taking out.
//! Install and update take it only inside `adopt`, never across the
//! consent prompt.
//!
//! The host reads `<home>/plugins` and `lock.json` without the plugins
//! lock (`plugins_lock::try_hold`, Task 15). It reads them at start, and
//! after its own installer has returned (so this process holds no swap
//! in flight). An `h7 plugin` command in another process swaps a folder
//! with one atomic rename, so a read sees the old build or the new one,
//! never half of each; a lock that is busy for minutes (an install that
//! asks) would only delay a `/plugin reload` for nothing.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use h7_errors::{Code, Coded, INTERNAL, codes};
use h7_identity::Keypair;
use h7_kernel::budget::RestartPolicy;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::{
    AddrPattern, Address, AddressError, Ctx, Grant, Kernel, KernelError, PatternError, Presence,
};
use h7_plugins_runtime::error::DEP_MISSING;
use h7_plugins_runtime::faults::{Level, LogLine, next_step};
use h7_plugins_runtime::rt::lazy::{Cause, Happening, Load, Trigger, derived, plan};
use h7_plugins_runtime::rt::{About, Budgets, Pool};
use h7_services_api::pb::intents as i;
use h7_services_api::pb::plugins::{HealthItem, PluginInfo, Trust};
use h7_services_api::problem::legacy_code;
use h7_services_host::subscribe::Subscriptions;
use h7_statetree::Value;
use semver::Version;
use tokio::sync::{Semaphore, oneshot, watch};

use crate::actor::{
    Appended, Life, NEEDS_MIGRATE, Origin, PLUGIN_UNKNOWN, PluginFactory, PluginSpec, Shared,
    plugin_problem,
};
use crate::backends::Shipped;
use crate::books::{Books, PluginNotices};
use crate::catalog;
use crate::consent::Scope;
use crate::folders::{self, ItemKind, PACK_WAIT};
use crate::grant_diff::Held;
use crate::health::Failures;
use crate::listing::{Listing, listing};
use crate::manifest::{self, Manifest, Setting};
use crate::packages::builds::Fresh;
use crate::packages::install::{InstallError, Installer, Rolled, consents_of};
use crate::packages::keys::Keys;
use crate::packages::revoked::{Action, Entry, Offered, Refused, Revocations};
use crate::packages::{Source, fetch, lockfile};
use crate::settings::Folder;
use crate::trust_card::{Checks, Facts, TrustCard};
use crate::workspaces::{Consents, WorkspaceFinder};

/// A plugin whose `plugin.toml` does not parse, or that its set refuses.
pub const MANIFEST_INVALID: Code = codes::MANIFEST_INVALID;

/// The plugin API this host runs (`check_set`'s `api`): schema 4 is `^3`.
/// A schema 3 manifest is plugin API 2, refused with `h7/plugin_api_old`
/// (contract spec 7.7).
pub const PLUGIN_API: Version = Version::new(3, 0, 0);

/// `Notice::next` of a broken plugin's notice.
const BROKEN_NEXT: &str = "fix plugin.toml, then /plugin reload";
const MIGRATE_NEXT: &str =
    "move it to schema 3 with H7 0.5's h7 plugin migrate, then run h7-server plugin migrate";
/// `Notice::next` of a plugin API 2 plugin (`h7/plugin_api_old`).
const API_OLD_NEXT: &str = "run h7-server plugin migrate on its folder, then /plugin reload";
/// `Notice::next` of a plugin rolled back after its update failed.
const ROLLED_BACK_NEXT: &str = "the old version runs; /plugin log shows what failed";
/// `Notice::next` of a plugin whose handlers and declarations differ.
pub const UNHANDLED_NEXT: &str = "tell the plugin's author; /plugin log names each command and key";

/// How often the restarter looks at the eager plugins.
const SCAN: Duration = Duration::from_millis(200);
/// Added to a hold before the restarter wakes the plugin.
const WAKE_SLACK: Duration = Duration::from_millis(50);
/// How long reload and log wait for a dying incarnation to go.
const LET_GO: Duration = Duration::from_secs(1);
const LET_GO_POLL: Duration = Duration::from_millis(10);
/// The `reload`, `install`, `update` and `remove` calls in flight at once
/// (spec 2.2, bounded mailboxes). One more is answered `h7/busy`.
pub const MANAGE_SLOTS: usize = 64;

/// What the server binary gives the host (Plan 11).
pub struct PluginHostConfig {
    /// H7's home: installed plugins are `<home>/plugins/<name>`.
    pub home: PathBuf,
    /// `[plugins] dev` folders, one plugin each.
    pub dev: Vec<PathBuf>,
    /// This node's address, `h7://<owner>/<node>`.
    pub node: Address,
    pub owner: String,
    pub key: Arc<Keypair>,
    pub plugin_agents: u32,
    pub workers: usize,
    pub budgets: Budgets,
    pub books: Books,
    pub notices: Arc<PluginNotices>,
    pub appended: Appended,
    pub source: Arc<dyn Source>,
    pub keys: Keys,
    pub h7: Version,
    pub about: About,
    /// The host's own grant: `svc/plugins`'s event-trigger subscriptions.
    pub grant: Grant,
    /// The node's shared event subscriptions (Task 18).
    pub subs: Arc<Subscriptions>,
    /// `RestartPolicy::plugin()` outside tests.
    pub policy: RestartPolicy,
    /// `grant::GRANT_LIFETIME` outside tests.
    pub grant_lifetime: Duration,
    /// The node's workspace book: plugins read in the person's
    /// workspaces, and write with consent (G6).
    pub workspaces: Arc<dyn WorkspaceFinder>,
    /// Where the plugins' UI mounts and accents go: the state tree's
    /// ephemeral nodes (spec 9.6).
    pub ui: Arc<dyn crate::ui::UiSink>,
    /// Where `Hooks:Coverage` reads how much each hook point sees on a
    /// thread's backend: the catalog's providers (plugin API v3 8.6).
    pub coverage: Arc<dyn h7_plugins_runtime::hooks::CoverageOf>,
}

#[derive(Debug, thiserror::Error)]
pub enum HostError {
    #[error("no plugin is named {0}")]
    // h7-lint: allow(plain-error) the plugin's name, not a message
    Unknown(String),
    #[error("the kernel refused: {0}")]
    Kernel(#[source] KernelError),
    #[error("could not read the plugins folder: {0}")]
    Io(#[from] std::io::Error),
    #[error("the plugin host's address is not valid: {0}")]
    Address(#[from] AddressError),
    #[error("the plugin route is not valid: {0}")]
    Pattern(#[from] PatternError),
    #[error("{} cannot be a dev folder: {why}", dir.display())]
    DevFolder { dir: PathBuf, why: &'static str },
    #[error("{name} already runs from the dev folder {}", dir.display())]
    DevTaken { name: String, dir: PathBuf },
    #[error("{0} is not a plugin the agent wrote")]
    // h7-lint: allow(plain-error) the plugin's name, not a message
    NotAgent(String),
    #[error("the agent's plugin {name} cannot be installed: {why}")]
    AgentPlugin { name: String, why: &'static str },
    #[error("{0} is a plugin the agent wrote")]
    // h7-lint: allow(plain-error) the plugin's name, not a message
    AgentTaken(String),
}

impl Coded for HostError {
    fn code(&self) -> Code {
        match self {
            HostError::Unknown(_) | HostError::NotAgent(_) => PLUGIN_UNKNOWN,
            HostError::DevFolder { .. } | HostError::DevTaken { .. } | HostError::AgentTaken(_) => {
                codes::BAD_ARGUMENT
            }
            HostError::AgentPlugin { .. } => codes::PLUGIN_FOLDER,
            HostError::Kernel(KernelError::Cold { .. }) => codes::BUSY,
            HostError::Kernel(_)
            | HostError::Io(_)
            | HostError::Address(_)
            | HostError::Pattern(_) => INTERNAL,
        }
    }

    fn next_step(&self) -> Option<String> {
        Some(match self {
            HostError::Unknown(_) => "/plugin list shows the plugins".into(),
            HostError::NotAgent(_) => {
                "keep is for plugins the agent wrote; /plugin list shows their agent-written label"
                    .into()
            }
            HostError::Kernel(KernelError::Cold { addr, .. }) => format!(
                "it is held; /plugin reload {} clears the hold",
                addr.id().unwrap_or_default()
            ),
            HostError::Kernel(_) => "try again; h7 bug --with-log if it keeps failing".into(),
            HostError::Io(_) => "check that the plugins folder is readable".into(),
            HostError::Address(_) | HostError::Pattern(_) => "h7 bug --with-log reports it".into(),
            HostError::DevFolder { .. } => {
                "give the folder that holds plugin.toml, as an absolute path".into()
            }
            HostError::AgentPlugin { name, .. } => {
                format!("fix it in plugins/dev/agent/{name}, then ask again")
            }
            HostError::AgentTaken(name) => {
                format!("/plugin remove {name} removes the agent's plugin first")
            }
            HostError::DevTaken { name, .. } => format!(
                "stop the other h7 plugin dev, or take {name} out of [plugins] dev in config.toml"
            ),
        })
    }
}

/// A plugin that does not run: its manifest, or its set, refuses it.
#[derive(Debug, Clone)]
pub(crate) struct Broken {
    pub name: String,
    pub version: String,
    pub code: Code,
    pub message: String,
    pub dir: PathBuf,
    pub origin: Origin,
    pub tier: &'static str,
}

/// Every plugin the host can start, eager, lazy and stopped ones (not the
/// broken ones), with what its manifest offers the catalog, by name.
pub type Listings = Arc<BTreeMap<String, Listing>>;

/// A folder `plugins.dev_add` loaded: its plugin and its watcher.
pub(crate) struct Added {
    pub name: String,
    pub watcher: tokio::task::JoinHandle<()>,
}

/// The prompts an install or a first-use consent waits on, by prompt id
/// (first answer wins), with the choice that means yes.
pub(crate) type Asks = Arc<Mutex<HashMap<String, (&'static str, oneshot::Sender<bool>)>>>;

/// A pack view waiting on the person (plugin API v3 spec 11.3): the
/// folder, what its file proposed, what was asked, and the Prompt node.
pub(crate) struct PackAsk {
    pub root: PathBuf,
    pub proposal: crate::folders::Proposal,
    pub items: Vec<crate::folders::Item>,
    pub addr: Address,
}

/// The pack views waiting on the person, by prompt id.
pub(crate) type Packs = Arc<Mutex<HashMap<String, PackAsk>>>;

/// Numbers the pack prompts of this process.
static PACK_SEQ: AtomicU64 = AtomicU64::new(0);

pub(crate) struct HostState {
    pub kernel: Weak<Kernel>,
    pub node: Address,
    /// `svc/plugins`.
    pub svc: Address,
    pub shared: Arc<Shared>,
    pub installer: Installer,
    pub broken: RwLock<BTreeMap<String, Broken>>,
    /// The plugins started without waiting for a letter.
    pub eager: RwLock<BTreeSet<String>>,
    /// Lazy plugins made eager after start: an event trigger nothing can
    /// fire (an unknown event, a refused subscription).
    pub late_eager: Mutex<BTreeSet<String>>,
    /// Start order, dependencies first (`check_set`).
    pub order: RwLock<Vec<String>>,
    pub home: PathBuf,
    pub notices: Arc<PluginNotices>,
    pub appended: Appended,
    pub grant: Grant,
    pub subs: Arc<Subscriptions>,
    /// Lives here, not in the actor, so a prompt still settles after a
    /// `svc/plugins` restart.
    pub asks: Asks,
    /// The pack views waiting on the person, by prompt id.
    pub packs: Packs,
    /// The folder setting problems already shown, so each shows once.
    pub folder_notes: Mutex<BTreeSet<String>>,
    /// The team pack plugins installing now, by name: a thread opened
    /// meanwhile does not start a second install.
    pub pack_installs: Mutex<BTreeSet<String>>,
    /// `svc/plugins`' context once it started: first-use prompts open in
    /// its log (`first_use`).
    pub svc_ctx: Mutex<Option<Ctx>>,
    /// The restarter's pending wakes: one per plugin.
    pub waking: Mutex<HashSet<String>>,
    /// The plugins a `folder:`, `file:` or `tool:` trigger is waking now:
    /// one wake per plugin, however many thread entries or tool calls fire
    /// it at once.
    pub opening: Mutex<HashSet<String>>,
    /// Held by `reload`, `adopt` and `forget` for their whole run.
    pub manage: tokio::sync::Mutex<()>,
    /// One permit per manage call in flight (`MANAGE_SLOTS`).
    pub slots: Arc<Semaphore>,
    /// Set once `PluginHost::start` has started the eager plugins: a
    /// plugin made eager after that is started by whoever made it eager.
    pub ready: AtomicBool,
    /// The plugins' catalog listings, sent again on every change of the
    /// specs (start, reload, install, update, remove).
    pub listings: watch::Sender<Listings>,
    /// The folders `plugins.dev_add` loaded, by the path it was given.
    pub added: Mutex<BTreeMap<PathBuf, Added>>,
    /// The plugins an update just moved, watched for a failure that rolls
    /// one back (plugin API v3 17.1).
    pub fresh: Fresh,
    /// The revocation feed in force (plugin API v3 spec 17.4).
    pub revoked: Mutex<Revocations>,
    /// Where the feed comes from: the index's source.
    pub feed_source: Arc<dyn Source>,
    /// The keys the feed must verify with: the index's.
    pub feed_keys: Keys,
    /// The revocations already shown, as `<action> <name> <version>`, so
    /// each is raised or logged once.
    pub revoke_seen: Mutex<BTreeSet<String>>,
    /// The agent-written plugins: their book and the requests waiting on
    /// the person (plugin API v3 17.5).
    pub agents: crate::probation::AgentState,
}

/// A claim on waking one plugin from `PluginHost::opened` or
/// `PluginHost::tool_called`, let go when dropped.
struct Opening<'a> {
    state: &'a HostState,
    name: String,
}

impl<'a> Opening<'a> {
    /// None while another claim on `name` is held.
    fn claim(state: &'a HostState, name: &str) -> Option<Self> {
        lock(&state.opening)
            .insert(name.to_string())
            .then(|| Opening {
                state,
                name: name.to_string(),
            })
    }
}

impl Drop for Opening<'_> {
    fn drop(&mut self) {
        lock(&self.state.opening).remove(&self.name);
    }
}

pub(crate) fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn read<T>(l: &RwLock<T>) -> std::sync::RwLockReadGuard<'_, T> {
    l.read().unwrap_or_else(PoisonError::into_inner)
}

pub(crate) fn write<T>(l: &RwLock<T>) -> std::sync::RwLockWriteGuard<'_, T> {
    l.write().unwrap_or_else(PoisonError::into_inner)
}

impl HostState {
    pub fn kernel(&self) -> Result<Arc<Kernel>, HostError> {
        self.kernel
            .upgrade()
            .ok_or(HostError::Kernel(KernelError::Stopped))
    }

    /// `h7://<owner>/<node>/plugin/<name>`; a name that is not a segment
    /// names no plugin.
    pub fn plugin_addr(&self, name: &str) -> Result<Address, HostError> {
        self.node
            .child("plugin", name)
            .map_err(|_| HostError::Unknown(name.to_string()))
    }

    pub fn spec(&self, name: &str) -> Option<PluginSpec> {
        read(&self.shared.specs).get(name).cloned()
    }

    fn knows(&self, name: &str) -> bool {
        read(&self.shared.specs).contains_key(name) || read(&self.broken).contains_key(name)
    }

    /// Where `name`'s files are, from its spec or its broken entry.
    pub(crate) fn source_of(&self, name: &str) -> Option<(PathBuf, Origin, &'static str)> {
        if let Some(s) = read(&self.shared.specs).get(name) {
            return Some((s.dir.clone(), s.origin, s.tier));
        }
        read(&self.broken)
            .get(name)
            .map(|b| (b.dir.clone(), b.origin, b.tier))
    }

    pub fn is_eager(&self, name: &str) -> bool {
        read(&self.eager).contains(name)
    }

    /// Whether `PluginHost::start` has finished starting the eager set.
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// Makes `name` eager for good (until the host starts again).
    pub fn make_eager(&self, name: &str) {
        lock(&self.late_eager).insert(name.to_string());
        self.recompute_eager();
    }

    /// The eager set from the specs, plus the plugins made eager late.
    pub fn recompute_eager(&self) {
        let late = lock(&self.late_eager).clone();
        let eager: BTreeSet<String> = read(&self.shared.specs)
            .values()
            .filter(|s| late.contains(&s.name) || eager_by_manifest(s))
            .map(|s| s.name.clone())
            .collect();
        *write(&self.eager) = eager;
    }

    /// The eager plugins in start order: `check_set`'s order first, then
    /// any added since, by name.
    pub fn eager_in_order(&self) -> Vec<String> {
        let eager = read(&self.eager).clone();
        let order = read(&self.order);
        let mut out: Vec<String> = order
            .iter()
            .filter(|n| eager.contains(*n))
            .cloned()
            .collect();
        let seen: BTreeSet<&String> = order.iter().collect();
        out.extend(eager.iter().filter(|n| !seen.contains(n)).cloned());
        out
    }

    /// Lazy plugins' `folder:` and `file:` triggers: (plugin, triggers),
    /// for the plugins that have any.
    pub fn folder_triggers(&self) -> Vec<(String, Vec<Trigger>)> {
        let eager = read(&self.eager).clone();
        let mut out = Vec::new();
        for s in read(&self.shared.specs).values() {
            if eager.contains(&s.name) {
                continue;
            }
            if let Ok(Load::Lazy(triggers)) = load_of(s) {
                let found: Vec<Trigger> = (triggers.into_iter())
                    .filter(|t| matches!(t, Trigger::File(_) | Trigger::Folder(_)))
                    .collect();
                if !found.is_empty() {
                    out.push((s.name.clone(), found));
                }
            }
        }
        out
    }

    /// Whether `name` waits for its first letter: known to the kernel as
    /// never started (or parked), not held after a stop.
    fn waits(&self, name: &str) -> bool {
        match (self.kernel.upgrade(), self.plugin_addr(name)) {
            (Some(k), Ok(addr)) => matches!(k.presence(&addr), Presence::Parked),
            _ => false,
        }
    }

    /// Whether `name` has an incarnation, loaded or still loading.
    pub(crate) fn is_live(&self, name: &str) -> bool {
        match (self.kernel.upgrade(), self.plugin_addr(name)) {
            (Some(k), Ok(addr)) => matches!(k.presence(&addr), Presence::Live),
            _ => false,
        }
    }

    /// Writes why `name` loads at start to its log, so `/plugin log` and
    /// `h7 plugin dev` show it (plugin API v3 12). A plugin made eager
    /// late already has the fallback's line.
    pub(crate) fn note_start(&self, name: &str) {
        let Some(spec) = self.spec(name) else { return };
        let Some(why) = start_reason(&spec) else {
            return;
        };
        let line = format!("loaded by {}: {why}", Cause::Start);
        self.shared
            .books
            .with(name, |b| b.write(Level::Info, &line));
    }

    /// Lazy plugins' `event:` triggers, as written: (plugin, value).
    pub fn event_triggers(&self) -> Vec<(String, String)> {
        let eager = read(&self.eager).clone();
        let mut out = Vec::new();
        for s in read(&self.shared.specs).values() {
            if eager.contains(&s.name) {
                continue;
            }
            if let Ok(Load::Lazy(triggers)) = load_of(s) {
                for t in triggers {
                    if let Trigger::Event(v) = t {
                        out.push((s.name.clone(), v));
                    }
                }
            }
        }
        out
    }

    /// Sends the listings of the current specs to [`PluginHost::listings`]'s
    /// receivers, when they changed.
    pub(crate) fn send_listings(&self) {
        let now: BTreeMap<String, Listing> = read(&self.shared.specs)
            .values()
            .map(|s| {
                let l = listing(&s.manifest);
                if !l.left_out.is_empty() {
                    tracing::debug!(plugin = %s.name, settings = ?l.left_out, "settings no catalog option kind can hold are not listed");
                }
                (s.name.clone(), l)
            })
            .collect();
        self.listings.send_if_modified(|old| {
            if **old == now {
                return false;
            }
            *old = Arc::new(now);
            true
        });
    }

    fn notice_broken(&self, b: &Broken) {
        notice_broken(&self.notices, &self.node, b);
    }

    /// Puts a freshly read plugin in place: a spec, or a broken entry. A
    /// registry build the revocation feed disables is put in as broken.
    pub(crate) fn place(&self, name: &str, fresh: Result<PluginSpec, Box<Broken>>) {
        let fresh = fresh.and_then(|spec| match self.disabled(&spec) {
            Some(entry) => Err(Box::new(revoked_broken(&spec, &entry))),
            None => Ok(spec),
        });
        match fresh {
            Ok(spec) => {
                write(&self.broken).remove(name);
                write(&self.shared.specs).insert(name.to_string(), spec);
            }
            Err(b) => {
                write(&self.shared.specs).remove(name);
                if b.code == codes::PLUGIN_REVOKED {
                    self.notice_revoked(&b);
                } else {
                    self.notice_broken(&b);
                }
                write(&self.broken).insert(name.to_string(), *b);
            }
        }
        self.send_listings();
    }

    /// The `disable` entry of the feed in force that stops `spec`: only a
    /// registry plugin is stopped. A dev plugin is warned.
    fn disabled(&self, spec: &PluginSpec) -> Option<Entry> {
        if spec.origin != Origin::Registry {
            return None;
        }
        let revoked = lock(&self.revoked);
        let entry = revoked.find(&spec.name, &spec.manifest.version)?;
        (entry.action == Action::Disable).then(|| entry.clone())
    }

    /// The specs the feed in force disables.
    fn disabled_specs(&self) -> Vec<PluginSpec> {
        let specs: Vec<PluginSpec> = read(&self.shared.specs).values().cloned().collect();
        (specs.into_iter())
            .filter(|spec| self.disabled(spec).is_some())
            .collect()
    }

    /// Marks what `action` did to `name` at `version` as shown; false
    /// when it already was.
    fn first_sight(&self, action: Action, name: &str, version: &str) -> bool {
        lock(&self.revoke_seen).insert(seen_key(action, name, version))
    }

    /// Raises `h7/plugin_revoked` for a disabled plugin, once per version,
    /// with the floor as the update when there is one.
    fn notice_revoked(&self, b: &Broken) {
        if !self.first_sight(Action::Disable, &b.name, &b.version) {
            return;
        }
        let line = format!("stopped: {}", b.message);
        self.shared
            .books
            .with(&b.name, |book| book.write(Level::Warn, &line));
        let addr = (self.node.child("plugin", &b.name)).unwrap_or_else(|_| self.node.clone());
        // The floor goes in the words: a notice's next step is the code's.
        let detail = format!(
            "{}: {}; {}",
            b.name,
            b.message,
            self.revoke_next(&b.name, &b.version)
        );
        (self.notices).notice(Notice::kernel(codes::PLUGIN_REVOKED, addr, detail));
    }

    /// The revoked plugins the feed in force no longer disables, as
    /// `(name, version)`: an entry a later feed dropped.
    fn lifted(&self) -> Vec<(String, String)> {
        let broken: Vec<(String, String)> = (read(&self.broken).values())
            .filter(|b| b.code == codes::PLUGIN_REVOKED)
            .map(|b| (b.name.clone(), b.version.clone()))
            .collect();
        let revoked = lock(&self.revoked);
        (broken.into_iter())
            .filter(|(name, version)| {
                let entry = Version::parse(version)
                    .ok()
                    .and_then(|v| revoked.find(name, &v));
                entry.is_none_or(|e| e.action != Action::Disable)
            })
            .collect()
    }

    /// What the person can do about a revoked `name` at `version`.
    fn revoke_next(&self, name: &str, version: &str) -> String {
        let entry = Version::parse(version)
            .ok()
            .and_then(|v| lock(&self.revoked).find(name, &v).cloned());
        entry.map_or_else(|| BROKEN_NEXT.to_string(), |e| e.next_step())
    }

    /// The trust card of `spec` (plugin API v3 17.3): what its grant
    /// holds, and what the index checked of its build, as its lock entry
    /// kept it.
    fn card(&self, spec: &PluginSpec, installed: Option<&lockfile::Lock>) -> TrustCard {
        // A registry plugin is held to its tier's scopes, as it runs.
        let dev = spec.origin == Origin::Dev;
        let tier = (!dev).then_some(spec.tier);
        let uses = catalog::uses_for(&spec.manifest, h7_services_api::registry::GRANTS, tier)
            .unwrap_or_default();
        // An agent-written plugin holds only the switches turned on.
        let uses = match &spec.agent {
            Some(agent) => crate::probation::allowed(uses, &agent.on),
            None => uses,
        };
        let shipped = Shipped::read(&spec.dir).unwrap_or_default();
        let held = Held::of(&spec.manifest, &uses).with_presets(&shipped);
        let entry = (installed.and_then(|l| l.plugins.get(&spec.name))).filter(|_| !dev);
        let checks = Checks::from_value(entry.and_then(|e| e.other.get(Checks::KEY)));
        let revoked = lock(&self.revoked)
            .find(&spec.name, &spec.manifest.version)
            .is_some();
        let mut card = TrustCard::build(&Facts {
            manifest: &spec.manifest,
            held: &held,
            shipped: &shipped,
            since: None,
            tier: if dev { "" } else { spec.tier },
            checks: &checks,
            dev,
            revoked,
        });
        if spec.agent.is_some() {
            card.labels.push(crate::trust_card::AGENT.to_string());
        }
        card
    }

    /// What the feed says about `spec`, as health items for `/plugin`
    /// (plugin API v3 spec 17.4): a `warn` entry, any entry for a dev
    /// plugin, and for a registry plugin a feed that was refused or is
    /// stale.
    fn revocation_items(&self, spec: &PluginSpec) -> Vec<HealthItem> {
        let revoked = lock(&self.revoked);
        let mut out = Vec::new();
        if let Some(entry) = revoked.find(&spec.name, &spec.manifest.version) {
            // A dev folder cannot be updated from the registry.
            let next = if spec.origin == Origin::Dev {
                entry.dev_next_step()
            } else {
                entry.next_step()
            };
            out.push(revoke_item(
                format!(
                    "version {} is revoked: {}",
                    spec.manifest.version, entry.reason
                ),
                next,
                Some(codes::PLUGIN_REVOKED),
            ));
        }
        if spec.origin != Origin::Registry {
            return out;
        }
        if let Some(why) = revoked.refused() {
            let code = matches!(why, Refused::Unsigned(_)).then_some(codes::REGISTRY_SIGNATURE);
            out.push(revoke_item(
                format!("the revocation feed was refused: {why}"),
                "the last good feed stays in force; h7 bug reports it if this lasts".into(),
                code,
            ));
        }
        if revoked.stale()
            && let Some(feed) = revoked.feed()
        {
            out.push(revoke_item(
                format!(
                    "the revocation feed is stale: it expired at {}; it stays in force",
                    feed.expires
                ),
                "check the network: H7 fetches the feed every 6 hours".into(),
                None,
            ));
        }
        out
    }
}

/// The plugin host. Cheap to clone.
#[derive(Clone)]
pub struct PluginHost(pub(crate) Arc<HostState>);

impl PluginHost {
    /// Reads every plugin, registers `plugin/*` and `svc/plugins`, starts
    /// `svc/plugins` (it opens the event-trigger subscriptions) and then
    /// every eager plugin, dependencies first, and starts the restarter.
    /// One plugin that the kernel cannot start is logged and skipped; only
    /// a stopped kernel ends the start.
    ///
    /// The host keeps `kernel` weakly: the caller keeps its own `Arc`.
    pub async fn start(
        kernel: &Arc<Kernel>,
        cfg: PluginHostConfig,
    ) -> Result<PluginHost, HostError> {
        let svc = cfg.node.child("svc", "plugins")?;
        let pattern = AddrPattern::parse("plugin/*", &cfg.node)?;
        let (home, dev, h7) = (cfg.home.clone(), cfg.dev.clone(), cfg.h7.clone());
        let found = tokio::task::spawn_blocking(move || read_all(&home, &dev, &h7))
            .await
            .map_err(std::io::Error::other)??;
        for b in found.broken.values() {
            notice_broken(&cfg.notices, &cfg.node, b);
        }
        let first_use = Arc::new(crate::first_use::FirstUseDesk::default());
        let shared = Arc::new(Shared {
            owner: cfg.owner.clone(),
            key: Arc::clone(&cfg.key),
            pool: Arc::new(Pool::new(cfg.workers)),
            budgets: cfg.budgets,
            plugin_agents: cfg.plugin_agents,
            specs: Arc::new(RwLock::new(found.specs)),
            books: cfg.books.clone(),
            appended: Arc::clone(&cfg.appended),
            life: life_hook(Arc::clone(&cfg.subs), svc.clone(), cfg.notices.clone()),
            about: cfg.about.clone(),
            grant_lifetime: cfg.grant_lifetime,
            workspaces: Arc::clone(&cfg.workspaces),
            ui: Arc::clone(&cfg.ui),
            secrets_file: Some(cfg.home.join("secrets.toml")),
            settings: Arc::new(crate::settings::SettingsBook::new(Some(cfg.home.clone()))),
            first_use: Arc::clone(&first_use) as Arc<dyn crate::first_use::FirstUse>,
            intents: Arc::default(),
            notices: cfg.notices.clone(),
            hooks: Arc::default(),
            coverage: Arc::clone(&cfg.coverage),
            tools: Arc::default(),
            health: Arc::default(),
            jobs: Arc::default(),
            threads: crate::events::Threads::default(),
        });
        // It finishes a swap a crash interrupted: file work, off the workers.
        let (home, source, keys, h7) = (cfg.home.clone(), cfg.source, cfg.keys, cfg.h7);
        let (feed_source, feed_keys) = (Arc::clone(&source), keys.clone());
        let installer =
            tokio::task::spawn_blocking(move || Installer::new(&home, source, keys, h7))
                .await
                .map_err(std::io::Error::other)?;
        // The feed kept from the last run is in force until a fetch.
        let (home, k) = (cfg.home.clone(), feed_keys.clone());
        let revoked =
            tokio::task::spawn_blocking(move || Revocations::load(Some(home.as_path()), &k))
                .await
                .map_err(std::io::Error::other)?;
        let agents = crate::probation::AgentState::new(crate::probation::Book::load(&cfg.home));
        let state = Arc::new(HostState {
            kernel: Arc::downgrade(kernel),
            node: cfg.node.clone(),
            svc: svc.clone(),
            shared: Arc::clone(&shared),
            installer,
            broken: RwLock::new(found.broken),
            eager: RwLock::default(),
            late_eager: Mutex::default(),
            order: RwLock::new(found.order),
            home: cfg.home,
            notices: cfg.notices,
            appended: cfg.appended,
            grant: cfg.grant,
            subs: cfg.subs,
            asks: Arc::default(),
            packs: Arc::default(),
            folder_notes: Mutex::default(),
            pack_installs: Mutex::default(),
            svc_ctx: Mutex::default(),
            waking: Mutex::default(),
            opening: Mutex::default(),
            manage: tokio::sync::Mutex::new(()),
            slots: Arc::new(Semaphore::new(MANAGE_SLOTS)),
            ready: AtomicBool::new(false),
            listings: watch::Sender::new(Arc::default()),
            added: Mutex::default(),
            fresh: Fresh::default(),
            revoked: Mutex::new(revoked),
            feed_source,
            feed_keys,
            revoke_seen: Mutex::default(),
            agents,
        });
        first_use.attach(&state);
        // A failed load or red health of a fresh update rolls it back.
        shared
            .health
            .set_failures(Arc::new(Rollbacks(Arc::downgrade(&state))));
        // What the kept feed disables does not start.
        for spec in state.disabled_specs() {
            let name = spec.name.clone();
            state.place(&name, Ok(spec));
        }
        // A call to a lazy plugin's tool wakes it through the host.
        shared.tools.attach(Arc::downgrade(&state));
        // A problem the first `Settings:For` read of a folder finds is
        // shown as a folder change's is.
        let weak = Arc::downgrade(&state);
        shared
            .settings
            .set_notes(Arc::new(move |plugin: &str, line: &str| {
                if let Some(state) = weak.upgrade() {
                    PluginHost(state).note_folder(Some(plugin), line);
                }
            }));
        state.send_listings();
        state.recompute_eager();
        kernel.register_with(pattern, Arc::new(PluginFactory { shared }), cfg.policy);
        kernel.register(
            AddrPattern::exact(&svc),
            Arc::new(crate::service::Factory(Arc::clone(&state))),
        );
        kernel.ensure(&svc).await.map_err(HostError::Kernel)?;
        // svc/plugins's start may have made some lazy plugins eager.
        state.recompute_eager();
        // From here, a plugin made eager late (a later `svc/plugins` start
        // whose trigger fails) is started where it is made eager.
        state.ready.store(true, Ordering::Release);
        let host = PluginHost(state);
        for name in host.0.eager_in_order() {
            host.0.note_start(&name);
            match host.ensure_plugin(&name).await {
                Ok(()) => {}
                Err(HostError::Kernel(KernelError::Stopped)) => {
                    return Err(HostError::Kernel(KernelError::Stopped));
                }
                // One plugin's Spawn, NoRoute or Park error stops only it.
                Err(e) => tracing::warn!(plugin = %name, error = %e, "starting a plugin failed"),
            }
        }
        tokio::spawn(restarter(Arc::downgrade(&host.0)));
        tokio::spawn(revocation_watch(Arc::downgrade(&host.0)));
        folders::spawn_watch(Arc::downgrade(&host.0));
        crate::probation::spawn_watch(Arc::downgrade(&host.0));
        Ok(host)
    }

    /// Sends the plugins' intents through `sink` from now on: the
    /// gateway's `deliver` (contract spec 5.5). Until it is set, every
    /// intent that is not part of a reply fails `h7/intent_caller_gone`.
    pub fn set_intent_sink(&self, sink: Arc<dyn crate::ui::IntentSink>) {
        self.0.shared.intents.set_sink(sink);
    }

    /// Who holds each hook point, and the way to run one plugin's
    /// handler (plugin API v3 8.3).
    pub fn hooks(&self) -> Arc<crate::hooks::HookRegistry> {
        Arc::clone(&self.0.shared.hooks)
    }

    /// The running plugins that give tools: the tools service's runner
    /// calls them through it (plugin API v3 14.1).
    pub fn tools(&self) -> Arc<crate::tools::ToolRegistry> {
        Arc::clone(&self.0.shared.tools)
    }

    /// The running plugins that declare jobs: scheduled runs reach them
    /// through it (plugin API v3 23.5).
    pub fn jobs(&self) -> Arc<crate::schedule::JobRegistry> {
        Arc::clone(&self.0.shared.jobs)
    }

    /// Whether `name`'s jobs may fire now: it is known and running, or a
    /// lazy plugin waiting for its first letter. A plugin held or parked
    /// after a stop, being parked, or removed may not.
    pub fn job_live(&self, name: &str) -> bool {
        let s = &self.0;
        if s.spec(name).is_none() {
            return false;
        }
        let (Some(kernel), Ok(addr)) = (s.kernel.upgrade(), s.plugin_addr(name)) else {
            return false;
        };
        match kernel.presence(&addr) {
            Presence::Live => true,
            Presence::Parked => !s.shared.books.with(name, |b| b.halted()),
            Presence::Parking | Presence::Cold { .. } => false,
        }
    }

    /// A job of `name` is due: a lazy `name` that waits is woken by it
    /// (its derived trigger `schedule:<job>`, plugin API v3 12), and the
    /// trigger goes to its log. Waits for the start.
    pub async fn wake_for_job(&self, name: &str, job: &str) {
        if !self.0.waits(name) {
            return;
        }
        let line = format!(
            "loaded by {}",
            Cause::Trigger(Trigger::Schedule(job.to_string()))
        );
        self.note(name, Level::Info, &line);
        if let Err(e) = self.ensure_plugin(name).await {
            tracing::warn!(plugin = %name, error = %e, "waking a plugin for its job failed");
        }
    }

    /// Writes `line` to `name`'s log.
    pub(crate) fn note(&self, name: &str, level: Level, line: &str) {
        self.0.shared.books.with(name, |b| b.write(level, line));
    }

    /// Plugins read typed thread events (`Threads.Events`) from `source`
    /// from now on. Until it is set, they get none.
    pub fn set_threads(&self, source: Arc<dyn crate::events::ThreadSource>) {
        self.0.shared.threads.set(source);
    }

    /// What windows say back reaches the plugins through this: a decline
    /// (`Intents::declined`), a closed view (`Intents::closed`) and an
    /// ended session (`Intents::ended`). The server hands it to the
    /// gateway; it holds no host, so the host still goes when it stops.
    pub fn intents(&self) -> Arc<crate::ui::Intents> {
        Arc::clone(&self.0.shared.intents)
    }

    /// The catalog listings of every plugin the host can start, now and on
    /// each change. The sender lives as long as the host: `changed()` fails
    /// once the host is gone.
    pub fn listings(&self) -> watch::Receiver<Listings> {
        self.0.listings.subscribe()
    }

    /// Every plugin, broken ones too, by name. Each that has a spec
    /// carries its trust card (plugin API v3 17.3).
    pub fn list(&self) -> Vec<PluginInfo> {
        let s = &self.0;
        let kernel = s.kernel.upgrade();
        let installed = lockfile::read(&s.home).ok();
        let mut out: BTreeMap<String, PluginInfo> = read(&s.shared.specs)
            .values()
            .map(|spec| {
                let mut i = info(s, kernel.as_deref(), spec);
                i.card = Some(s.card(spec, installed.as_ref()).to_pb());
                (spec.name.clone(), i)
            })
            .collect();
        for b in read(&s.broken).values() {
            out.entry(b.name.clone()).or_insert_with(|| {
                // A revoked one offers the floor as the update.
                let next = if b.code == codes::PLUGIN_REVOKED {
                    s.revoke_next(&b.name, &b.version)
                } else {
                    next_of_broken(b.code).to_string()
                };
                let problem = plugin_problem(&b.name, b.code.as_str(), &b.message, &next, "");
                PluginInfo {
                    name: b.name.clone(),
                    version: b.version.clone(),
                    status: "broken".into(),
                    origin: origin_str(b.origin).into(),
                    code: legacy_code(b.code.as_str()).to_string(),
                    // The old message follows the shown envelope.
                    message: problem.message.clone(),
                    next,
                    problem: Some(problem),
                    ..PluginInfo::default()
                }
            });
        }
        out.into_values().collect()
    }

    /// Runs health() now on `name`, or on every running plugin when it is
    /// None, each with its deadline (plugin API v3 16.3), then lists them
    /// as [`PluginHost::list`] does: only `name` when it is set. A plugin
    /// that is not running is listed as it is; it is not started for it.
    pub async fn health(&self, name: Option<&str>) -> Result<Vec<PluginInfo>, HostError> {
        let names: Vec<String> = match name {
            Some(n) if !self.0.knows(n) => return Err(HostError::Unknown(n.to_string())),
            Some(n) => vec![n.to_string()],
            None => read(&self.0.shared.specs).keys().cloned().collect(),
        };
        let mut runs = tokio::task::JoinSet::new();
        for n in names {
            let registry = Arc::clone(&self.0.shared.health);
            runs.spawn(async move { registry.check(&n).await });
        }
        while runs.join_next().await.is_some() {}
        let list = self.list();
        Ok(match name {
            Some(n) => list.into_iter().filter(|p| p.name == n).collect(),
            None => list,
        })
    }

    /// Fetches the revocation feed now and applies it (plugin API v3 spec
    /// 17.4), as the host does at start and every 6 hours. What the fetch
    /// gave: None when it could not fetch (offline), and the feed in force
    /// stays.
    pub async fn check_revocations(&self) -> Option<Offered> {
        let fetched = fetch_feed(Arc::clone(&self.0.feed_source)).await;
        self.take_revocations(fetched).await
    }

    /// Offers what a feed fetch gave to the feed in force, then applies
    /// the feed in force: the second half of
    /// [`PluginHost::check_revocations`].
    async fn take_revocations(&self, fetched: Fetched) -> Option<Offered> {
        let offered = match fetched {
            Some(Ok((bytes, sig))) => {
                let state = Arc::clone(&self.0);
                let offer = move || lock(&state.revoked).offer(&bytes, &sig, &state.feed_keys);
                tokio::task::spawn_blocking(offer).await.ok()
            }
            Some(Err(why)) => {
                tracing::debug!(error = %why, "the revocation feed was not fetched; the one in force stays");
                None
            }
            None => None,
        };
        if let Some(Offered::Refused(why)) = &offered {
            tracing::warn!(error = %why, "the revocation feed was refused; the one in force stays");
        }
        self.apply_revocations().await;
        offered
    }

    /// Applies the feed in force: each registry plugin a `disable` entry
    /// names is stopped and marked broken, never deleted, and one the
    /// feed no longer names runs again. A `warn` entry, or any entry for
    /// a dev plugin, goes to the plugin's log once.
    async fn apply_revocations(&self) {
        let s = &self.0;
        {
            let _manage = s.manage.lock().await;
            let hit = s.disabled_specs();
            for spec in &hit {
                let name = spec.name.clone();
                s.place(&name, Ok(spec.clone()));
                let (Ok(kernel), Ok(addr)) = (s.kernel(), s.plugin_addr(&name)) else {
                    continue;
                };
                let parking = s.shared.hooks.parking(&name);
                if matches!(kernel.presence(&addr), Presence::Live | Presence::Parking)
                    && let Err(e) = kernel.park(&addr).await
                {
                    tracing::warn!(plugin = %name, error = %e, "parking a revoked plugin failed");
                }
                drop(parking);
                s.shared.hooks.forget(&name);
                s.shared.tools.forget(&name);
            }
            if !hit.is_empty() {
                s.recompute_eager();
                crate::service::retrigger(s);
            }
        }
        // A revocation a later feed lifted: the folder is read again and
        // the plugin runs. A new revocation of it raises a new notice.
        for (name, version) in s.lifted() {
            lock(&s.revoke_seen).remove(&seen_key(Action::Disable, &name, &version));
            if let Err(e) = self.reload(&name).await {
                tracing::warn!(plugin = %name, error = %e, "reloading a plugin no longer revoked failed");
            }
        }
        // The specs first, then the feed: `info` takes them in that order.
        let specs: Vec<PluginSpec> = read(&s.shared.specs).values().cloned().collect();
        let warned: Vec<(String, String, String)> = {
            let revoked = lock(&s.revoked);
            (specs.iter())
                .filter_map(|spec| {
                    let entry = revoked.find(&spec.name, &spec.manifest.version)?;
                    let version = spec.manifest.version.to_string();
                    Some((spec.name.clone(), version, entry.reason.clone()))
                })
                .collect()
        };
        for (name, version, reason) in warned {
            if s.first_sight(Action::Warn, &name, &version) {
                let line = format!("version {version} is revoked: {reason}");
                self.note(&name, Level::Warn, &line);
            }
        }
    }

    /// Reads `name`'s folder again, revives it (its hold and restart count
    /// start over), parks the running incarnation and starts it again if
    /// it is eager. A lazy plugin starts on its next letter.
    pub async fn reload(&self, name: &str) -> Result<(), HostError> {
        let s = &self.0;
        let _manage = s.manage.lock().await;
        let (dir, origin, tier) = s
            .source_of(name)
            .ok_or_else(|| HostError::Unknown(name.to_string()))?;
        let addr = s.plugin_addr(name)?;
        let kernel = s.kernel()?;
        // The lock again: the person may have taken their consents back.
        // An installed folder the lock does not name agreed to nothing.
        // A fork keeps the answers it was given while loaded.
        let kept = s
            .spec(name)
            .filter(|spec| spec.origin == Origin::Dev && spec.consents.may_ask)
            .map(|spec| spec.consents);
        let home = s.home.clone();
        let (folder, name_of) = (dir, name.to_string());
        let fresh = tokio::task::spawn_blocking(move || {
            // An agent-written plugin is read again from the copy its book
            // names, with the switches the person turned on.
            if let Some(fresh) = crate::probation::reread(&home, &name_of, &folder) {
                return fresh;
            }
            let consents = match origin {
                Origin::Registry => tiers_of(&home)
                    .remove(&name_of)
                    .map(|(_, c)| c)
                    .unwrap_or_default(),
                Origin::Dev => match dev_consents(&folder) {
                    fork if fork.may_ask => kept.unwrap_or(fork),
                    other => other,
                },
            };
            read_one(&folder, origin, tier, consents)
        })
        .await
        .map_err(std::io::Error::other)?;
        let fresh = fresh.and_then(|spec| renamed(name, spec));
        s.place(name, fresh);
        let books = &s.shared.books;
        let_go(&kernel, &addr, books.with(name, |b| b.halted())).await;
        books.revived(name);
        s.shared.hooks.forget(name);
        kernel.revive(&addr);
        let parking = s.shared.hooks.parking(name);
        kernel.park(&addr).await.map_err(HostError::Kernel)?;
        drop(parking);
        // Its tools are offered again: a lazy one's before it loads.
        s.shared.tools.forget(name);
        // A stop during the park is cleared too.
        kernel.revive(&addr);
        drop(kernel);
        s.recompute_eager();
        // Its `[load] on` may have changed, and a fired trigger is gone.
        crate::service::retrigger(s);
        if s.is_eager(name) {
            s.note_start(name);
            self.ensure_plugin(name).await?;
        }
        Ok(())
    }

    /// `name`'s settings file was saved (`config.plugin_settings_saved`):
    /// a running `name` reads the new values in place and
    /// `Settings.Changed` fires, or it reloads when a changed setting is
    /// declared `reload = true`. Each saved value not used writes a
    /// warning to its log. A plugin that is not running reads the file
    /// when it starts.
    pub async fn settings_saved(&self, name: &str) {
        let s = &self.0;
        let Some(spec) = s.spec(name) else { return };
        if spec.manifest.settings.is_empty() {
            return;
        }
        let book = Arc::clone(&s.shared.settings);
        let (home, manifest) = (book.home().map(Path::to_path_buf), spec.manifest.clone());
        let Ok(loaded) =
            tokio::task::spawn_blocking(move || crate::settings::load(&manifest, home.as_deref()))
                .await
        else {
            return;
        };
        let Some(changed) = book.differ(name, &loaded.values) else {
            return;
        };
        s.shared.books.with(name, |b| {
            for w in &loaded.warnings {
                b.write(Level::Warn, w);
            }
        });
        let reload =
            (spec.manifest.settings.iter()).any(|st| st.reload && changed.contains(&st.key));
        if reload {
            if let Err(e) = self.reload(name).await {
                tracing::warn!(plugin = %name, error = %e, "reloading a plugin for its settings failed");
            }
            return;
        }
        if let Some((inc, ctx)) = book.apply(name, &loaded.values) {
            crate::actor::wake_settings(&ctx, inc);
        }
    }

    /// The repo roots whose folder file the host watches.
    pub fn folder_roots(&self) -> Vec<PathBuf> {
        self.0.shared.settings.folder_roots()
    }

    /// A thread opened in `dir` (plugin API v3 spec 11.3). The host watches
    /// the `.h7/config.toml` of its repo from now on. When the file
    /// proposes values the person has not answered, the window `caller`
    /// names (the most recent one when `None`) gets one pack view.
    pub async fn open_folder(&self, dir: &Path, caller: Option<String>) {
        let (dir, home) = (dir.to_path_buf(), self.0.home.clone());
        let read = tokio::task::spawn_blocking(move || {
            let root = folders::repo_root(&dir)?;
            let folder = Folder::read(&root, Some(&home));
            Some((root, folder))
        })
        .await;
        if let Ok(Some((root, folder))) = read {
            self.folder_is(&root, folder, caller).await;
        }
    }

    /// Each thread's folder and the setting values it sets for itself,
    /// by thread address (plugin API v3 spec 11.2); a thread left out is
    /// gone. The running plugins' `Settings:For(thread)` views take them,
    /// and `Settings.Changed` fires for each value that changed.
    pub async fn threads_are(&self, now: BTreeMap<String, crate::settings::ThreadInfo>) {
        let book = Arc::clone(&self.0.shared.settings);
        // The first read of a thread's folder reads its files.
        let wakes = tokio::task::spawn_blocking(move || book.threads_are(now)).await;
        for w in wakes.unwrap_or_default() {
            crate::actor::wake_settings(&w.ctx, w.inc);
        }
    }

    /// The folder file at `root`, or its pack lock, changed: the running
    /// plugins read the new values, and a change to a gated value asks
    /// again, showing only what changed.
    pub async fn folder_changed(&self, root: &Path) {
        let (r, home) = (root.to_path_buf(), self.0.home.clone());
        let read = tokio::task::spawn_blocking(move || Folder::read(&r, Some(&home))).await;
        if let Ok(folder) = read {
            self.folder_is(root, folder, None).await;
        }
    }

    async fn folder_is(&self, root: &Path, folder: Folder, caller: Option<String>) {
        let s = &self.0;
        if let Some(why) = &folder.proposal.problem {
            self.note_folder(None, &format!("{}: {why}", root.display()));
        }
        for w in s.shared.settings.folder_set(root, folder.clone()) {
            crate::actor::wake_settings(&w.ctx, w.inc);
        }
        // An accepted value that does not apply is shown whether or not
        // the plugin read the folder yet.
        let refused: Vec<(String, Vec<String>)> = read(&s.shared.specs)
            .iter()
            .map(|(name, spec)| {
                let lines = crate::settings::folder_layer(name, &spec.manifest.settings, &folder).1;
                (name.clone(), lines)
            })
            .collect();
        for (plugin, lines) in refused {
            for line in lines {
                self.note_folder(Some(&plugin), &line);
            }
        }
        self.ask_pack(root, &folder, caller).await;
    }

    /// Shows a folder or thread setting problem once: in the plugin's log
    /// and as an `h7/plugin_setting_invalid` notice (class `config`).
    fn note_folder(&self, plugin: Option<&str>, line: &str) {
        let s = &self.0;
        let key = format!("{}\n{line}", plugin.unwrap_or_default());
        if !lock(&s.folder_notes).insert(key) {
            return;
        }
        let addr = match plugin {
            Some(p) => {
                s.shared.books.with(p, |b| b.write(Level::Warn, line));
                s.node.child("plugin", p).unwrap_or_else(|_| s.node.clone())
            }
            None => s.svc.clone(),
        };
        let message = match plugin {
            Some(p) => format!("{p}: {line}"),
            None => line.to_string(),
        };
        s.shared.notices.notice(Notice::new(
            codes::PLUGIN_SETTING_INVALID.as_str(),
            addr,
            message,
            if line.starts_with("the thread sets") {
                "set the chat's value again, or reset it"
            } else if line.contains(".h7/plugins.lock") {
                "ask the repo to fix .h7/plugins.lock, or install the plugin by hand"
            } else {
                "fix the value in the folder's .h7/config.toml"
            },
        ));
    }

    /// Shows the refused values among `items`, never the value itself. A
    /// value for a plugin that is not installed is not a problem: it waits.
    fn note_refused(&self, root: &Path, items: &[folders::Item]) {
        let settings = items.iter().filter(|it| it.kind == ItemKind::Setting);
        for it in settings.filter(|it| it.refused.is_some()) {
            let installed = read(&self.0.shared.specs).contains_key(&it.plugin);
            let setting = self.setting_of(&it.plugin, &it.key);
            let Some(why) = folders::quiet_refusal(&it.id, &it.value, setting.as_ref()) else {
                continue;
            };
            let line = format!(".h7/config.toml sets {}, which is not used: {why}", it.id);
            if installed {
                self.note_folder(Some(&it.plugin), &line);
            } else if !it.id.contains('/') {
                self.note_folder(None, &format!("{}: {line}", root.display()));
            }
        }
        // A team pack's plugin or rule that is never used (spec 17.7). One
        // already in place is not a problem.
        let pack = items.iter().filter(|it| it.kind != ItemKind::Setting);
        for it in pack.filter(|it| !it.in_place) {
            let Some(why) = &it.refused else {
                continue;
            };
            let line = if it.kind == ItemKind::Plugin {
                format!(
                    ".h7/plugins.lock names {}, which is not installed: {why}",
                    it.key
                )
            } else {
                format!(
                    ".h7/config.toml has the rule {}, which is not used: {why}",
                    folders::label_of(it)
                )
            };
            self.note_folder(None, &format!("{}: {line}", root.display()));
        }
    }

    /// The setting `key` of the installed plugin `plugin`.
    fn setting_of(&self, plugin: &str, key: &str) -> Option<Setting> {
        let specs = read(&self.0.shared.specs);
        let spec = specs.get(plugin)?;
        spec.manifest
            .settings
            .iter()
            .find(|s| s.key == key)
            .cloned()
    }

    /// What is installed of a team pack's plugin `name` (spec 17.7), given
    /// the lock `installed`.
    fn have(&self, name: &str, installed: Option<&lockfile::Lock>) -> crate::packs::Have {
        use crate::packs::Have;
        if self
            .spec(name)
            .is_some_and(|spec| spec.origin == Origin::Dev)
        {
            return Have::Own;
        }
        match installed.and_then(|l| l.plugins.get(name)) {
            Some(e) => Have::Registry(e.version.clone()),
            None if lockfile::plugins_dir(&self.0.home).join(name).exists() => Have::Own,
            None => Have::None,
        }
    }

    /// Opens the pack view for `folder` at `root` when its file proposes
    /// values the person has not answered and one of them could apply:
    /// settings, and a team pack's plugins and rules (spec 17.7). Only the
    /// values that changed since the last answer are listed.
    async fn ask_pack(&self, root: &Path, folder: &Folder, caller: Option<String>) {
        let s = &self.0;
        let p = &folder.proposal;
        if p.hash.is_none() {
            return;
        }
        if lock(&s.packs).values().any(|a| a.root == root) {
            return;
        }
        let setting = |plugin: &str, key: &str| self.setting_of(plugin, key);
        let mut items = folders::review(p, folder.answered.as_ref(), &setting);
        if !p.pack.is_empty() {
            let home = s.home.clone();
            let installed = tokio::task::spawn_blocking(move || lockfile::read(&home).ok())
                .await
                .ok()
                .flatten();
            let have = |name: &str| self.have(name, installed.as_ref());
            let mut pack = crate::packs::review(p, folder.answered.as_ref(), &have);
            for it in pack.iter_mut().filter(|it| it.kind == ItemKind::Plugin) {
                self.with_card(it, installed.as_ref());
            }
            items.extend(pack);
            // An accepted plugin not in place at the pack's version installs
            // now, so one that did not install before is tried again.
            let missing: Vec<crate::packs::PackPlugin> =
                crate::packs::accepted_plugins(p, folder.answered.as_ref())
                    .into_iter()
                    .filter(|pp| match have(&pp.name) {
                        crate::packs::Have::None => true,
                        crate::packs::Have::Registry(v) => v != pp.version.to_string(),
                        crate::packs::Have::Own => false,
                    })
                    .collect();
            if !missing.is_empty() {
                // Off this call: each install asks through a prompt this
                // service answers.
                let (host, root) = (self.clone(), root.to_path_buf());
                tokio::spawn(async move { host.install_pack(&root, missing).await });
            }
        }
        if !folders::worth_asking(&items) {
            // Nothing the person could accept (a value went, or only
            // refused ones changed): show why, and note the new file. A
            // refused value stays unanswered, so it is asked once it could
            // apply.
            self.note_refused(root, &items);
            let answered = folder.answered.as_ref().map(|a| a.hash.as_str());
            if answered == p.hash.as_deref() {
                return;
            }
            let (home, r, p) = (s.home.clone(), root.to_path_buf(), p.clone());
            let saved = tokio::task::spawn_blocking(move || {
                let mut trust = folders::Trust::load(&home);
                trust.seen(&r, &p);
                trust.save(&home)
            })
            .await;
            if !matches!(saved, Ok(Ok(()))) {
                tracing::warn!(folder = %root.display(), "{} was not saved", folders::TRUST_FILE);
            }
            return;
        }
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
            .unwrap_or(0);
        let id = format!("pack-{now}-{}", PACK_SEQ.fetch_add(1, Ordering::Relaxed));
        let Ok(addr) = s.svc.child("prompt", &id) else {
            return;
        };
        let team = items.iter().any(|it| it.kind != ItemKind::Setting);
        let question = if team {
            format!(
                "{} proposes a team pack. Accept the parts H7 should use; nothing installs or applies until you do.",
                root.display()
            )
        } else {
            format!(
                "{} sets these for its folder. Accept the ones H7 should use.",
                root.display()
            )
        };
        let ask = i::Ask {
            prompt: addr.to_string(),
            form: i::AskForm::Multi as i32,
            question,
            choices: items
                .iter()
                .map(|it| i::AskChoice {
                    id: it.id.clone(),
                    label: folders::label_of(it),
                    detail: Some(folders::detail_of(it)),
                    group: Some(it.plugin.clone()),
                    keywords: vec![it.key.clone()],
                })
                .collect(),
            ..Default::default()
        };
        let wait = u64::try_from(PACK_WAIT.as_millis()).unwrap_or(u64::MAX);
        let mut props = crate::ui::prompt_props(&ask, None, now.saturating_add(wait));
        // A refused value is listed, greyed, but cannot be picked.
        let open: Vec<Value> = (items.iter())
            .filter(|it| it.refused.is_none())
            .map(|it| Value::Str(it.id.clone()))
            .collect();
        for (k, v) in props.iter_mut() {
            if *k == "choices" {
                *v = Value::List(open.clone());
            }
        }
        lock(&s.packs).insert(
            id.clone(),
            PackAsk {
                root: root.to_path_buf(),
                proposal: p.clone(),
                items,
                addr: addr.clone(),
            },
        );
        s.shared.ui.set(&addr, props);
        let intent = i::Intent {
            id: format!("server:{id}"),
            kind: i::IntentKind::Open as i32,
            from: "server".into(),
            view: Some(i::View {
                kind: i::ViewKind::Pack as i32,
                prompt: Some(addr.to_string()),
                ..i::View::default()
            }),
            sent_ms: now,
            ..i::Intent::default()
        };
        let target = i::Target { caller, all: false };
        if let Err(e) = s.shared.intents.deliver(intent, target) {
            // No window now (at startup, say): nothing waits, so the next
            // thread opened in the folder asks again.
            tracing::info!(folder = %root.display(), error = %e.message, "the pack view found no window");
            lock(&s.packs).remove(&id);
            s.shared.ui.remove(&addr);
        }
    }

    /// The person answered the pack prompt `id` (`svc/plugins`' `reply`):
    /// `answer` is the JSON list of the ids accepted; `None` when it timed
    /// out. False when `id` is no pack prompt.
    pub(crate) async fn pack_answered(&self, id: &str, answer: Option<&str>) -> bool {
        let s = &self.0;
        let Some(ask) = lock(&s.packs).remove(id) else {
            return false;
        };
        let state = if answer.is_some() {
            h7_services_api::pb::tree::PromptState::Answered
        } else {
            h7_services_api::pb::tree::PromptState::TimedOut
        };
        let status = if answer.is_some() {
            "answered"
        } else {
            "timed_out"
        };
        s.shared.ui.set(
            &ask.addr,
            vec![
                ("state", Value::I64(i64::from(state as i32))),
                ("status", Value::Str(status.into())),
            ],
        );
        s.shared.ui.remove(&ask.addr);
        // Nobody answered: nothing is recorded, so the next thread asks.
        let Some(answer) = answer else {
            return true;
        };
        let accepted: BTreeSet<String> = serde_json::from_str::<Vec<String>>(answer)
            .unwrap_or_default()
            .into_iter()
            .collect();
        let (home, root) = (s.home.clone(), ask.root.clone());
        let saved = tokio::task::spawn_blocking(move || {
            let mut trust = folders::Trust::load(&home);
            trust.record(&ask.root, &ask.proposal, &ask.items, &accepted);
            trust.save(&home)
        })
        .await;
        if !matches!(saved, Ok(Ok(()))) {
            tracing::warn!(folder = %root.display(), "{} was not saved", folders::TRUST_FILE);
        }
        // The folder read again starts the install of each pack plugin
        // accepted now (spec 17.7), through the normal path.
        self.folder_changed(&root).await;
        true
    }

    /// Installs the team pack plugins the person accepted for the folder at
    /// `root` (spec 17.7), one by one, through the normal install path with
    /// its consent and trust card. A no at that consent is kept as declined,
    /// so the plugin is not asked about again while the pack holds it so. A
    /// plugin that does not install for another reason is shown once, with
    /// why, and tried again the next time the folder is read.
    async fn install_pack(&self, root: &Path, plugins: Vec<crate::packs::PackPlugin>) {
        let s = &self.0;
        let Some(consent) = crate::service::prompt_consent(s) else {
            tracing::info!(folder = %root.display(), "the pack's plugins wait: the plugins service has not started");
            return;
        };
        let plugins: Vec<crate::packs::PackPlugin> = {
            let mut busy = lock(&s.pack_installs);
            (plugins.into_iter())
                .filter(|pp| busy.insert(pp.name.clone()))
                .collect()
        };
        for pp in &plugins {
            let done = s
                .installer
                .install_build(&pp.name, &pp.version, &pp.sha256, &consent)
                .await;
            match done {
                Ok(done) => {
                    let names: Vec<String> = done.into_iter().map(|(n, _)| n).collect();
                    self.adopt(&names).await;
                }
                // The person said no at the install's own consent, or did
                // not answer it.
                Err(InstallError::Declined { .. }) => self.decline_pack(root, &pp.name).await,
                Err(e) => {
                    if let InstallError::Partial { installed, .. } = &e {
                        self.adopt(installed).await;
                    }
                    let line = format!(
                        "{}: the team pack's {} was not installed: {e}",
                        root.display(),
                        pp.name
                    );
                    self.note_pack(&line, e.code());
                }
            }
        }
        let mut busy = lock(&s.pack_installs);
        for pp in &plugins {
            busy.remove(&pp.name);
        }
    }

    /// Keeps the team pack plugin `name` of the folder at `root` as
    /// declined: the person said no at its install.
    async fn decline_pack(&self, root: &Path, name: &str) {
        let id = format!("{}{name}", crate::packs::PLUGIN_ID);
        let (home, r) = (self.0.home.clone(), root.to_path_buf());
        let saved = tokio::task::spawn_blocking(move || {
            let mut trust = folders::Trust::load(&home);
            trust.decline(&r, &id);
            trust.save(&home)
        })
        .await;
        if !matches!(saved, Ok(Ok(()))) {
            tracing::warn!(folder = %root.display(), "{} was not saved", folders::TRUST_FILE);
        }
    }

    /// Adds the trust card of the installed copy to a team pack plugin's
    /// line (spec 17.7). A plugin not installed yet shows its card at its
    /// install's consent, as any install does.
    fn with_card(&self, it: &mut folders::Item, installed: Option<&lockfile::Lock>) {
        let Some(spec) = self.spec(&it.key) else {
            return;
        };
        if spec.origin == Origin::Dev {
            return;
        }
        let lines: Vec<String> = (self.0.card(&spec, installed).lines().into_iter())
            .map(|(title, words)| format!("{title}: {words}"))
            .collect();
        if lines.is_empty() {
            return;
        }
        let card = format!("Card of {}: {}", spec.manifest.version, lines.join(". "));
        it.note = Some(match it.note.take() {
            Some(note) => format!("{note}. {card}"),
            None => card,
        });
    }

    /// Shows a team pack plugin that did not install once, under the
    /// install's code.
    fn note_pack(&self, line: &str, code: Code) {
        let s = &self.0;
        if !lock(&s.folder_notes).insert(line.to_string()) {
            return;
        }
        s.shared.notices.notice(Notice::new(
            code.as_str(),
            s.svc.clone(),
            line.to_string(),
            "install it by hand with h7 plugin install, or ask the repo to fix .h7/plugins.lock",
        ));
    }

    /// `name`'s last log lines. A stopped plugin is revived (spec 7.4): a
    /// lazy one starts on its next letter, an eager one at the restarter's
    /// next scan. Never waits for a start.
    pub fn log(&self, name: &str) -> Result<Vec<LogLine>, HostError> {
        let lines = self.peek_log(name)?;
        let s = &self.0;
        let books = s.shared.books.clone();
        let (Some(kernel), Ok(addr)) = (s.kernel.upgrade(), s.plugin_addr(name)) else {
            return Ok(lines);
        };
        match kernel.presence(&addr) {
            Presence::Cold { .. } => {
                books.revived(name);
                kernel.revive(&addr);
            }
            Presence::Live if books.with(name, |b| b.halted()) => {
                // The dying incarnation is still in the kernel's directory:
                // finish the revive off the caller. Outside a runtime it
                // cannot be finished here; its hold then ends on its own.
                let Ok(rt) = tokio::runtime::Handle::try_current() else {
                    return Ok(lines);
                };
                let (weak, name) = (Arc::downgrade(&kernel), name.to_string());
                rt.spawn(async move {
                    let Some(kernel) = weak.upgrade() else { return };
                    let_go(&kernel, &addr, true).await;
                    if matches!(kernel.presence(&addr), Presence::Cold { .. }) {
                        books.revived(&name);
                        kernel.revive(&addr);
                    }
                });
            }
            _ => {}
        }
        Ok(lines)
    }

    /// `name`'s last log lines, without reviving it (`plugins.log` with
    /// `peek`): `h7 plugin dev` reads the log of a plugin that keeps
    /// failing without restarting it.
    pub fn peek_log(&self, name: &str) -> Result<Vec<LogLine>, HostError> {
        let s = &self.0;
        if !s.knows(name) {
            return Err(HostError::Unknown(name.to_string()));
        }
        Ok(s.shared.books.log(name))
    }

    /// This node's address.
    pub fn node_address(&self) -> &Address {
        &self.0.node
    }

    /// `name`'s loaded spec, with what it agreed to.
    pub fn spec(&self, name: &str) -> Option<PluginSpec> {
        self.0.spec(name)
    }

    /// A thread opened in `folder`, or its folder changed: wakes each
    /// waiting lazy plugin whose `folder:` or `file:` trigger matches
    /// (plugin API v3 12), writes the trigger to its log, and returns
    /// their names. A `file:` glob reads at most 2,000 entries of the
    /// folder and of its repo's root, off the async workers. A plugin
    /// held after a stop is not woken here.
    pub async fn opened(&self, folder: &Path) -> Vec<String> {
        let waiting: Vec<(String, Vec<Trigger>)> = (self.0.folder_triggers().into_iter())
            .filter(|(name, _)| self.0.waits(name))
            .collect();
        if waiting.is_empty() {
            return Vec::new();
        }
        let folder = folder.to_path_buf();
        let fired = tokio::task::spawn_blocking(move || {
            let opened = Happening::Opened(folder.as_path());
            (waiting.into_iter())
                .filter_map(|(name, triggers)| {
                    let hit = triggers.into_iter().find(|t| t.matches(&name, &opened))?;
                    Some((name, hit))
                })
                .collect::<Vec<_>>()
        })
        .await
        .unwrap_or_default();
        let mut woke = Vec::new();
        for (name, trigger) in fired {
            // Another entry may be waking it, or has woken it already.
            let Some(_claim) = Opening::claim(&self.0, &name) else {
                continue;
            };
            if !self.0.waits(&name) {
                continue;
            }
            let line = format!("loaded by {}", Cause::Trigger(trigger));
            self.0
                .shared
                .books
                .with(&name, |b| b.write(Level::Info, &line));
            match self.ensure_plugin(&name).await {
                Ok(()) => woke.push(name),
                Err(e) => tracing::warn!(plugin = %name, error = %e, "waking a lazy plugin failed"),
            }
        }
        woke
    }

    /// The agent called `plugin`'s `tool` (its name in `[tools]`) and
    /// `plugin` has not taken it: wakes it when one of its `tool:`
    /// triggers matches, written or derived (plugin API v3 12), writes the
    /// trigger to its log, and waits for its start. A call that comes
    /// while another wakes it waits for the same start. False when no
    /// trigger matches, the plugin is eager, or it is held after a stop.
    pub(crate) async fn tool_called(&self, plugin: &str, tool: &str) -> bool {
        let s = &self.0;
        if s.is_eager(plugin) {
            return false;
        }
        let Some(spec) = s.spec(plugin) else {
            return false;
        };
        let Ok(Load::Lazy(triggers)) = load_of(&spec) else {
            return false;
        };
        let called = Happening::Tool { plugin, tool };
        let Some(hit) = triggers.into_iter().find(|t| t.matches(plugin, &called)) else {
            return false;
        };
        // Parked: it never ran. Live: it is starting (or runs, and the
        // wake below answers at once).
        let (Ok(kernel), Ok(addr)) = (s.kernel(), s.plugin_addr(plugin)) else {
            return false;
        };
        if !matches!(kernel.presence(&addr), Presence::Parked | Presence::Live) {
            return false;
        }
        drop(kernel);
        // The first call writes the cause; the others wait for the same start.
        let claim = Opening::claim(s, plugin);
        if claim.is_some() && s.waits(plugin) {
            let line = format!("loaded by {}", Cause::Trigger(hit));
            s.shared.books.with(plugin, |b| b.write(Level::Info, &line));
        }
        match self.ensure_plugin(plugin).await {
            Ok(()) => true,
            Err(e) => {
                tracing::warn!(plugin = %plugin, error = %e, "waking a lazy plugin for its tool failed");
                false
            }
        }
    }

    /// Wakes `name` and waits for its start. Its own failure to start is
    /// its stop (the kernel holds it), not an error of the host.
    pub(crate) async fn ensure_plugin(&self, name: &str) -> Result<(), HostError> {
        let addr = self.0.plugin_addr(name)?;
        let kernel = self.0.kernel()?;
        match kernel.ensure(&addr).await {
            Ok(()) | Err(KernelError::WakeFailed { .. } | KernelError::Cold { .. }) => Ok(()),
            Err(e) => Err(HostError::Kernel(e)),
        }
    }

    /// After an install or update: reads each installed folder into the
    /// specs (or the broken set), parks an incarnation still running the
    /// old files, and starts the eager ones. A dev folder of the same name
    /// stays in front.
    pub(crate) async fn adopt(&self, names: &[String]) {
        let s = &self.0;
        let _manage = s.manage.lock().await;
        let tiers = tiers_of(&s.home);
        for name in names {
            if s.spec(name).is_some_and(|spec| spec.origin == Origin::Dev) {
                continue;
            }
            let dir = s.home.join("plugins").join(name);
            let (tier, consents) = tiers
                .get(name)
                .cloned()
                .unwrap_or((UNVERIFIED, Consents::default()));
            let fresh = tokio::task::spawn_blocking(move || {
                read_one(&dir, Origin::Registry, tier, consents)
            })
            .await;
            let fresh = match fresh {
                Ok(f) => f.and_then(|spec| renamed(name, spec)),
                Err(e) => {
                    tracing::warn!(plugin = %name, error = %e, "reading an installed plugin failed");
                    continue;
                }
            };
            s.place(name, fresh);
            let (Ok(kernel), Ok(addr)) = (s.kernel(), s.plugin_addr(name)) else {
                continue;
            };
            let parking = s.shared.hooks.parking(name);
            if matches!(kernel.presence(&addr), Presence::Live | Presence::Parking)
                && let Err(e) = kernel.park(&addr).await
            {
                tracing::warn!(plugin = %name, error = %e, "parking the old build failed");
            }
            drop(parking);
            s.shared.books.revived(name);
            s.shared.hooks.forget(name);
            s.shared.tools.forget(name);
            kernel.revive(&addr);
        }
        s.recompute_eager();
        crate::service::retrigger(s);
        for name in names {
            if !s.is_eager(name) {
                continue;
            }
            s.note_start(name);
            if let Err(e) = self.ensure_plugin(name).await {
                tracing::warn!(plugin = %name, error = %e, "starting an installed plugin failed");
            }
        }
    }

    /// After an update moved `updated` (name and version): watches each
    /// one that has an older build kept, for [`WINDOW`]: a failed load, a
    /// health() timeout or an `error` item of class `plugin` or `h7` rolls
    /// it back once (plugin API v3 17.1). Then adopts them; one whose new
    /// folder cannot be read failed to load.
    ///
    /// [`WINDOW`]: crate::packages::builds::WINDOW
    pub(crate) async fn adopt_updated(&self, updated: &[(String, String)]) {
        let s = &self.0;
        let state = Arc::clone(s);
        let names: Vec<String> = updated.iter().map(|(n, _)| n.clone()).collect();
        let asked = names.clone();
        let watched: Vec<String> = tokio::task::spawn_blocking(move || {
            (asked.into_iter())
                .filter(|n| state.installer.can_roll_back(n))
                .collect()
        })
        .await
        .unwrap_or_default();
        let now = Instant::now();
        for (name, version) in updated.iter().filter(|(n, _)| watched.contains(n)) {
            s.fresh.watch(name, version, now);
        }
        self.adopt(&names).await;
        for name in &watched {
            let code = read(&s.broken).get(name).map(|b| b.code);
            if let Some(code) = code {
                let why = format!("it failed to load ({code})");
                Rollbacks(Arc::downgrade(s)).failed(name, why);
            }
        }
    }

    /// Moves `name` back to its previous kept build and starts it
    /// (`plugins.rollback`, plugin API v3 17.1). It is no longer watched
    /// as a fresh update.
    pub(crate) async fn rollback(&self, name: &str) -> Result<Rolled, InstallError> {
        let s = &self.0;
        s.fresh.forget(name);
        let (state, who) = (Arc::clone(s), name.to_string());
        let rolled = tokio::task::spawn_blocking(move || state.installer.rollback(&who))
            .await
            .unwrap_or_else(|e| {
                Err(InstallError::Failed {
                    name: name.to_string(),
                    why: e.to_string(),
                })
            })?;
        self.adopt(&[name.to_string()]).await;
        let line = format!("rolled back from {} to {}", rolled.from, rolled.to);
        self.note(name, Level::Info, &line);
        Ok(rolled)
    }

    /// Rolls `name` back after its update to `version` failed, says so in
    /// its log and raises `h7/plugin_rolled_back` (plugin API v3 17.1).
    async fn roll_back_failed(&self, name: String, version: String, why: String) {
        let s = &self.0;
        let (state, who, at) = (Arc::clone(s), name.clone(), version.clone());
        let rolled =
            tokio::task::spawn_blocking(move || state.installer.roll_back_failed(&who, &at)).await;
        let rolled = match rolled {
            Ok(Ok(r)) => r,
            Ok(Err(e)) => {
                let line = format!("{version} failed ({why}), and could not be rolled back: {e}");
                self.note(&name, Level::Error, &line);
                return;
            }
            Err(e) => {
                tracing::warn!(plugin = %name, error = %e, "rolling a plugin back failed");
                return;
            }
        };
        self.adopt(std::slice::from_ref(&name)).await;
        let mut line = format!(
            "{name} {} was rolled back to {}: {why}",
            rolled.from, rolled.to
        );
        if rolled.pinned {
            line.push_str(&format!(
                "; it failed before, so {name} is pinned at {} until /plugin unpin {name}",
                rolled.to
            ));
        }
        self.note(&name, Level::Error, &line);
        // After the start, which clears what the notices said of it.
        let addr = s
            .node
            .child("plugin", &name)
            .unwrap_or_else(|_| s.node.clone());
        s.notices.notice(Notice::new(
            codes::PLUGIN_ROLLED_BACK.as_str(),
            addr,
            line,
            ROLLED_BACK_NEXT,
        ));
    }

    /// Loads the plugin in `dir` for the life of the server
    /// (`plugins.dev_add`, plugin API v3 16.1), in front of an installed
    /// plugin of the same name, which stops. It starts now if it is eager,
    /// and reloads 200 ms after each change to its files. A folder already
    /// loaded (added before, or in `[plugins] dev`) changes nothing.
    /// Returns the plugin's name, broken or not, and whether this call
    /// added the folder: a caller that added nothing must not take it out.
    /// A plugin that fails to start is still added; its log says why.
    pub async fn dev_add(&self, dir: &Path) -> Result<(String, bool), HostError> {
        let s = &self.0;
        let refuse = |why| HostError::DevFolder {
            dir: dir.to_path_buf(),
            why,
        };
        if !dir.is_absolute() {
            return Err(refuse("it is not an absolute path"));
        }
        let at = dir.to_path_buf();
        let is_dir = tokio::task::spawn_blocking(move || at.is_dir())
            .await
            .unwrap_or(false);
        if !is_dir {
            return Err(refuse("it is not a folder"));
        }
        let _manage = s.manage.lock().await;
        if let Some(name) = s.dev_name(dir) {
            return Ok((name, false));
        }
        let fresh = {
            let dir = dir.to_path_buf();
            tokio::task::spawn_blocking(move || {
                read_one(&dir, Origin::Dev, UNVERIFIED, dev_consents(&dir))
            })
            .await
            .map_err(std::io::Error::other)?
        };
        let name = match &fresh {
            Ok(spec) => spec.name.clone(),
            Err(b) => b.name.clone(),
        };
        // One name, one plugin: an agent-written one keeps its name.
        if lock(&s.agents.book).plugins.contains_key(&name) {
            return Err(HostError::AgentTaken(name));
        }
        if let Some((other, Origin::Dev, _)) = s.source_of(&name) {
            return Err(HostError::DevTaken { name, dir: other });
        }
        let addr = s.plugin_addr(&name)?;
        let kernel = s.kernel()?;
        s.place(&name, fresh);
        // An installed copy of the same name stops while the folder runs.
        let parking = s.shared.hooks.parking(&name);
        if matches!(kernel.presence(&addr), Presence::Live | Presence::Parking)
            && let Err(e) = kernel.park(&addr).await
        {
            tracing::warn!(plugin = %name, error = %e, "parking the installed copy failed");
        }
        drop(parking);
        s.shared.books.revived(&name);
        s.shared.hooks.forget(&name);
        s.shared.tools.forget(&name);
        kernel.revive(&addr);
        drop(kernel);
        s.recompute_eager();
        crate::service::retrigger(s);
        let watcher = crate::watch::spawn(self, vec![dir.to_path_buf()]);
        let added = Added {
            name: name.clone(),
            watcher,
        };
        if let Some(old) = lock(&s.added).insert(dir.to_path_buf(), added) {
            old.watcher.abort();
        }
        let line = format!("loaded from the dev folder {}", dir.display());
        s.shared.books.with(&name, |b| b.write(Level::Info, &line));
        crate::watch::write_check(s, &name, dir).await;
        if s.is_eager(&name) {
            s.note_start(&name);
            // The folder is in by now: an error here is logged, as `adopt`
            // does, so the caller still takes the folder out.
            if let Err(e) = self.ensure_plugin(&name).await {
                tracing::warn!(plugin = %name, error = %e, "starting a dev plugin failed");
            }
        }
        Ok((name, true))
    }

    /// Stops and drops the plugin `plugins.dev_add` loaded from `dir`,
    /// and stops watching the folder (`plugins.dev_remove`). An installed
    /// plugin of the same name starts again. A folder `[plugins] dev`
    /// lists stays loaded. Returns the plugin's name.
    pub async fn dev_remove(&self, dir: &Path) -> Result<String, HostError> {
        let s = &self.0;
        let manage = s.manage.lock().await;
        let Some(added) = lock(&s.added).remove(dir) else {
            return s.dev_name(dir).ok_or_else(|| HostError::DevFolder {
                dir: dir.to_path_buf(),
                why: "plugins.dev_add did not load it",
            });
        };
        added.watcher.abort();
        let name = added.name;
        let ours = |origin: Origin, at: &Path| origin == Origin::Dev && at == dir;
        let spec = {
            let mut specs = write(&s.shared.specs);
            match specs.get(&name) {
                Some(spec) if ours(spec.origin, &spec.dir) => specs.remove(&name),
                _ => None,
            }
        };
        let broken = {
            let mut b = write(&s.broken);
            match b.get(&name) {
                Some(e) if ours(e.origin, &e.dir) => b.remove(&name),
                _ => None,
            }
        };
        if spec.is_none() && broken.is_none() {
            return Ok(name);
        }
        if let (Ok(kernel), Ok(addr)) = (s.kernel(), s.plugin_addr(&name)) {
            let parking = s.shared.hooks.parking(&name);
            if let Err(e) = kernel.park(&addr).await {
                tracing::warn!(plugin = %name, error = %e, "parking a dev plugin failed");
            }
            drop(parking);
            kernel.revive(&addr);
        }
        crate::codes::clear(&name);
        s.shared.books.revived(&name);
        s.shared.hooks.forget(&name);
        s.shared.tools.forget(&name);
        s.send_listings();
        s.recompute_eager();
        crate::service::retrigger(s);
        drop(manage);
        // The installed copy it stood in front of comes back.
        let installed = s.home.join("plugins").join(&name);
        let has = tokio::task::spawn_blocking(move || installed.join("plugin.toml").is_file())
            .await
            .unwrap_or(false);
        if has {
            self.adopt(std::slice::from_ref(&name)).await;
        }
        Ok(name)
    }

    /// Takes back what the person let an installed plugin do: change
    /// files in their workspaces (G6), run commands, fetch from git
    /// remotes. It holds until a `reload`, which reads the lock again and
    /// makes its next workspace grants read-only, with no consent tool.
    pub(crate) async fn take_write(&self, name: &str) -> Result<(), InstallError> {
        let (state, who) = (Arc::clone(&self.0), name.to_string());
        tokio::task::spawn_blocking(move || state.installer.read_only(&who))
            .await
            .unwrap_or_else(|e| {
                Err(InstallError::Failed {
                    name: name.to_string(),
                    why: e.to_string(),
                })
            })
    }

    /// Removes an installed plugin: out of the specs, parked, then its
    /// folder and lock entry go. If the remove fails, it is put back.
    /// A dev plugin of the same name (it shadows the installed one) is
    /// never parked, and keeps running.
    pub(crate) async fn forget(&self, name: &str) -> Result<(), InstallError> {
        let s = &self.0;
        let _manage = s.manage.lock().await;
        // Removed, it has nothing to roll back to.
        s.fresh.forget(name);
        // An agent-written plugin leaves its book (plugin API v3 17.5).
        match self.forget_agent(name).await {
            Ok(true) => return Ok(()),
            Ok(false) => {}
            Err(e) => {
                return Err(InstallError::Failed {
                    name: name.to_string(),
                    why: e.to_string(),
                });
            }
        }
        let registry = |o: Origin| o == Origin::Registry;
        let spec = {
            let mut specs = write(&s.shared.specs);
            match specs.get(name) {
                Some(spec) if registry(spec.origin) => specs.remove(name),
                _ => None,
            }
        };
        let broken = {
            let mut b = write(&s.broken);
            match b.get(name) {
                Some(e) if registry(e.origin) => b.remove(name),
                _ => None,
            }
        };
        // Only an installed plugin that runs here is parked: not a dev
        // plugin that shadows it, not a name nobody knows.
        let parks = spec.is_some() || broken.is_some();
        let kernel = s.kernel.upgrade();
        let addr = s.plugin_addr(name).ok();
        let parking = s.shared.hooks.parking(name);
        if parks
            && let (Some(kernel), Some(addr)) = (&kernel, &addr)
            && let Err(e) = kernel.park(addr).await
        {
            tracing::warn!(plugin = %name, error = %e, "parking a removed plugin failed");
        }
        drop(parking);
        let (state, who) = (Arc::clone(s), name.to_string());
        let removed = tokio::task::spawn_blocking(move || state.installer.remove(&who))
            .await
            .unwrap_or_else(|e| {
                Err(InstallError::Failed {
                    name: name.to_string(),
                    why: e.to_string(),
                })
            });
        if let Err(e) = removed {
            if let Some(spec) = spec {
                write(&s.shared.specs).insert(name.to_string(), spec);
            }
            if let Some(b) = broken {
                write(&s.broken).insert(name.to_string(), b);
            }
            s.send_listings();
            s.recompute_eager();
            if s.is_eager(name)
                && let Err(err) = self.ensure_plugin(name).await
            {
                tracing::warn!(plugin = %name, error = %err, "restarting a plugin failed");
            }
            return Err(e);
        }
        s.send_listings();
        if !parks {
            return Ok(());
        }
        crate::codes::clear(name);
        if let (Some(kernel), Some(addr)) = (&kernel, &addr) {
            kernel.revive(addr);
        }
        s.shared.books.revived(name);
        s.shared.hooks.forget(name);
        s.shared.tools.forget(name);
        // Its jobs go with it (plugin API v3 23.5).
        s.shared.jobs.removed(name);
        s.recompute_eager();
        // Its event triggers go with it.
        crate::service::retrigger(s);
        Ok(())
    }
}

/// What a loaded plugin's handlers and its manifest disagree on
/// (contract spec 8.6): a declared command, key or tool with no handler,
/// and a handler with no declaration, which is not listed or bound. Empty
/// when they agree. `commands`, `keys` and `tools` are the names it
/// registered handlers for (`Tools:Handle` refuses an undeclared tool).
pub fn unhandled(
    m: &Manifest,
    commands: &BTreeSet<String>,
    keys: &BTreeSet<String>,
    tools: &BTreeSet<String>,
) -> Vec<String> {
    let mut out = Vec::new();
    for (table, call, unlisted, declared, registered) in [
        (
            "commands",
            "Input:Command",
            "it is not listed or reachable as /",
            m.commands.keys().collect::<BTreeSet<_>>(),
            commands,
        ),
        (
            "keys",
            "Input:Key",
            "no key is bound to ",
            m.keys.keys().collect(),
            keys,
        ),
        (
            "tools",
            "Tools:Handle",
            "no agent can call ",
            m.tools.keys().collect(),
            tools,
        ),
    ] {
        for name in declared.iter().filter(|n| !registered.contains(**n)) {
            out.push(format!(
                "[{table}.{name}] is declared but has no handler: {call}(\"{name}\", ...) was never called"
            ));
        }
        for name in registered.iter().filter(|n| !declared.contains(n)) {
            out.push(format!(
                "{call}(\"{name}\") has no [{table}.{name}] in plugin.toml, so {unlisted}{name}"
            ));
        }
    }
    out
}

/// `plugins.list`'s line for a plugin that has a spec.
fn info(s: &HostState, kernel: Option<&Kernel>, spec: &PluginSpec) -> PluginInfo {
    let name = &spec.name;
    let (restarts, last, refused) = s
        .shared
        .books
        .with(name, |b| (b.restarts(), b.last_stop(), b.refusals().0));
    let presence = match (kernel, s.plugin_addr(name)) {
        (Some(k), Ok(addr)) => k.presence(&addr),
        _ => Presence::Parked,
    };
    let (status, next, retry_ms) = match presence {
        Presence::Live | Presence::Parking => ("running", String::new(), None),
        Presence::Cold {
            retry_after: Some(d),
        } => (
            "stopped",
            next_step(name, Some(d)),
            Some(u64::try_from(d.as_millis()).unwrap_or(u64::MAX)),
        ),
        Presence::Cold { retry_after: None } => ("parked", next_step(name, None), None),
        Presence::Parked => ("waiting", String::new(), None),
    };
    // A running plugin shows what its handlers lack (contract spec 8.6);
    // a stopped one, why it stopped.
    let (code, message, next) = match s.shared.books.unhandled(name) {
        Some(u) if status == "running" => (
            codes::PLUGIN_COMMAND_UNHANDLED.to_string(),
            unhandled_message(name, &u.problems),
            UNHANDLED_NEXT.to_string(),
        ),
        _ => (
            last.as_ref()
                .map(|l| l.code.to_string())
                .unwrap_or_default(),
            last.map(|l| l.message).unwrap_or_default(),
            next,
        ),
    };
    // The envelope beside the old strings (error codes spec 9.3); the old
    // code field keeps a renamed code's old name.
    let problem = (!code.is_empty()).then(|| plugin_problem(name, &code, &message, &next, ""));
    // The old message follows the shown envelope (error codes spec 6.6).
    let message = problem.as_ref().map_or(message, |p| p.message.clone());
    // What its health() said last, while it runs (plugin API v3 16.3),
    // then what the revocation feed says of it (17.4).
    let health = s.shared.health.last(name);
    let mut items = (health.as_ref()).map_or_else(Vec::new, |h| h.items.clone());
    items.extend(s.revocation_items(spec));
    PluginInfo {
        name: name.clone(),
        version: spec.manifest.version.to_string(),
        status: status.into(),
        runs: spec.manifest.runs.as_str().into(),
        origin: origin_str(spec.origin).into(),
        restarts,
        code: legacy_code(&code).to_string(),
        message,
        next,
        retry_ms,
        refusals: refused.iter().map(crate::actor::refusal_pb).collect(),
        conflicts: s.shared.books.conflicts_of(name),
        problem,
        health: items,
        health_ms: health.map(|h| h.at_ms),
        // plugins.list adds it: it reads the lock once for every plugin.
        card: None,
    }
}

/// One line for what a plugin's handlers lack: the first problem, and
/// how many more `/plugin log` has.
pub fn unhandled_message(name: &str, problems: &[String]) -> String {
    let first = problems.first().map(String::as_str).unwrap_or_default();
    match problems.len() {
        0 | 1 => format!("{name}: {first}"),
        n => format!("{name}: {first} (and {} more)", n - 1),
    }
}

fn origin_str(o: Origin) -> &'static str {
    match o {
        Origin::Dev => "dev",
        Origin::Registry => "registry",
    }
}

/// Waits (up to `LET_GO`) for a stopped incarnation that the kernel still
/// lists as live to go (Task 14 design D1).
async fn let_go(kernel: &Kernel, addr: &Address, halted: bool) {
    if !halted {
        return;
    }
    let mut waited = Duration::ZERO;
    while waited < LET_GO && kernel.presence(addr) == Presence::Live {
        tokio::time::sleep(LET_GO_POLL).await;
        waited += LET_GO_POLL;
    }
}

/// The host's ear for failures that roll a fresh update back (plugin API
/// v3 17.1): a failure of a plugin an update moved less than
/// [`crate::packages::builds::WINDOW`] ago rolls it back, once.
struct Rollbacks(Weak<HostState>);

impl Failures for Rollbacks {
    fn failed(&self, plugin: &str, why: String) {
        let Some(s) = self.0.upgrade() else { return };
        let Some(version) = s.fresh.take(plugin, Instant::now()) else {
            return;
        };
        let (host, name) = (PluginHost(s), plugin.to_string());
        tokio::spawn(async move { host.roll_back_failed(name, version, why).await });
    }
}

/// Wakes eager plugins whose hold has ended, and eager plugins revived
/// after a stop (`/plugin log`). Ends when the host or the kernel goes.
async fn restarter(state: Weak<HostState>) {
    loop {
        tokio::time::sleep(SCAN).await;
        let Some(s) = state.upgrade() else { return };
        let Some(kernel) = s.kernel.upgrade() else {
            return;
        };
        for name in s.eager_in_order() {
            let Ok(addr) = s.plugin_addr(&name) else {
                continue;
            };
            let wait = match kernel.presence(&addr) {
                Presence::Cold {
                    retry_after: Some(d),
                } => d + WAKE_SLACK,
                Presence::Parked if s.shared.books.with(&name, |b| b.halted()) => Duration::ZERO,
                _ => continue,
            };
            if !lock(&s.waking).insert(name.clone()) {
                continue;
            }
            let weak = Arc::downgrade(&s);
            tokio::spawn(async move {
                tokio::time::sleep(wait).await;
                let Some(s) = weak.upgrade() else { return };
                if let Err(e) = PluginHost(Arc::clone(&s)).ensure_plugin(&name).await {
                    tracing::warn!(plugin = %name, error = %e, "the restarter could not wake it");
                }
                lock(&s.waking).remove(&name);
            });
        }
    }
}

/// Checks the revocation feed at start and every 6 hours (plugin API v3
/// spec 17.4). Ends when the host goes.
/// The fetch holds only the feed's source, not the host: a slow network
/// never keeps a stopped host (and the store it holds) alive.
async fn revocation_watch(state: Weak<HostState>) {
    loop {
        let Some(source) = state.upgrade().map(|s| Arc::clone(&s.feed_source)) else {
            return;
        };
        let fetched = fetch_feed(source).await;
        {
            let Some(s) = state.upgrade() else { return };
            PluginHost(s).take_revocations(fetched).await;
        }
        tokio::time::sleep(crate::packages::revoked::EVERY).await;
    }
}

/// What a revocation feed fetch gave: the feed and its signature, why it
/// could not fetch, or None when the fetch thread gave no answer.
// h7-lint: allow(plain-error) fetch::feed's reason, which only goes to the log
type Fetched = Option<Result<(Vec<u8>, Vec<u8>), String>>;

/// Fetches the revocation feed and its signature on a thread of its own,
/// not the runtime's blocking pool: a slow network never holds up the
/// runtime's shutdown. None when the thread could not start or ended
/// without an answer.
async fn fetch_feed(source: Arc<dyn Source>) -> Fetched {
    let (tx, rx) = oneshot::channel();
    let spawned = std::thread::Builder::new()
        .name("h7-revoked".into())
        .spawn(move || {
            let _ = tx.send(fetch::feed(source.as_ref()));
        });
    if let Err(e) = spawned {
        tracing::warn!(error = %e, "the revocation feed fetch could not start");
        return None;
    }
    rx.await.ok()
}

/// How `HostState::revoke_seen` names what `action` did to `name` at
/// `version`.
fn seen_key(action: Action, name: &str, version: &str) -> String {
    format!("{action:?} {name} {version}")
}

/// The broken entry of a registry plugin a `disable` entry stops.
fn revoked_broken(spec: &PluginSpec, entry: &Entry) -> Broken {
    Broken {
        name: spec.name.clone(),
        version: spec.manifest.version.to_string(),
        code: codes::PLUGIN_REVOKED,
        message: format!(
            "version {} is revoked: {}",
            spec.manifest.version, entry.reason
        ),
        dir: spec.dir.clone(),
        origin: spec.origin,
        tier: spec.tier,
    }
}

/// One `warn` health item of the revocation feed, with its code's class.
fn revoke_item(text: String, next: String, code: Option<Code>) -> HealthItem {
    let class = code
        .and_then(|c| h7_errors::global().get(c))
        .map(|spec| spec.class.as_str().to_string());
    HealthItem {
        level: "warn".into(),
        text,
        next: Some(next),
        code: code.map(|c| c.to_string()),
        class,
    }
}

/// Publishes the plugins' `started` and `stopped` to `svc/plugins`'s
/// subscribers as each plugin appends them (decision 10). A plugin that
/// started has recovered from what the notices said of it.
fn life_hook(subs: Arc<Subscriptions>, svc: Address, notices: Arc<dyn NoticeSink>) -> Life {
    Arc::new(move |plugin, kind, payload| {
        let event = match kind {
            "plugins.started" => {
                notices.recovered(plugin);
                "started"
            }
            "plugins.stopped" => "stopped",
            _ => return,
        };
        subs.publish(&svc, event, payload);
    })
}

/// One notice per broken plugin, through the plugin notice sink.
fn notice_broken(notices: &PluginNotices, node: &Address, b: &Broken) {
    let addr = node
        .child("plugin", &b.name)
        .unwrap_or_else(|_| node.clone());
    notices.notice(Notice::new(
        b.code.as_str(),
        addr,
        format!("{}: {}", b.name, b.message),
        next_of_broken(b.code),
    ));
}

fn next_of_broken(code: Code) -> &'static str {
    if code == codes::PLUGIN_API_OLD {
        API_OLD_NEXT
    } else if code == NEEDS_MIGRATE {
        MIGRATE_NEXT
    } else {
        BROKEN_NEXT
    }
}

/// What `read_all` found.
struct Found {
    specs: BTreeMap<String, PluginSpec>,
    broken: BTreeMap<String, Broken>,
    order: Vec<String>,
}

pub(crate) const UNVERIFIED: &str = "unverified";

/// The file `h7 plugin fork` writes at the root of a fork's folder, with
/// the fork's upstream (plugin API v3 16.1). The check and the pack skip it.
pub const FORK_FILE: &str = ".h7-fork.toml";

/// What the dev folder `dir` starts with. A fork (a folder with
/// [`FORK_FILE`]) is asked again for each consent it needs, as the spec
/// says (plugin API v3 16.1). It has no lock entry of its own, so the
/// answers are kept in memory for as long as the fork is loaded. Any other
/// dev folder gets `Consents::dev()`. Blocking: it reads the folder.
fn dev_consents(dir: &Path) -> Consents {
    if dir.join(FORK_FILE).is_file() {
        Consents {
            may_ask: true,
            ..Consents::default()
        }
    } else {
        Consents::dev()
    }
}

/// Where a plugin comes from, for its node's `trust` (contract spec 6.1).
/// A dev folder is dev. A registry plugin goes by the tier its index entry
/// gave the lock: official is official, verified and community are
/// community. An unverified one has none, so clients show nothing.
pub fn trust_of(origin: Origin, tier: &str) -> Option<Trust> {
    match (origin, tier) {
        (Origin::Dev, _) => Some(Trust::Dev),
        (Origin::Registry, "official") => Some(Trust::Official),
        (Origin::Registry, "verified" | "community") => Some(Trust::Community),
        (Origin::Registry, _) => None,
    }
}

/// Each installed plugin's tier, and what the person agreed to for it
/// (contract spec 7.4), from the lock. A plugin with a lock entry may be
/// asked for the rest when it first needs it.
fn tiers_of(home: &Path) -> BTreeMap<String, (&'static str, Consents)> {
    let lock = match lockfile::read(home) {
        Ok(lock) => lock,
        Err(e) => {
            tracing::warn!(error = %e, "lock.json could not be read: every plugin is unverified");
            return BTreeMap::new();
        }
    };
    lock.plugins
        .iter()
        .map(|(name, e)| {
            let tier = match e.other.get("tier").and_then(|t| t.as_str()) {
                Some("official") => "official",
                Some("verified") => "verified",
                Some("community") => "community",
                _ => UNVERIFIED,
            };
            (name.clone(), (tier, consents_of(e)))
        })
        .collect()
}

/// Records the person's answer when `plugin` was asked for `scope` on
/// first use, in the lock and in the plugin's spec for its next start.
/// A fork has no lock entry of its own (the entry of its name is the
/// installed copy's), so its answer is kept in the spec only.
pub(crate) async fn record_first_use(
    state: &Arc<HostState>,
    plugin: &str,
    scope: Scope,
    answer: crate::first_use::Answer,
) -> Result<(), InstallError> {
    let yes = answer == crate::first_use::Answer::Yes;
    let dev = read(&state.shared.specs)
        .get(plugin)
        .is_some_and(|spec| spec.origin == Origin::Dev);
    if !dev {
        let (st, who) = (Arc::clone(state), plugin.to_string());
        tokio::task::spawn_blocking(move || st.installer.first_use(&who, &scope, yes))
            .await
            .map_err(|e| InstallError::Failed {
                name: plugin.to_string(),
                why: e.to_string(),
            })??;
    }
    if let Some(spec) = write(&state.shared.specs).get_mut(plugin) {
        if yes {
            spec.consents.allow(&scope);
        } else {
            spec.consents.refuse(&scope);
        }
    }
    Ok(())
}

/// The plugin folders in `<home>/plugins` (no dot names, no files). A
/// reserved name is H7's own folder, never a plugin: `plugins/dev` holds
/// the agent's dev plugins.
fn installed_dirs(home: &Path) -> std::io::Result<Vec<PathBuf>> {
    let plugins = home.join("plugins");
    let entries = match std::fs::read_dir(&plugins) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let mut dirs = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let skip = name.starts_with('.') || manifest::RESERVED.contains(&name.as_str());
        if !skip && entry.file_type()?.is_dir() {
            dirs.push(entry.path());
        }
    }
    dirs.sort();
    Ok(dirs)
}

/// Step 1: every installed plugin, then every dev folder (a dev folder
/// replaces an installed plugin of the same name), checked one by one and
/// then as a set.
fn read_all(home: &Path, dev: &[PathBuf], h7: &Version) -> std::io::Result<Found> {
    let tiers = tiers_of(home);
    let mut specs: BTreeMap<String, PluginSpec> = BTreeMap::new();
    let mut broken: BTreeMap<String, Broken> = BTreeMap::new();
    let mut put = |fresh: Result<PluginSpec, Box<Broken>>| match fresh {
        Ok(spec) => {
            broken.remove(&spec.name);
            specs.insert(spec.name.clone(), spec);
        }
        Err(b) => {
            specs.remove(&b.name);
            broken.insert(b.name.clone(), *b);
        }
    };
    for dir in installed_dirs(home)? {
        let folder = folder_name(&dir);
        // An installed folder the lock does not name agreed to nothing and
        // has nowhere to keep an answer: every consent scope is refused.
        let (tier, consents) = tiers
            .get(&folder)
            .cloned()
            .unwrap_or((UNVERIFIED, Consents::default()));
        // Consent is the lock entry's, so it holds only for the plugin
        // that entry names: a folder whose manifest names another plugin
        // agreed to nothing either.
        put(
            read_one(&dir, Origin::Registry, tier, consents).map(|mut spec| {
                if spec.name != folder {
                    spec.consents = Consents::default();
                }
                spec
            }),
        );
    }
    // A dev plugin was never installed, so never consented to (see
    // `Consents::dev`). A fork is asked again (see `dev_consents`).
    for dir in dev {
        put(read_one(dir, Origin::Dev, UNVERIFIED, dev_consents(dir)));
    }
    // The agent's plugins the person installed, each from its running
    // copy, with only the switches they turned on (plugin API v3 17.5).
    // A name an installed or dev plugin has stays that plugin's.
    for (name, record) in &crate::probation::Book::load(home).plugins {
        if specs.contains_key(name) || broken.contains_key(name) {
            tracing::warn!(plugin = %name, "an agent plugin has the name of another plugin: it does not run");
            continue;
        }
        match crate::probation::read_agent(home, name, record) {
            Ok(spec) => {
                specs.insert(name.clone(), spec);
            }
            Err(b) => {
                broken.insert(name.clone(), *b);
            }
        }
    }
    // The set: API, H7 version, dependencies, conflicts, cycles.
    let origins: Vec<manifest::Origin> = specs
        .values()
        .map(|s| match s.origin {
            Origin::Dev => manifest::Origin::Dev(s.dir.clone()),
            Origin::Registry => manifest::Origin::Home,
        })
        .collect();
    let set: Vec<(&Manifest, &manifest::Origin)> = specs
        .values()
        .map(|s| &s.manifest)
        .zip(origins.iter())
        .collect();
    let checked = manifest::check_set(&set, &PLUGIN_API, h7);
    for (name, problems) in checked.blocked {
        let Some(spec) = specs.remove(&name) else {
            continue;
        };
        let first = problems
            .iter()
            .find(|p| p.level == manifest::Severity::Error)
            .or(problems.first());
        let (code, message) = match first {
            Some(p) if p.code.as_str() == DEP_MISSING.as_str() => (DEP_MISSING, p.message.clone()),
            Some(p) if p.code.as_str() == codes::PLUGIN_API_OLD.as_str() => {
                (codes::PLUGIN_API_OLD, p.message.clone())
            }
            Some(p) => (MANIFEST_INVALID, format!("{}: {}", p.code, p.message)),
            None => (MANIFEST_INVALID, "its plugin set refused it".to_string()),
        };
        broken.insert(
            name.clone(),
            Broken {
                name,
                version: spec.manifest.version.to_string(),
                code,
                message,
                dir: spec.dir,
                origin: spec.origin,
                tier: spec.tier,
            },
        );
    }
    let order = checked.order;
    Ok(Found {
        specs,
        broken,
        order,
    })
}

fn folder_name(dir: &Path) -> String {
    dir.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// One plugin folder: its spec, or why it is broken (boxed: a `Broken`
/// is far larger than the usual error).
pub(crate) fn read_one(
    dir: &Path,
    origin: Origin,
    tier: &'static str,
    consents: Consents,
) -> Result<PluginSpec, Box<Broken>> {
    let broken = |name: String, version: String, code: Code, message: String| {
        Box::new(Broken {
            name,
            version,
            code,
            message,
            dir: dir.to_path_buf(),
            origin,
            tier,
        })
    };
    let m = match manifest::parse_dir(dir) {
        Ok(m) => m,
        Err(problems) => {
            let name = problems
                .first()
                .map(|p| p.plugin.clone())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| folder_name(dir));
            let message = problems
                .iter()
                .find(|p| p.level == manifest::Severity::Error)
                .or(problems.first())
                .map(|p| p.message.clone())
                .unwrap_or_else(|| "plugin.toml cannot be read".to_string());
            return Err(broken(name, String::new(), MANIFEST_INVALID, message));
        }
    };
    if m.schema < 3 {
        let message = format!(
            "{} is written for plugin.toml schema {}; this H7 runs schema 4",
            m.name, m.schema
        );
        return Err(broken(
            m.name.clone(),
            m.version.to_string(),
            NEEDS_MIGRATE,
            message,
        ));
    }
    if let Some(p) = manifest::api_old(&m) {
        return Err(broken(
            m.name.clone(),
            m.version.to_string(),
            codes::PLUGIN_API_OLD,
            p.message,
        ));
    }
    let spec = PluginSpec {
        name: m.name.clone(),
        dir: dir.to_path_buf(),
        manifest: m,
        origin,
        tier,
        consents,
        agent: None,
    };
    if let Err(e) = load_of(&spec) {
        return Err(broken(
            spec.name.clone(),
            spec.manifest.version.to_string(),
            MANIFEST_INVALID,
            e,
        ));
    }
    Ok(spec)
}

/// A reload or install that found another name in `plugin.toml`: broken
/// until the host starts again (the old name's address is the one in use).
fn renamed(name: &str, spec: PluginSpec) -> Result<PluginSpec, Box<Broken>> {
    if spec.name == name {
        return Ok(spec);
    }
    Err(Box::new(Broken {
        name: name.to_string(),
        version: spec.manifest.version.to_string(),
        code: MANIFEST_INVALID,
        message: format!(
            "plugin.toml now names {}: restart H7 to load it under that name",
            spec.name
        ),
        dir: spec.dir,
        origin: spec.origin,
        tier: spec.tier,
    }))
}

/// When `spec` loads, from `[load]` alone (`catalog::uses` is not asked:
/// a forced plugin is eager whatever it says). With no `[load] on`, its
/// triggers come from its commands, keys and tools (plugin API v3 12).
/// Each job it declares is a trigger either way (plugin API v3 23.5): a
/// job that fires must wake it.
// h7-lint: allow(plain-error) rt::lazy::plan's message, which plugins.list shows
fn load_of(spec: &PluginSpec) -> Result<Load, String> {
    let m = &spec.manifest;
    let jobs = m.schedule.keys().map(|j| format!("schedule:{j}"));
    let mut on: Vec<String> = m.load.on.clone();
    if !on.is_empty() {
        on.extend(jobs);
        let on: Vec<&str> = on.iter().map(String::as_str).collect();
        // h7-lint: allow(plain-error) the same message, shown in plugins.list
        return plan(&spec.name, &on, m.load.eager, None).map_err(|e| e.to_string());
    }
    let on = derived(
        &spec.name,
        m.commands.keys().map(String::as_str),
        m.keys.keys().map(String::as_str),
        m.tools.keys().map(String::as_str),
        m.schedule.keys().map(String::as_str),
    );
    let on: Vec<&str> = on.iter().map(String::as_str).collect();
    // h7-lint: allow(plain-error) the same message, shown in plugins.list
    plan(&spec.name, &on, m.load.eager, None).map_err(|e| e.to_string())
}

/// Whether the manifest makes `spec` eager: `[load] eager`, a forced
/// scope (a hook scope among them), a manifest the catalog refuses (its
/// stop at start is the visible error, never a silent lazy plugin), or a
/// written trigger nothing in 0.6 fires (`row:`; decision 12).
/// `folder:` and `file:` wait for a thread to open (`PluginHost::opened`),
/// and `tool:`, written or derived, for the agent's first call
/// (`PluginHost::tool_called`).
fn eager_by_manifest(spec: &PluginSpec) -> bool {
    let m = &spec.manifest;
    let forced = match catalog::uses(m, h7_services_api::registry::GRANTS) {
        Ok(u) => u.forced,
        Err(_) => return true,
    };
    let on: Vec<&str> = m.load.on.iter().map(String::as_str).collect();
    match plan(&spec.name, &on, m.load.eager, forced) {
        Err(_) | Ok(Load::Eager(_)) => true,
        Ok(Load::Lazy(triggers)) => (triggers.iter()).any(|t| matches!(t, Trigger::Row(_))),
        Ok(Load::Library) => false,
    }
}

/// Why the manifest loads `spec` at start, as its log says it: the scope
/// that forces it, `[load] eager = true` (with its `eager_why`), or a
/// trigger nothing fires yet. `None` when the manifest does not make it
/// eager, or the catalog refuses it (its stop says why).
fn start_reason(spec: &PluginSpec) -> Option<String> {
    let m = &spec.manifest;
    let forced = catalog::uses(m, h7_services_api::registry::GRANTS)
        .ok()?
        .forced;
    if let Some((service, scope)) = forced {
        return Some(format!("it holds {service} {scope}"));
    }
    if m.load.eager {
        return Some(match &m.load.eager_why {
            Some(why) => format!("[load] eager = true ({why})"),
            None => "[load] eager = true".into(),
        });
    }
    let on: Vec<&str> = m.load.on.iter().map(String::as_str).collect();
    match plan(&spec.name, &on, false, None).ok()? {
        Load::Lazy(triggers) => (triggers.into_iter())
            .find(|t| matches!(t, Trigger::Row(_)))
            .map(|t| format!("nothing fires {t} yet")),
        _ => None,
    }
}

// ---- API levels (plugin API v3 spec 16.5) --------------------------------

/// The plugin API each H7 release serves, oldest first. `[h7] min` names
/// an H7 release and a call's `since` a plugin API release: this table
/// joins the two. The last entry serves [`PLUGIN_API`]. A release that
/// adds plugin API adds a line.
pub const API_RELEASES: &[(Version, Version)] = &[(Version::new(0, 6, 0), Version::new(3, 0, 0))];

/// The plugin API H7 release `h7` serves: that of the last release in
/// [`API_RELEASES`] not newer than it. An older H7 counts as the first
/// one, since a plugin of this API cannot load on it anyway. A `-dev`
/// build counts as its release.
pub fn api_of(h7: &Version) -> Version {
    let first = API_RELEASES[0].1.clone();
    (API_RELEASES.iter())
        .rev()
        .find(|(release, _)| manifest::cmp_release(release, h7).is_le())
        .map_or(first, |(_, api)| api.clone())
}

/// The first H7 release that serves plugin API `api`, or `None` when no
/// release in [`API_RELEASES`] does.
pub fn h7_of(api: &Version) -> Option<Version> {
    (API_RELEASES.iter())
        .find(|(_, served)| manifest::cmp_release(served, api).is_ge())
        .map(|(release, _)| release.clone())
}

/// A release as the schema writes one: `3.2` or `3.2.1`.
pub fn release(text: &str) -> Option<Version> {
    let parts: Vec<&str> = text.split('.').collect();
    let n = |i: usize| parts.get(i).map_or(Some(0), |p| p.parse::<u64>().ok());
    match parts.len() {
        2 | 3 => Some(Version::new(n(0)?, n(1)?, n(2)?)),
        _ => None,
    }
}

/// Why `plugin` may not make the call `info`, or `None` when it may. A
/// `proposed` call works only for a plugin run from a dev folder (`dev`);
/// an `internal` one only for the plugins its schema lists in
/// `internal_for`.
pub fn level_refusal(
    info: &h7_services_api::rt::MethodInfo,
    plugin: &str,
    dev: bool,
) -> Option<String> {
    use h7_services_api::rt::Level as ApiLevel;
    let call = format!("{}.{}", info.service, info.method);
    match info.level {
        ApiLevel::Stable => None,
        ApiLevel::Proposed if dev => None,
        ApiLevel::Proposed => Some(format!(
            "{call} is proposed: only a plugin run from a dev folder may call it"
        )),
        ApiLevel::Internal if info.internal_for.contains(&plugin) => None,
        ApiLevel::Internal => Some(format!(
            "{call} is internal: only {} may call it",
            info.internal_for.join(", ")
        )),
    }
}

/// Why a plugin whose `[h7] min` is `min` may not use `what`, new in
/// plugin API `since`, or `None` when it may: the plugin would also load
/// on an older H7, which lacks it. Without `min` the plugin loads on the
/// first H7 of [`API_RELEASES`]. A `since` that is not a release is the
/// generator's to refuse, so it passes here.
pub fn since_refusal(what: &str, since: &str, min: Option<&Version>) -> Option<String> {
    let new_in = release(since)?;
    let floor = min.map_or_else(|| API_RELEASES[0].1.clone(), api_of);
    if manifest::cmp_release(&new_in, &floor).is_le() {
        return None;
    }
    let loads_on = match min {
        Some(min) => format!("[h7] min = \"{min}\""),
        None => "a plugin without [h7] min".to_string(),
    };
    let fix = match h7_of(&new_in) {
        Some(h7) => format!("set [h7] min = \"{h7}\""),
        None => format!("set [h7] min to the first H7 with plugin API {since}"),
    };
    Some(format!(
        "{what} is new in plugin API {since}, but {loads_on} also loads on an H7 with plugin API {}.{}: {fix}",
        floor.major, floor.minor
    ))
}
