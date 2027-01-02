//! The catalog service's calls and the server's own inputs (providers).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Weak};

use h7_errors::codes;
use h7_kernel::notice::{Notice, NoticeSink};
use h7_kernel::{Address, MsgId};
use h7_services_api::catalog::{self, CatalogService};
use h7_services_api::catalog_rules::{
    OptionFault, Place, model_segment, partition_options, resolve_selection,
};
use h7_services_api::errors::{CatalogError, ThreadError};
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::catalog::{ActionMode, Option as CatOption, OptionKind};
use h7_services_api::pb::intents::Caller;
use h7_services_api::pb::thread as t;
use h7_services_api::registry;
use h7_services_api::rt::{self, ServiceError};
use h7_services_host::own_log::{append_event, folded};
use h7_services_host::{CallCtx, Hosted, bad_argument, denied, internal};
use h7_store::store::Store;
use prost::Message;
use tokio::sync::{Mutex, watch};

use crate::book::{
    Book, Providers, Refused, apply, bound_actions, conflicts, interface_winners, merged_actions,
    merged_commands, merged_settings, own_name, takes_thread, thread_values,
};
use crate::settings::{PluginSettings, local_key, out_of_range, valid_plugin};

/// The catalog's id: its log and node are at `<node>/catalog/main`.
pub const LOG_ID: &str = "main";
/// Where `own_log::folded` keeps the folded book in redb.
const BOOK_KEY: &str = "svc/catalog/book";

/// Called after each append to the catalog log, so the replicator catches
/// up (Plan 8: `Replicator::appended`).
pub type AppendHook = Arc<dyn Fn(&Address) + Send + Sync>;

/// What H7 itself offers: its own commands and settings. Sources are set
/// to `builtin` whatever they say.
#[derive(Clone, Debug, Default)]
pub struct Builtins {
    pub commands: Vec<c::Command>,
    pub settings: Vec<CatOption>,
}

/// The person's own keys (plugin API v3 spec 10.2), laid over every
/// action's default keys. A chord that starts with a key H7 keeps is left
/// out and raised once as `h7/config_key_reserved`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct KeyBindings {
    /// `config.toml` `[keys]`: each action id's chords. An empty list
    /// unbinds the action.
    pub user: BTreeMap<String, Vec<String>>,
    /// The action ids a folder's `.h7/config.toml` `[keys]` unbinds. They
    /// win over `user`: a folder may only turn keys off.
    pub folder: Vec<String>,
}

/// What one plugin's manifest offers (spec 9.5): its commands, its
/// settings as Options and its `[keys]` as Actions. The catalog sets each
/// one's source to `plugin:<name>` and fills the values from the plugin's
/// settings file. `provides` names the interfaces it provides (plugin API
/// v3 13.2): the catalog offers a setting to pick among several
/// providers and lists the ones not picked as conflicts.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginOffer {
    pub commands: Vec<c::Command>,
    pub options: Vec<CatOption>,
    pub actions: Vec<c::Action>,
    pub provides: Vec<String>,
}

pub struct Catalog {
    store: Arc<Store>,
    log: Address,
    /// The actor that writes the server's own entries: `<node>/svc/catalog`.
    actor: Address,
    commands: Vec<c::Command>,
    settings: Vec<CatOption>,
    /// The built-in client actions, from the schema's action registry.
    actions: Vec<c::Action>,
    /// The person's own keys, applied to the merged actions list.
    keys: KeyBindings,
    files: Arc<dyn PluginSettings>,
    hook: Option<AppendHook>,
    /// One write at a time, from reading the book to its last entry, so two
    /// changes never merge against the same old book.
    write: Mutex<()>,
    /// What the plugin host offered last ([`Catalog::offer_plugins`]);
    /// `None` until its first offer. Changed only under `write`.
    offered: std::sync::Mutex<Option<BTreeMap<String, PluginOffer>>>,
    /// The last window a turn ran with, by provider and model
    /// ([`Catalog::window_reported`]).
    reported: std::sync::Mutex<BTreeMap<(String, String), u32>>,
    /// The route each thread last named through `follow_route`, as it
    /// named it: an unset model stays unset.
    named: std::sync::Mutex<BTreeMap<String, t::Route>>,
    /// A pick that moved a thread, until the thread names a route: the
    /// options other than mode and effort, which the thread does not
    /// name back, come from it. With whether it named an account.
    moving: std::sync::Mutex<BTreeMap<String, (c::SelectedEvent, bool)>>,
    /// The accounts of each provider ([`Catalog::name_accounts`]).
    accounts: std::sync::Mutex<BTreeMap<String, Vec<c::Account>>>,
    /// A fork's thread setting values, by the fork's address, until it
    /// has a Selection to keep them in ([`Catalog::forked`]).
    forks: std::sync::Mutex<BTreeMap<String, BTreeMap<String, String>>>,
    /// Where `h7/catalog_name_collision` goes; none until the server
    /// attaches it. Weak: the sink's chain holds the store and the
    /// keeper, so a strong handle here would keep them open after stop.
    notices: std::sync::OnceLock<Weak<dyn NoticeSink>>,
    /// The names raised since the list was last empty, by kind and name,
    /// so each is raised once (contract spec 8.8), this run or the last.
    raised: std::sync::Mutex<BTreeSet<(i32, String)>>,
    /// The person's `[keys]` chords left out, by action id and chord, and
    /// whether the sink has their `h7/config_key_reserved` notice. Each is
    /// logged once and raised once.
    refused: std::sync::Mutex<BTreeMap<(String, String), bool>>,
    /// The conflicts list after each merge, for `/plugin`.
    conflicts: watch::Sender<Vec<c::Conflict>>,
    /// The plugin each named interface goes to after each merge, for the
    /// plugin host.
    interfaces: watch::Sender<BTreeMap<String, String>>,
}

/// What a `h7/catalog_name_collision` notice says: the name, who keeps it
/// and who lost it.
fn collision_detail(row: &c::Conflict) -> String {
    let setting = matches!(
        c::ConflictKind::try_from(row.kind),
        Ok(c::ConflictKind::Setting)
    );
    // An interface's row is the builtin setting that picks among its
    // providers: no plugin offers that setting.
    if let Some(name) = row.name.strip_prefix("interfaces/").filter(|_| setting) {
        return format!(
            "{} and {} both provide {name}: the setting {} picks {}",
            row.winner,
            row.losers.join(", "),
            row.name,
            row.winner
        );
    }
    let what = match c::ConflictKind::try_from(row.kind) {
        Ok(c::ConflictKind::Command) => format!("the command /{}", row.name),
        Ok(c::ConflictKind::Setting) => format!("the setting {}", row.name),
        Ok(c::ConflictKind::Action) => format!("the action {}", row.name),
        Ok(c::ConflictKind::Key) => format!("the key {}", row.name),
        _ => row.name.clone(),
    };
    format!(
        "{what} is offered by {} and {}: {} keeps it",
        row.winner,
        row.losers.join(", "),
        row.winner
    )
}

/// Who a write is for: the call's cause, taint and caller, or the server.
struct Origin {
    actor: Address,
    cause: Option<MsgId>,
    taint: u32,
}

impl Origin {
    fn call(ctx: &CallCtx) -> Origin {
        Origin {
            actor: ctx.caller().clone(),
            cause: Some(ctx.trace()),
            taint: ctx.taint().bits(),
        }
    }
}

fn other(e: ServiceError) -> CatalogError {
    CatalogError::Other(e)
}

/// The tool a pick needs besides `catalog:select`: it changes the
/// thread's settings through the thread's own calls, which need it.
pub const THREAD_CONTROL: &str = "thread:control";
/// The tool a pick of another account needs besides `thread:control`
/// (owner decision, 31 Dec). The catalog's own grant holds it, so the
/// thread lets the catalog's `set_route` through: the catalog checks its
/// caller first.
pub const ACCOUNTS_USE: &str = "accounts:use";
/// The option ids the thread applies itself (`set_effort`, `set_mode`).
const EFFORT: &str = "effort";
const MODE: &str = "mode";

/// One call to the thread a pick is for, with the catalog's own grant.
async fn thread_call(
    ctx: &CallCtx,
    thread: &Address,
    method: &str,
    args: Vec<u8>,
) -> Result<Vec<u8>, CatalogError> {
    ctx.call(thread.clone(), method, args).await.map_err(other)
}

/// The route a pick names: its provider, model and account.
fn route_of(s: &c::SelectedEvent) -> t::Route {
    t::Route {
        backend: s.provider.clone(),
        model: Some(s.model.clone()),
        account: s.account.clone(),
    }
}

/// The route to ask for. A pick that keeps the route sends it as the
/// thread last named it: a thread on its backend's default model names
/// none, and asking for that model by id would move it.
///
/// Its account is the one the pick named, if any (empty: the default
/// login): the thread keeps its own otherwise, whatever is known of it here.
fn route_for(
    next: &c::SelectedEvent,
    new_route: bool,
    named: Option<&t::Route>,
    account: Option<&str>,
) -> t::Route {
    let route = match named {
        Some(r)
            if !new_route
                && r.backend == next.provider
                && r.account.as_deref().filter(|a| !a.is_empty()) == next.account.as_deref()
                && r.model.as_deref().is_none_or(str::is_empty) =>
        {
            t::Route {
                backend: r.backend.clone(),
                model: None,
                account: None,
            }
        }
        _ => route_of(next),
    };
    t::Route {
        account: account.map(str::to_owned),
        ..route
    }
}

/// A pick's route as the thread labels one: `provider model (account)`.
fn route_label(s: &c::SelectedEvent) -> String {
    let mut out = format!("{} {}", s.provider, s.model);
    if let Some(account) = &s.account {
        out.push_str(&format!(" ({account})"));
    }
    out
}

fn same_route(a: &c::SelectedEvent, b: &c::SelectedEvent) -> bool {
    a.provider == b.provider && a.model == b.model && a.account == b.account
}

/// What the thread did with a pick.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Applied {
    /// The route waits for the thread's turn to end.
    pending: bool,
    /// A hook asked the person; the answer decides later.
    asked: bool,
    /// The thread took the route itself, so it names it through
    /// `follow_route` and the catalog writes no `selected`.
    routed: bool,
}

/// Makes `next` the thread's settings (routes spec 6.2: a pick changes
/// what the thread runs on, not only what clients show).
///
/// A new provider, model or account is one `set_route` with the whole
/// route, the picked mode and effort, and the caller. The thread applies
/// them, or keeps them waiting while it is busy, and names the route back
/// through `follow_route`, so the catalog neither calls `set_mode` or
/// `set_effort` nor writes `selected` for it.
///
/// A new mode or effort on the same route also asks `set_route` first:
/// while a route waits, the pick replaces the waiting request, so it
/// reaches the new backend and never the old one. When the thread answers
/// that it runs this route and none waits, `effort` and `mode` go as
/// `set_effort` and `set_mode`. A cleared effort is `default`; a cleared
/// mode goes back to the model's default mode, if it names one. Other
/// options are only recorded. The first call the thread refuses stops the
/// pick, with the thread's error; what it took before stays.
#[allow(clippy::too_many_arguments)]
async fn apply_pick(
    ctx: &CallCtx,
    thread: &Address,
    current: Option<&c::SelectedEvent>,
    next: &c::SelectedEvent,
    options: &[CatOption],
    caller: Option<&Caller>,
    named: Option<&t::Route>,
    account: Option<&str>,
    keep_login: bool,
) -> Result<Applied, CatalogError> {
    // A missing tool is the caller's to fix (error codes spec 6.4).
    if !ctx.allows(THREAD_CONTROL) {
        return Err(other(ServiceError::new(
            codes::TOOL_NOT_GRANTED.as_str(),
            format!("a pick changes {thread}'s settings, which needs {THREAD_CONTROL}"),
            "ask for a grant that lists this tool",
        )));
    }
    // The account the thread runs or waits for: the route it last named,
    // else the pick.
    let running = match named {
        Some(r) => r.account.as_deref().filter(|a| !a.is_empty()),
        None => current.and_then(|s| s.account.as_deref()),
    };
    if next.account.as_deref() != running && !ctx.allows(ACCOUNTS_USE) {
        return Err(other(
            ThreadError::ThreadRouteAccount {
                to: route_label(next),
            }
            .into(),
        ));
    }
    let new_route = current.is_none_or(|s| !same_route(s, next));
    let settings = [EFFORT, MODE]
        .iter()
        .any(|id| current.and_then(|s| s.options.get(*id)) != next.options.get(*id));
    if new_route || settings {
        let args = t::SetRouteRequest {
            route: Some(route_for(next, new_route, named, account)),
            mode: next.options.get(MODE).cloned(),
            effort: next.options.get(EFFORT).cloned(),
            caller: caller.cloned(),
            keep_account: (!ctx.allows(ACCOUNTS_USE)).then_some(true),
            keep_login: keep_login.then_some(true),
        };
        let reply = thread_call(ctx, thread, "set_route", args.encode_to_vec()).await?;
        let reply = t::SetRouteReply::decode(reply.as_slice()).map_err(|e| {
            other(internal(format!(
                "{thread} answered set_route unreadably: {e}"
            )))
        })?;
        if reply.changed || reply.pending || reply.asked {
            return Ok(Applied {
                pending: reply.pending,
                asked: reply.asked,
                routed: true,
            });
        }
    }
    // The thread runs this route and none waits: as before routes.
    let empty = BTreeMap::new();
    let before = match current {
        Some(s) if !new_route => &s.options,
        _ => &empty,
    };
    for id in [EFFORT, MODE] {
        let now = next.options.get(id);
        if now == before.get(id) {
            continue;
        }
        let (method, args) = if id == EFFORT {
            let effort = now.cloned().unwrap_or_else(|| "default".to_owned());
            ("set_effort", t::SetEffortRequest { effort }.encode_to_vec())
        } else {
            let fallback = options
                .iter()
                .find(|o| o.id == MODE)
                .and_then(|o| o.default.clone());
            let Some(mode) = now.cloned().or(fallback) else {
                continue;
            };
            ("set_mode", t::SetModeRequest { mode }.encode_to_vec())
        };
        thread_call(ctx, thread, method, args).await?;
    }
    Ok(Applied::default())
}

/// `m`'s value, even when a thread panicked while it held it.
fn lock<T>(m: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// The command that `name` is an alias of, in any case. The merge has
/// left each alias to one command.
fn aliased<'a>(commands: &'a [c::Command], name: &str) -> Option<&'a c::Command> {
    commands
        .iter()
        .find(|cmd| cmd.aliases.iter().any(|a| a.eq_ignore_ascii_case(name)))
}

/// A command name without its leading `/`, and not shadowed: only the
/// merge sets `shadowed_by`.
fn bare(mut cmd: c::Command) -> c::Command {
    if let Some(name) = cmd.name.strip_prefix('/') {
        cmd.name = name.to_owned();
    }
    cmd.shadowed_by = None;
    cmd
}

/// The built-in client actions (spec 5.7): every action of the schema's
/// registry, global, with the default keys the schema gives. Most leave
/// their keys to each client.
pub fn builtin_actions() -> Vec<c::Action> {
    registry::ACTIONS
        .iter()
        .map(|a| c::Action {
            id: a.id.to_owned(),
            label: a.label.to_owned(),
            doc: a.doc.to_owned(),
            keys: a.keys.iter().map(|k| (*k).to_owned()).collect(),
            mode: ActionMode::Global as i32,
            source: "builtin".to_owned(),
            keys_from: None,
        })
        .collect()
}

/// Why a plugin's action is not listed.
#[derive(Debug, Clone, PartialEq)]
enum ActionFault {
    /// Its id is not `<plugin>.<name>`.
    NotOwn {
        id: String,
        plugin: String,
    },
    UnknownMode {
        id: String,
        mode: i32,
    },
    BlankKey {
        id: String,
    },
    Repeated {
        id: String,
    },
}

impl ActionFault {
    fn id(&self) -> &str {
        match self {
            ActionFault::NotOwn { id, .. }
            | ActionFault::UnknownMode { id, .. }
            | ActionFault::BlankKey { id }
            | ActionFault::Repeated { id } => id,
        }
    }

    /// The call error the schema names: the action's id, and the bad
    /// value when there is one.
    fn error(&self) -> CatalogError {
        let value = match self {
            ActionFault::UnknownMode { mode, .. } => mode.to_string(),
            _ => String::new(),
        };
        CatalogError::CatalogBadValue {
            id: self.id().to_owned(),
            value,
        }
        .with_cause(self.to_string())
    }
}

impl std::fmt::Display for ActionFault {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ActionFault::NotOwn { id, plugin } => {
                write!(f, "action {id:?} is not {plugin}.<name>")
            }
            ActionFault::UnknownMode { id, mode } => {
                write!(f, "action {id:?} has an unknown mode {mode}")
            }
            ActionFault::BlankKey { id } => write!(f, "action {id:?} has a blank key"),
            ActionFault::Repeated { id } => write!(f, "action {id:?} is repeated"),
        }
    }
}

/// `a` as one of plugin `plugin`'s actions, with its source set. Its id is
/// `<plugin>.<name>`: a plugin names only its own actions. An unset mode
/// is global; an empty label is the name.
fn plugin_action(plugin: &str, mut a: c::Action) -> Result<c::Action, ActionFault> {
    let Some(name) =
        a.id.strip_prefix(plugin)
            .and_then(|rest| rest.strip_prefix('.'))
            .filter(|name| !name.trim().is_empty())
            .map(str::to_owned)
    else {
        return Err(ActionFault::NotOwn {
            id: a.id,
            plugin: plugin.to_owned(),
        });
    };
    match ActionMode::try_from(a.mode) {
        Ok(ActionMode::Unspecified) => a.mode = ActionMode::Global as i32,
        Ok(_) => {}
        Err(_) => {
            return Err(ActionFault::UnknownMode {
                id: a.id,
                mode: a.mode,
            });
        }
    }
    if a.keys.iter().any(|k| k.trim().is_empty()) {
        return Err(ActionFault::BlankKey { id: a.id });
    }
    if a.label.trim().is_empty() {
        a.label = name;
    }
    a.source = format!("plugin:{plugin}");
    Ok(a)
}

/// Plugin `plugin`'s actions, each checked; a repeated id is a fault.
fn plugin_actions(plugin: &str, actions: Vec<c::Action>) -> Vec<Result<c::Action, ActionFault>> {
    let mut ids = BTreeSet::new();
    actions
        .into_iter()
        .map(|a| {
            let a = plugin_action(plugin, a)?;
            if ids.insert(a.id.clone()) {
                Ok(a)
            } else {
                Err(ActionFault::Repeated { id: a.id })
            }
        })
        .collect()
}

/// `offer` as plugin `name`'s contribution: sources set, values cleared,
/// and what may not be published left out with a warning.
fn cleaned(name: &str, offer: PluginOffer) -> PluginOffer {
    let source = format!("plugin:{name}");
    let mut names = BTreeSet::new();
    let commands = offer
        .commands
        .into_iter()
        .map(bare)
        .filter(|cmd| {
            let ok = !cmd.name.trim().is_empty() && names.insert(cmd.name.clone());
            if !ok {
                tracing::warn!(code = %codes::CATALOG_BAD_VALUE, plugin = %name, "command {:?} is left out: its name is empty or repeated", cmd.name);
            }
            ok
        })
        .map(|mut cmd| {
            cmd.source = source.clone();
            cmd
        })
        .collect();
    let options = offer
        .options
        .into_iter()
        .map(|mut o| {
            o.source = source.clone();
            o.value = None;
            o
        })
        .collect();
    let (options, faults) = partition_options(options, Place::Settings);
    for f in faults {
        tracing::warn!(code = %codes::CATALOG_BAD_VALUE, plugin = %name, "a setting is left out: {f}");
    }
    let actions = plugin_actions(name, offer.actions)
        .into_iter()
        .filter_map(|a| {
            a.inspect_err(|f| {
                tracing::warn!(code = %codes::CATALOG_BAD_VALUE, plugin = %name, "an action is left out: {f}");
            })
            .ok()
        })
        .collect();
    PluginOffer {
        commands,
        options,
        actions,
        provides: offer.provides,
    }
}

/// A publishing fault as the call error the schema names.
fn fault_error(f: &OptionFault) -> CatalogError {
    let (id, value) = match f {
        OptionFault::EmptyId { .. } => (String::new(), String::new()),
        OptionFault::BadValue { id, value, .. } => (id.clone(), value.clone()),
        OptionFault::DuplicateChoice { id, value } => (id.clone(), value.clone()),
        OptionFault::EmptyLabel { id }
        | OptionFault::BadSource { id, .. }
        | OptionFault::DisabledWithoutReason { id }
        | OptionFault::ReasonWhileEnabled { id }
        | OptionFault::UnknownKind { id }
        | OptionFault::NoChoices { id }
        | OptionFault::ChoicesOnOtherKind { id }
        | OptionFault::ValueOnModel { id }
        | OptionFault::DuplicateId { id } => (id.clone(), String::new()),
    };
    CatalogError::CatalogBadValue { id, value }.with_cause(f.to_string())
}

/// The provider of a backend or an account id.
fn provider_of(login: &str) -> &str {
    h7_accounts::backend_of(login).unwrap_or(login)
}

impl Catalog {
    /// The catalog of `node`, with its log in `store`. `files` holds the
    /// plugins' setting values; `hook` hears every append.
    pub fn new(
        node: &Address,
        store: Arc<Store>,
        builtins: Builtins,
        files: Arc<dyn PluginSettings>,
        hook: Option<AppendHook>,
    ) -> Result<Catalog, ServiceError> {
        let log = node
            .child("catalog", LOG_ID)
            .map_err(|e| internal(format!("the catalog address: {e}")))?;
        let actor = node
            .child("svc", "catalog")
            .map_err(|e| internal(format!("the catalog service address: {e}")))?;
        let commands = builtins
            .commands
            .into_iter()
            .map(|cmd| {
                let mut cmd = bare(cmd);
                cmd.source = "builtin".into();
                cmd
            })
            .filter(|cmd| !cmd.name.trim().is_empty())
            .collect();
        let settings = builtins
            .settings
            .into_iter()
            .map(|mut o| {
                o.source = "builtin".into();
                o.value = None;
                o
            })
            .collect();
        let (settings, faults) = partition_options(settings, Place::Settings);
        for f in faults {
            tracing::warn!(
                code = %codes::CATALOG_BAD_VALUE,
                "a builtin setting is left out: {f}"
            );
        }
        Ok(Catalog {
            store,
            log,
            actor,
            commands,
            settings,
            actions: builtin_actions(),
            keys: KeyBindings::default(),
            files,
            hook,
            write: Mutex::new(()),
            offered: std::sync::Mutex::new(None),
            reported: std::sync::Mutex::new(BTreeMap::new()),
            named: std::sync::Mutex::new(BTreeMap::new()),
            moving: std::sync::Mutex::new(BTreeMap::new()),
            accounts: std::sync::Mutex::default(),
            forks: std::sync::Mutex::new(BTreeMap::new()),
            notices: std::sync::OnceLock::new(),
            raised: std::sync::Mutex::new(BTreeSet::new()),
            refused: std::sync::Mutex::new(BTreeMap::new()),
            conflicts: watch::Sender::new(Vec::new()),
            interfaces: watch::Sender::new(BTreeMap::new()),
        })
    }

    /// The catalog with the person's own keys laid over the actions'
    /// defaults, from the next merge on.
    #[must_use]
    pub fn with_keys(mut self, keys: KeyBindings) -> Catalog {
        self.keys = keys;
        self
    }

    /// Raises each new conflict as `h7/catalog_name_collision` on `sink`
    /// from the next merge on. Only the first sink is kept. Taking them
    /// back clears every core notice of `<node>/svc/catalog`. The catalog
    /// holds it weakly: once the sink is gone, nothing is raised.
    pub fn attach_notices(&self, sink: Arc<dyn NoticeSink>) {
        let _ = self.notices.set(Arc::downgrade(&sink));
    }

    /// The conflicts list, after each merge (contract spec 8.8).
    pub fn conflicts(&self) -> watch::Receiver<Vec<c::Conflict>> {
        self.conflicts.subscribe()
    }

    /// The plugin each named interface goes to, by interface, after each
    /// merge: the setting `interfaces/<name>`, else the first provider by
    /// name (plugin API v3 13.2).
    pub fn interfaces(&self) -> watch::Receiver<BTreeMap<String, String>> {
        self.interfaces.subscribe()
    }

    /// Who provides each named interface, from the plugin host's last
    /// offer.
    fn interface_providers(&self) -> Providers {
        let offered = self
            .offered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut out = Providers::new();
        for (plugin, offer) in offered.iter().flatten() {
            for name in &offer.provides {
                out.entry(name.clone()).or_default().push(plugin.clone());
            }
        }
        out
    }

    /// Raises `h7/catalog_name_collision` once per kind and name. A row
    /// whose winner or losers change is not raised again, nor is one that
    /// goes and comes back while others are left: its notice is still
    /// open. When none is left, every core notice of `<node>/svc/catalog`
    /// is taken back, these and any other, and each name may be raised
    /// again.
    fn raise(&self, now: &[c::Conflict]) {
        let Some(sink) = self.notices.get().and_then(Weak::upgrade) else {
            return;
        };
        let mut raised = lock(&self.raised);
        if now.is_empty() {
            if !raised.is_empty() {
                raised.clear();
                sink.recovered(&self.actor);
                // That took back the refused chords' notices too.
                for shown in lock(&self.refused).values_mut() {
                    *shown = false;
                }
            }
            return;
        }
        for row in now {
            if !raised.insert((row.kind, row.name.clone())) {
                continue;
            }
            sink.notice(Notice::kernel(
                codes::CATALOG_NAME_COLLISION,
                self.actor.clone(),
                collision_detail(row),
            ));
        }
    }

    /// Logs each refused chord the first time it is seen and raises it as
    /// `h7/config_key_reserved` once the sink is attached. A chord already
    /// raised is not raised again on the next merge.
    fn refuse(&self, now: Vec<Refused>) {
        let sink = self.notices.get().and_then(Weak::upgrade);
        let mut refused = lock(&self.refused);
        for (id, chord, key) in now {
            let detail = format!(
                "config.toml [keys] binds {id} to {chord:?}, which starts with {key}, a key H7 keeps; that chord is left out"
            );
            let shown = refused.entry((id, chord)).or_insert_with(|| {
                tracing::warn!(code = %codes::CONFIG_KEY_RESERVED, "{detail}");
                false
            });
            if let (Some(sink), false) = (&sink, *shown) {
                *shown = true;
                sink.notice(Notice::kernel(
                    codes::CONFIG_KEY_RESERVED,
                    self.actor.clone(),
                    detail,
                ));
            }
        }
    }

    /// `<node>/catalog/main`: the log to follow and the node it shapes.
    pub fn log(&self) -> &Address {
        &self.log
    }

    fn server(&self) -> Origin {
        Origin {
            actor: self.actor.clone(),
            cause: None,
            taint: 0,
        }
    }

    async fn book(&self) -> Result<Book, ServiceError> {
        folded(&self.store, &self.log, BOOK_KEY, apply).await
    }

    async fn append<M: Message>(
        &self,
        event: &str,
        msg: &M,
        origin: &Origin,
    ) -> Result<(), ServiceError> {
        append_event(
            &self.store,
            &self.log,
            &origin.actor,
            &format!("catalog.{event}"),
            msg,
            origin.cause,
            origin.taint,
        )
        .await?;
        if let Some(hook) = &self.hook {
            hook(&self.log);
        }
        Ok(())
    }

    /// Each plugin's stored setting values; an unreadable file gives none.
    async fn plugin_values(
        &self,
        book: &Book,
    ) -> Result<BTreeMap<String, BTreeMap<String, String>>, ServiceError> {
        let names: Vec<String> = book.plugin_options.keys().cloned().collect();
        let files = Arc::clone(&self.files);
        tokio::task::spawn_blocking(move || {
            names
                .into_iter()
                .map(|name| {
                    let values = files.load(&name).unwrap_or_else(|e| {
                        tracing::warn!(code = %e.code, plugin = %name, "{}", e.message);
                        BTreeMap::new()
                    });
                    (name, values)
                })
                .collect::<BTreeMap<_, _>>()
        })
        .await
        .map_err(|e| internal(format!("reading plugin settings: {e}")))
    }

    async fn settings_of(&self, book: &Book) -> Result<Vec<CatOption>, ServiceError> {
        let values = self.plugin_values(book).await?;
        Ok(merged_settings(
            &self.settings,
            book,
            &values,
            &self.interface_providers(),
        ))
    }

    /// Writes the merged lists again where they changed. Every change ends
    /// here, and so does `publish`, so a change cut short is caught up.
    async fn republish(&self, origin: &Origin) -> Result<(), ServiceError> {
        let book = self.book().await?;
        let commands = merged_commands(&self.commands, &book);
        if commands != book.commands {
            self.append("commands_set", &c::CommandsSetEvent { commands }, origin)
                .await?;
        }
        let settings = self.settings_of(&book).await?;
        let providers = self.interface_providers();
        let found = conflicts(
            &self.commands,
            &self.actions,
            &settings,
            &book,
            &providers,
            &self.keys,
        );
        if settings != book.settings {
            self.append("settings_set", &c::SettingsSetEvent { settings }, origin)
                .await?;
        }
        let (actions, refused) = bound_actions(merged_actions(&self.actions, &book), &self.keys);
        if actions != book.actions {
            self.append("actions_set", &c::ActionsSetEvent { actions }, origin)
                .await?;
        }
        if found != book.conflicts {
            let ev = c::ConflictsSetEvent {
                conflicts: found.clone(),
            };
            self.append("conflicts_set", &ev, origin).await?;
        }
        self.raise(&found);
        self.refuse(refused);
        self.conflicts.send_replace(found);
        self.interfaces
            .send_replace(interface_winners(&providers, &book));
        Ok(())
    }

    /// Writes the merged lists if they differ from the last ones written:
    /// call it when the server starts (the builtins may have changed).
    /// The conflicts the last run listed were raised then, and their
    /// notices are still open: they are not raised again.
    pub async fn publish(&self) -> Result<(), ServiceError> {
        let _one = self.write.lock().await;
        let book = self.book().await?;
        *lock(&self.raised) = book
            .conflicts
            .into_iter()
            .map(|r| (r.kind, r.name))
            .collect();
        self.republish(&self.server()).await
    }

    /// A backend's whole report for one provider: its state, models and
    /// commands. A model's node ends in its id encoded by
    /// `catalog_rules::model_segment` (so `opus[1m]` is kept). Models with
    /// an empty id, an id too long once encoded, repeated models and
    /// malformed options are left out with a warning; commands get the
    /// source `skill:<id>`, options `provider:<id>`. A skill needs a thread
    /// (it goes to the thread's agent) and takes words when it has an
    /// args hint. `takes_over` and `default` are kept as the backend says.
    pub async fn offer_provider(&self, mut p: c::ProviderSetEvent) -> Result<(), ServiceError> {
        if self.log.child("provider", &p.id).is_err() {
            return Err(bad_argument(format!(
                "{:?} is not a provider id: use 1 to 128 of A-Z a-z 0-9 - _ . ~",
                p.id
            )));
        }
        if p.enabled {
            p.reason = None;
        } else if p.reason.as_deref().is_none_or(str::is_empty) {
            return Err(bad_argument(format!(
                "provider {} is disabled without a reason",
                p.id
            )));
        }
        let mut ids = BTreeSet::new();
        let mut has_default = false;
        let mut models = Vec::with_capacity(p.models.len());
        for mut m in std::mem::take(&mut p.models) {
            let fits = !m.id.is_empty() && self.log.child("model", &model_segment(&m.id)).is_ok();
            if !fits || !ids.insert(m.id.clone()) {
                tracing::warn!(
                    code = %codes::CATALOG_BAD_VALUE,
                    provider = %p.id,
                    "model {:?} is left out: its id is empty, repeated or too long for an address",
                    m.id
                );
                continue;
            }
            if m.label.trim().is_empty() {
                m.label = m.id.clone();
            }
            if m.context_window.is_none() {
                m.context_window = self.reported_window(&p.id, &m.id);
            }
            m.default = m.default && !has_default;
            has_default |= m.default;
            let source = format!("provider:{}", p.id);
            let options = std::mem::take(&mut m.options)
                .into_iter()
                .map(|mut o| {
                    o.source = source.clone();
                    o.value = None;
                    o
                })
                .collect();
            let (options, faults) = partition_options(options, Place::Model);
            for f in faults {
                tracing::warn!(code = %codes::CATALOG_BAD_VALUE, provider = %p.id, model = %m.id, "an option is left out: {f}");
            }
            m.options = options;
            models.push(m);
        }
        p.models = models;
        let mut names = BTreeSet::new();
        let skill = format!("skill:{}", p.id);
        p.commands = std::mem::take(&mut p.commands)
            .into_iter()
            .map(bare)
            .filter(|cmd| !cmd.name.trim().is_empty() && names.insert(cmd.name.clone()))
            .map(|mut cmd| {
                cmd.source = skill.clone();
                cmd.needs_thread = Some(true);
                cmd.takes_args = Some(!cmd.args_hint.trim().is_empty());
                cmd
            })
            .collect();
        let _one = self.write.lock().await;
        p.accounts = lock(&self.accounts).get(&p.id).cloned().unwrap_or_default();
        let book = self.book().await?;
        let origin = self.server();
        if book.provider(&p.id) != Some(&p) {
            self.append("provider_set", &p, &origin).await?;
        }
        self.republish(&origin).await
    }

    /// The accounts the user added, by provider: each provider carries its
    /// own, now and in its later offers.
    pub async fn name_accounts(
        &self,
        accounts: BTreeMap<String, Vec<c::Account>>,
    ) -> Result<(), ServiceError> {
        *lock(&self.accounts) = accounts;
        let book = self.book().await?;
        for p in book.providers_in_order() {
            let named = lock(&self.accounts).get(&p.id).cloned();
            if p.accounts != named.unwrap_or_default() {
                self.offer_provider(p.clone()).await?;
            }
        }
        Ok(())
    }

    /// A turn on `provider`'s `model` (unset: its default) ran with a
    /// window of `window` tokens (routes spec 7.3). A model the provider
    /// lists with no window takes it, now and in its later offers; a model
    /// with its own window keeps it.
    pub async fn window_reported(
        &self,
        provider: &str,
        model: Option<&str>,
        window: u64,
    ) -> Result<(), ServiceError> {
        let window = u32::try_from(window).unwrap_or(u32::MAX);
        if window == 0 {
            return Ok(());
        }
        let book = self.book().await?;
        let Some(p) = book.provider(provider) else {
            return Ok(());
        };
        let id = match model.filter(|m| !m.is_empty()) {
            Some(m) => m.to_owned(),
            None => match p.models.iter().find(|m| m.default).or(p.models.first()) {
                Some(m) => m.id.clone(),
                None => return Ok(()),
            },
        };
        lock(&self.reported).insert((provider.to_owned(), id.clone()), window);
        if !(p.models.iter()).any(|m| m.id == id && m.context_window.is_none()) {
            return Ok(());
        }
        self.offer_provider(p.clone()).await
    }

    /// The last window a turn on `provider`'s `model` ran with.
    fn reported_window(&self, provider: &str, model: &str) -> Option<u32> {
        lock(&self.reported)
            .get(&(provider.to_owned(), model.to_owned()))
            .copied()
    }

    /// A provider is gone (its backend is no longer installed).
    pub async fn remove_provider(&self, id: &str) -> Result<(), ServiceError> {
        let _one = self.write.lock().await;
        let book = self.book().await?;
        let origin = self.server();
        if book.provider(id).is_some() {
            self.append(
                "provider_removed",
                &c::ProviderRemovedEvent { id: id.to_owned() },
                &origin,
            )
            .await?;
        }
        self.republish(&origin).await
    }

    /// The plugin host's offers: every plugin it can start, by name, with
    /// what its manifest offers. The server's own entry point (spec 9.5),
    /// so the name is the host's, not a caller's. A command with no name
    /// or a name already listed, a malformed Option and an action that is
    /// not the plugin's own or is repeated are left out with a warning; a
    /// name that is not a plugin name is left out whole.
    ///
    /// The first offer replaces every plugin contribution in the log: a
    /// plugin no longer offered is taken out. Later offers write only the
    /// plugins whose offer changed since the last one, so a plugin's own
    /// `set_plugin_commands`, `set_plugin_options` or `set_plugin_actions`
    /// stays until its manifest offer changes. The merged lists are written
    /// again once, when they changed.
    pub async fn offer_plugins(
        &self,
        offers: BTreeMap<String, PluginOffer>,
    ) -> Result<(), ServiceError> {
        let offers: BTreeMap<String, PluginOffer> = offers
            .into_iter()
            .filter(|(name, _)| {
                let ok = valid_plugin(name);
                if !ok {
                    tracing::warn!(code = %codes::CATALOG_BAD_VALUE, plugin = %name, "not a plugin name: its commands, settings and actions are left out");
                }
                ok
            })
            .map(|(name, offer)| {
                let offer = cleaned(&name, offer);
                (name, offer)
            })
            .collect();
        let _one = self.write.lock().await;
        let before = self
            .offered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let book = self.book().await?;
        let mut names: BTreeSet<String> = offers.keys().cloned().collect();
        match &before {
            Some(b) => names.extend(b.keys().cloned()),
            None => {
                names.extend(book.plugin_commands.keys().cloned());
                names.extend(book.plugin_options.keys().cloned());
                names.extend(book.plugin_actions.keys().cloned());
            }
        }
        let origin = self.server();
        let none = PluginOffer::default();
        for name in names {
            let want = offers.get(&name).unwrap_or(&none);
            let last = before.as_ref().map(|b| b.get(&name).unwrap_or(&none));
            if last == Some(want) {
                continue;
            }
            let has_commands = book
                .plugin_commands
                .get(&name)
                .map_or(&[][..], |p| p.commands.as_slice());
            if has_commands != want.commands.as_slice() {
                let ev = c::PluginCommandsSetEvent {
                    plugin: name.clone(),
                    commands: want.commands.clone(),
                };
                self.append("plugin_commands_set", &ev, &origin).await?;
            }
            let has_options = book
                .plugin_options
                .get(&name)
                .map_or(&[][..], |p| p.options.as_slice());
            if has_options != want.options.as_slice() {
                let ev = c::PluginOptionsSetEvent {
                    plugin: name.clone(),
                    options: want.options.clone(),
                };
                self.append("plugin_options_set", &ev, &origin).await?;
            }
            let has_actions = book
                .plugin_actions
                .get(&name)
                .map_or(&[][..], |p| p.actions.as_slice());
            if has_actions != want.actions.as_slice() {
                let ev = c::PluginActionsSetEvent {
                    plugin: name.clone(),
                    actions: want.actions.clone(),
                };
                self.append("plugin_actions_set", &ev, &origin).await?;
            }
        }
        *self
            .offered
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(offers);
        self.republish(&origin).await
    }

    /// Who offers the command `name` in the merged commands list (a leading
    /// `/` is ignored): `client`, `builtin`, `plugin:<name>` or
    /// `skill:<provider>`. A name no command has may be one's alias.
    pub async fn command_source(&self, name: &str) -> Result<Option<String>, ServiceError> {
        let name = name.strip_prefix('/').unwrap_or(name);
        let book = self.book().await?;
        Ok(book
            .commands
            .iter()
            .find(|cmd| cmd.name == name)
            .or_else(|| aliased(&book.commands, name))
            .map(|cmd| cmd.source.clone()))
    }

    /// Whether `name` (a leading `/` is ignored) is an agent skill of the
    /// provider `thread` has selected, as the merged commands list names
    /// it: a skill another source shadows counts as `<provider>:<name>`. A
    /// thread with no selection, or no thread, takes a skill of any enabled
    /// provider. Names match in any case.
    pub async fn is_skill(&self, thread: Option<&str>, name: &str) -> Result<bool, ServiceError> {
        let name = name.strip_prefix('/').unwrap_or(name);
        let book = self.book().await?;
        let chosen = thread
            .and_then(|t| t.parse::<Address>().ok())
            .and_then(|t| book.selections.get(&t.to_string()))
            .map(|s| s.provider.clone());
        Ok(book.commands.iter().any(|cmd| {
            cmd.source
                .strip_prefix("skill:")
                .is_some_and(|p| chosen.as_deref().is_none_or(|c| c == p))
                && cmd.name.eq_ignore_ascii_case(name)
        }))
    }

    /// The name the owner of the listed command `name` knows it by (a
    /// leading `/` is ignored; names match in any case): for a command
    /// another source shadows, listed as `<plugin>:<name>` or
    /// `<provider>:<name>`, the part after the prefix; else `name` itself.
    ///
    /// An alias (plugin API v3 10.1) is the name its command's owner knows.
    pub async fn own_name(&self, name: &str) -> Result<String, ServiceError> {
        let name = name.strip_prefix('/').unwrap_or(name);
        let book = self.book().await?;
        if let Some(cmd) = book
            .commands
            .iter()
            .find(|cmd| cmd.shadowed_by.is_some() && cmd.name.eq_ignore_ascii_case(name))
        {
            return Ok(own_name(cmd).to_owned());
        }
        if !book
            .commands
            .iter()
            .any(|cmd| cmd.name.eq_ignore_ascii_case(name))
            && let Some(cmd) = aliased(&book.commands, name)
        {
            return Ok(own_name(cmd).to_owned());
        }
        Ok(name.to_owned())
    }

    /// Every provider, in display order, with its models and options, as
    /// `/model`, `/mode` and `/backend` read them.
    pub async fn providers(&self) -> Result<Vec<c::ProviderSetEvent>, ServiceError> {
        let book = self.book().await?;
        Ok(book.providers_in_order().into_iter().cloned().collect())
    }

    /// The pick of `thread` (an address), or `None` before its first.
    pub async fn selection(&self, thread: &str) -> Result<Option<c::SelectedEvent>, ServiceError> {
        let Ok(thread) = thread.parse::<Address>() else {
            return Ok(None);
        };
        let book = self.book().await?;
        Ok(book.selections.get(&thread.to_string()).cloned())
    }

    /// The caller's plugin name; anyone else is refused.
    fn plugin_of(ctx: &CallCtx, call: &str) -> Result<String, CatalogError> {
        ctx.plugin_name().map(str::to_owned).ok_or_else(|| {
            other(denied(format!(
                "catalog.{call} is for plugins; {} is not one",
                ctx.caller()
            )))
        })
    }

    async fn select_now(
        &self,
        ctx: &CallCtx,
        req: c::SelectRequest,
    ) -> Result<Applied, CatalogError> {
        let thread: Address = req.thread.parse().map_err(|e| {
            other(bad_argument(format!(
                "{:?} is not a thread address: {e}",
                req.thread
            )))
        })?;
        let key = thread.to_string();
        let _one = self.write.lock().await;
        let book = self.book().await.map_err(other)?;
        let current = book.selections.get(&key);
        // A client may name the login the thread runs on: the catalog lists
        // each provider once, never its accounts.
        let provider_id = req
            .provider
            .as_deref()
            .map(|id| provider_of(id).to_owned())
            .or_else(|| current.map(|s| s.provider.clone()))
            .unwrap_or_default();
        let provider =
            book.provider(&provider_id)
                .ok_or_else(|| CatalogError::CatalogBadValue {
                    id: "provider".into(),
                    value: provider_id.clone(),
                })?;
        if !provider.enabled {
            return Err(CatalogError::CatalogDisabled {
                id: "provider".into(),
                reason: provider.reason.clone().unwrap_or_default(),
            });
        }
        let same_provider = current.is_some_and(|s| s.provider == provider.id);
        let model_id = match (&req.model, current) {
            (Some(m), _) => m.clone(),
            (None, Some(s)) if same_provider => s.model.clone(),
            // A new provider and no model named: its default, else its first.
            (None, _) => provider
                .models
                .iter()
                .find(|m| m.default)
                .or_else(|| provider.models.first())
                .map(|m| m.id.clone())
                .unwrap_or_default(),
        };
        let model = provider
            .models
            .iter()
            .find(|m| m.id == model_id)
            .ok_or_else(|| CatalogError::CatalogBadValue {
                id: "model".into(),
                value: model_id.clone(),
            })?;
        let empty = BTreeMap::new();
        let kept = current.map_or(&empty, |s| &s.options);
        let mut options = resolve_selection(&model.options, kept, &req.options)?;
        // The thread's own setting values stay whatever the model.
        options.extend(self.carried(&book, &key, current));
        // An empty account is the default login; none named keeps the
        // current one while the provider stays.
        let account = match &req.account {
            Some(a) => Some(a.clone()).filter(|a| !a.is_empty()),
            None if same_provider => current.and_then(|s| s.account.clone()),
            None => None,
        };
        let next = c::SelectedEvent {
            thread: key,
            provider: provider.id.clone(),
            model: model.id.clone(),
            options,
            account,
        };
        if current == Some(&next) {
            return Ok(Applied::default());
        }
        // What is picked here may be behind the thread: a pick of a model or
        // an option never moves it to another login.
        let keep_login =
            req.keep_login.unwrap_or(false) || (req.provider.is_none() && req.account.is_none());
        let named = lock(&self.named).get(&next.thread).cloned();
        let applied = apply_pick(
            ctx,
            &thread,
            current,
            &next,
            &model.options,
            req.caller.as_ref(),
            named.as_ref(),
            req.account.as_deref(),
            keep_login,
        )
        .await?;
        if applied.routed {
            // The thread names the route back while this call still holds
            // the write lock, so its follow finds the pick here.
            lock(&self.moving).insert(next.thread.clone(), (next, req.account.is_some()));
        } else {
            self.append("selected", &next, &Origin::call(ctx))
                .await
                .map_err(other)?;
            lock(&self.forks).remove(&next.thread);
        }
        Ok(applied)
    }

    /// The `seed_fill` setting (routes spec 7.3): the share of a target
    /// model's window a moved thread's history may fill.
    pub async fn seed_fill(&self) -> Result<f64, ServiceError> {
        Ok(self.book().await?.seed_fill())
    }

    /// The `context/max_per_turn` setting for `thread` (an address,
    /// plugin API v3 23.3): its own value, else the global one, else the
    /// default. It reads the book and never waits for the write lock.
    pub async fn max_per_turn(&self, thread: &str) -> Result<u32, ServiceError> {
        let key = thread
            .parse::<Address>()
            .map_or_else(|_| thread.to_owned(), |a| a.to_string());
        Ok(self.book().await?.max_per_turn(&key))
    }

    /// The thread names the route it runs or waits for (routes spec 6.5):
    /// `Selection` takes its provider, model and account. The options are
    /// kept while the provider and model stay; a mode or effort given
    /// replaces its option, and one not given leaves it.
    pub async fn follow(&self, req: c::FollowRouteRequest) -> Result<(), ServiceError> {
        self.follow_now(&self.server(), req)
            .await
            .map_err(ServiceError::from)
    }

    async fn follow_now(
        &self,
        origin: &Origin,
        req: c::FollowRouteRequest,
    ) -> Result<(), CatalogError> {
        let thread: Address = req.thread.parse().map_err(|e| {
            other(bad_argument(format!(
                "{:?} is not a thread address: {e}",
                req.thread
            )))
        })?;
        let Some(route) = req.route else {
            return Err(other(bad_argument("the route is missing")));
        };
        let key = thread.to_string();
        let _one = self.write.lock().await;
        lock(&self.named).insert(key.clone(), route.clone());
        let moving = lock(&self.moving).remove(&key);
        let book = self.book().await.map_err(other)?;
        let current = book.selections.get(&key);
        let provider = route.backend;
        // An unset model is the backend's default.
        let model = route
            .model
            .filter(|m| !m.is_empty())
            .or_else(|| {
                let models = &book.provider(&provider)?.models;
                let default = models.iter().find(|m| m.default).or(models.first());
                default.map(|m| m.id.clone())
            })
            .unwrap_or_default();
        let mut options = match current {
            Some(s) if s.provider == provider && s.model == model => s.options.clone(),
            _ => BTreeMap::new(),
        };
        // The thread's own setting values stay whatever the route.
        options.extend(self.carried(&book, &key, current));
        let account = route.account.filter(|a| !a.is_empty());
        // The pick that asked for this route: its other options come
        // with it. Mode and effort are the thread's to name, and so are its
        // own setting values: a set while the pick waited is newer.
        // Which account it is on, only a pick that named one knew.
        if let Some((pick, _)) = moving.filter(|(p, account_named)| {
            p.provider == provider && p.model == model && (!account_named || p.account == account)
        }) {
            let own = thread_values(&book.settings, &pick.options);
            let others = (pick.options.into_iter())
                .filter(|(id, _)| id != MODE && id != EFFORT && !own.contains_key(id));
            options.extend(others);
        }
        for (id, value) in [(MODE, req.mode), (EFFORT, req.effort)] {
            if let Some(value) = value.filter(|v| !v.is_empty()) {
                options.insert(id.to_owned(), value);
            }
        }
        let next = c::SelectedEvent {
            thread: key,
            provider,
            model,
            options,
            account,
        };
        if current != Some(&next) {
            self.append("selected", &next, origin)
                .await
                .map_err(other)?;
        }
        lock(&self.forks).remove(&next.thread);
        Ok(())
    }

    /// The thread setting values a thread keeps in its next Selection: its
    /// current ones, or for a fork with no Selection yet those it forked
    /// with. A fork's stay in memory until its first Selection is written.
    fn carried(
        &self,
        book: &Book,
        thread: &str,
        current: Option<&c::SelectedEvent>,
    ) -> BTreeMap<String, String> {
        match current {
            Some(s) => thread_values(&book.settings, &s.options),
            None => lock(&self.forks).get(thread).cloned().unwrap_or_default(),
        }
    }

    /// `child` was forked from `parent`: it starts with the parent's
    /// thread setting values (plugin API v3 spec 11.2). A value the fork
    /// already set is kept. Until the fork has a Selection they wait in
    /// memory; its first one takes them.
    pub async fn forked(&self, child: &str, parent: &str) -> Result<(), ServiceError> {
        let (Ok(child), Ok(parent)) = (child.parse::<Address>(), parent.parse::<Address>()) else {
            return Err(bad_argument("a fork names two thread addresses"));
        };
        let _one = self.write.lock().await;
        let book = self.book().await?;
        let values = match book.selections.get(&parent.to_string()) {
            Some(s) => thread_values(&book.settings, &s.options),
            None => return Ok(()),
        };
        if values.is_empty() {
            return Ok(());
        }
        let key = child.to_string();
        let Some(current) = book.selections.get(&key) else {
            lock(&self.forks).insert(key, values);
            return Ok(());
        };
        let mut next = current.clone();
        for (id, value) in values {
            next.options.entry(id).or_insert(value);
        }
        if &next != current {
            self.append("selected", &next, &self.server()).await?;
        }
        Ok(())
    }

    /// `set` in the thread layer: the value goes in the thread's
    /// Selection.options under the setting's id; empty clears it there.
    async fn set_thread(
        &self,
        ctx: &CallCtx,
        book: &Book,
        option: &CatOption,
        req: &c::SetRequest,
    ) -> Result<(), CatalogError> {
        if !takes_thread(option) {
            return Err(CatalogError::CatalogDisabled {
                id: req.id.clone(),
                reason: "it cannot be set for one thread: its plugin does not allow it".into(),
            });
        }
        let Some(raw) = req.thread.as_deref() else {
            return Err(other(bad_argument(
                "the thread layer needs the thread to set it for",
            )));
        };
        let thread: Address = raw.parse().map_err(|e| {
            other(bad_argument(format!(
                "{raw:?} is not a thread address: {e}"
            )))
        })?;
        if !ctx.allows(THREAD_CONTROL) {
            return Err(other(denied(format!(
                "a set changes {thread}'s settings, which needs {THREAD_CONTROL}"
            ))));
        }
        let Some(current) = book.selections.get(&thread.to_string()) else {
            return Err(CatalogError::CatalogDisabled {
                id: req.id.clone(),
                reason: "the thread has not started yet".into(),
            });
        };
        let mut next = current.clone();
        if req.value.is_empty() {
            next.options.remove(&req.id);
        } else {
            next.options.insert(req.id.clone(), req.value.clone());
        }
        if &next != current {
            self.append("selected", &next, &Origin::call(ctx))
                .await
                .map_err(other)?;
        }
        Ok(())
    }

    async fn set_now(&self, ctx: &CallCtx, req: c::SetRequest) -> Result<(), CatalogError> {
        let layer = req
            .layer
            .map(|l| c::SettingLayer::try_from(l).unwrap_or(c::SettingLayer::Unspecified));
        match layer {
            None | Some(c::SettingLayer::Global | c::SettingLayer::Thread) => {}
            Some(c::SettingLayer::Folder) => {
                return Err(CatalogError::CatalogDisabled {
                    id: req.id,
                    reason: "a repo's .h7/config.toml sets the folder layer; H7 never writes it"
                        .into(),
                });
            }
            Some(_) => {
                return Err(other(bad_argument(format!(
                    "{:?} is not a setting layer",
                    req.layer
                ))));
            }
        }
        let _one = self.write.lock().await;
        let book = self.book().await.map_err(other)?;
        let settings = self.settings_of(&book).await.map_err(other)?;
        let option = settings
            .iter()
            .find(|o| o.id == req.id)
            .ok_or_else(|| CatalogError::CatalogUnknownOption { id: req.id.clone() })?;
        // A secret's value never goes through the catalog (it would be
        // logged with the call): a client stores it with secrets.set_plugin.
        if option.secret == Some(true) {
            return Err(CatalogError::CatalogDisabled {
                id: req.id,
                reason: "a secret is stored with secrets.set_plugin, never through the catalog"
                    .into(),
            });
        }
        let asked = BTreeMap::from([(req.id.clone(), req.value.clone())]);
        resolve_selection(std::slice::from_ref(option), &BTreeMap::new(), &asked)?;
        if option.source == "builtin"
            && let Some(why) = out_of_range(&req.id, &req.value)
        {
            return Err(CatalogError::CatalogBadValue {
                id: req.id,
                value: req.value,
            }
            .with_cause(why));
        }
        if layer == Some(c::SettingLayer::Thread) {
            return self.set_thread(ctx, &book, option, &req).await;
        }
        let origin = Origin::call(ctx);
        match option.source.strip_prefix("plugin:") {
            Some(plugin) => {
                // The file holds the plugin's own key: `model`, not
                // `dispatch/model`.
                let key = local_key(plugin, &req.id).ok_or_else(|| {
                    other(internal(format!(
                        "the setting {} is not listed under its plugin {plugin}",
                        req.id
                    )))
                })?;
                let (files, plugin, id, value) = (
                    Arc::clone(&self.files),
                    plugin.to_owned(),
                    key.to_owned(),
                    req.value.clone(),
                );
                let kind = OptionKind::try_from(option.kind).unwrap_or(OptionKind::Text);
                let list = option.list == Some(true);
                tokio::task::spawn_blocking(move || files.save(&plugin, &id, &value, kind, list))
                    .await
                    .map_err(|e| other(internal(format!("saving a plugin setting: {e}"))))?
                    .map_err(other)?;
            }
            None => {
                let ev = c::SettingChangedEvent {
                    id: req.id,
                    value: req.value,
                };
                self.append("setting_changed", &ev, &origin)
                    .await
                    .map_err(other)?;
            }
        }
        self.republish(&origin).await.map_err(other)
    }

    async fn set_commands_now(
        &self,
        ctx: &CallCtx,
        req: c::SetPluginCommandsRequest,
    ) -> Result<(), CatalogError> {
        let plugin = Self::plugin_of(ctx, "set_plugin_commands")?;
        let mut names = BTreeSet::new();
        let mut commands = Vec::with_capacity(req.commands.len());
        for cmd in req.commands {
            let mut cmd = bare(cmd);
            if cmd.name.trim().is_empty() || !names.insert(cmd.name.clone()) {
                return Err(CatalogError::CatalogBadValue {
                    id: "name".into(),
                    value: cmd.name,
                });
            }
            cmd.source = format!("plugin:{plugin}");
            commands.push(cmd);
        }
        let _one = self.write.lock().await;
        let origin = Origin::call(ctx);
        let ev = c::PluginCommandsSetEvent { plugin, commands };
        self.append("plugin_commands_set", &ev, &origin)
            .await
            .map_err(other)?;
        self.republish(&origin).await.map_err(other)
    }

    async fn set_actions_now(
        &self,
        ctx: &CallCtx,
        req: c::SetPluginActionsRequest,
    ) -> Result<(), CatalogError> {
        let plugin = Self::plugin_of(ctx, "set_plugin_actions")?;
        let actions = plugin_actions(&plugin, req.actions)
            .into_iter()
            .collect::<Result<Vec<_>, _>>()
            .map_err(|f| f.error())?;
        let _one = self.write.lock().await;
        let origin = Origin::call(ctx);
        let ev = c::PluginActionsSetEvent { plugin, actions };
        self.append("plugin_actions_set", &ev, &origin)
            .await
            .map_err(other)?;
        self.republish(&origin).await.map_err(other)
    }

    async fn set_options_now(
        &self,
        ctx: &CallCtx,
        req: c::SetPluginOptionsRequest,
    ) -> Result<(), CatalogError> {
        let plugin = Self::plugin_of(ctx, "set_plugin_options")?;
        if !valid_plugin(&plugin) {
            return Err(other(bad_argument(format!(
                "{plugin:?} is not a plugin name"
            ))));
        }
        let source = format!("plugin:{plugin}");
        let options = req
            .options
            .into_iter()
            .map(|mut o| {
                o.source = source.clone();
                // The value comes from the plugin's settings file.
                o.value = None;
                o
            })
            .collect();
        let (options, faults) = partition_options(options, Place::Settings);
        if let Some(f) = faults.first() {
            return Err(fault_error(f));
        }
        let _one = self.write.lock().await;
        let origin = Origin::call(ctx);
        let ev = c::PluginOptionsSetEvent { plugin, options };
        self.append("plugin_options_set", &ev, &origin)
            .await
            .map_err(other)?;
        self.republish(&origin).await.map_err(other)
    }
}

impl CatalogService<CallCtx> for Catalog {
    fn select<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: c::SelectRequest,
    ) -> rt::BoxFuture<'a, Result<c::SelectReply, CatalogError>> {
        Box::pin(async move {
            let applied = self.select_now(ctx, req).await?;
            Ok(c::SelectReply {
                pending: Some(applied.pending),
                asked: Some(applied.asked),
            })
        })
    }

    /// Only an I0 caller with `catalog:follow` gets here (the schema's
    /// requires); the server's threads tell the catalog directly
    /// (`Catalog::follow`).
    fn follow_route<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: c::FollowRouteRequest,
    ) -> rt::BoxFuture<'a, Result<c::FollowRouteReply, CatalogError>> {
        Box::pin(async move {
            self.follow_now(&Origin::call(ctx), req).await?;
            Ok(c::FollowRouteReply {})
        })
    }

    fn set<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: c::SetRequest,
    ) -> rt::BoxFuture<'a, Result<c::SetReply, CatalogError>> {
        Box::pin(async move {
            self.set_now(ctx, req).await?;
            Ok(c::SetReply {})
        })
    }

    fn set_plugin_commands<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: c::SetPluginCommandsRequest,
    ) -> rt::BoxFuture<'a, Result<c::SetPluginCommandsReply, CatalogError>> {
        Box::pin(async move {
            self.set_commands_now(ctx, req).await?;
            Ok(c::SetPluginCommandsReply {})
        })
    }

    fn set_plugin_actions<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: c::SetPluginActionsRequest,
    ) -> rt::BoxFuture<'a, Result<c::SetPluginActionsReply, CatalogError>> {
        Box::pin(async move {
            self.set_actions_now(ctx, req).await?;
            Ok(c::SetPluginActionsReply {})
        })
    }

    fn set_plugin_options<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: c::SetPluginOptionsRequest,
    ) -> rt::BoxFuture<'a, Result<c::SetPluginOptionsReply, CatalogError>> {
        Box::pin(async move {
            self.set_options_now(ctx, req).await?;
            Ok(c::SetPluginOptionsReply {})
        })
    }
}

impl Hosted for Catalog {
    fn key(&self) -> &'static str {
        "catalog"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, ServiceError> {
        catalog::dispatch(self, ctx, method, args)
    }
}
