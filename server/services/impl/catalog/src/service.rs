//! The catalog service's calls and the server's own inputs (providers).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use h7_errors::codes;
use h7_kernel::{Address, MsgId};
use h7_services_api::catalog::{self, CatalogService};
use h7_services_api::catalog_rules::{
    OptionFault, Place, model_segment, partition_options, resolve_selection,
};
use h7_services_api::errors::CatalogError;
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::catalog::{ActionMode, Option as CatOption, OptionKind};
use h7_services_api::pb::thread as t;
use h7_services_api::registry;
use h7_services_api::rt::{self, ServiceError};
use h7_services_host::own_log::{append_event, folded};
use h7_services_host::{CallCtx, Hosted, bad_argument, denied, internal};
use h7_store::store::Store;
use prost::Message;
use tokio::sync::Mutex;

use crate::book::{Book, apply, merged_actions, merged_commands, merged_settings, own_name};
use crate::settings::{PluginSettings, valid_plugin};

/// The catalog's id: its log and node are at `<node>/catalog/main`.
pub const LOG_ID: &str = "main";
/// Where `own_log::folded` keeps the folded book in redb.
/// Another name folds the whole log again: the number goes up with a new
/// field of [`Book`].
const BOOK_KEY: &str = "svc/catalog/book-2";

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

/// What one plugin's manifest offers (spec 9.5): its commands, its
/// settings as Options and its `[keys]` as Actions. The catalog sets each
/// one's source to `plugin:<name>` and fills the values from the plugin's
/// settings file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct PluginOffer {
    pub commands: Vec<c::Command>,
    pub options: Vec<CatOption>,
    pub actions: Vec<c::Action>,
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
    files: Arc<dyn PluginSettings>,
    hook: Option<AppendHook>,
    /// One write at a time, from reading the book to its last entry, so two
    /// changes never merge against the same old book.
    write: Mutex<()>,
    /// What the plugin host offered last ([`Catalog::offer_plugins`]);
    /// `None` until its first offer. Changed only under `write`.
    offered: std::sync::Mutex<Option<BTreeMap<String, PluginOffer>>>,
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
            cause: Some(ctx.msg_id()),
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

/// Makes `next` the thread's settings (spec 9.5: a pick changes what the
/// thread runs on, not only what clients show): a new provider moves the
/// thread to that backend (`swap_backend`, which also takes the model),
/// a new model is `set_model`, and the `effort` and `mode` options are
/// `set_effort` and `set_mode`. A cleared effort is `default`; a cleared
/// mode goes back to the model's default mode, if it names one. Other
/// options are only recorded. The first call the thread refuses stops the
/// pick, with the thread's error; what it took before stays.
async fn apply_pick(
    ctx: &CallCtx,
    thread: &Address,
    current: Option<&c::SelectedEvent>,
    next: &c::SelectedEvent,
    options: &[CatOption],
) -> Result<(), CatalogError> {
    if !ctx.allows(THREAD_CONTROL) {
        return Err(other(denied(format!(
            "a pick changes {thread}'s settings, which needs {THREAD_CONTROL}"
        ))));
    }
    // With no earlier pick the thread's backend is not known here: the
    // thread answers `swapped: false` when it is already on it.
    let mut swapped = false;
    if current.is_none_or(|s| s.provider != next.provider) {
        let args = t::SwapBackendRequest {
            backend: next.provider.clone(),
            model: Some(next.model.clone()),
        };
        let reply = thread_call(ctx, thread, "swap_backend", args.encode_to_vec()).await?;
        swapped = t::SwapBackendReply::decode(reply.as_slice()).is_ok_and(|r| r.swapped);
    }
    // A model that the thread only reported is not chosen yet: a pick of
    // that very one is.
    let same_model = current.is_some_and(|s| {
        s.provider == next.provider && s.model == next.model && !s.follows.unwrap_or(false)
    });
    if !swapped && !same_model {
        let args = t::SetModelRequest {
            model: next.model.clone(),
        };
        thread_call(ctx, thread, "set_model", args.encode_to_vec()).await?;
    }
    let empty = BTreeMap::new();
    let before = match current {
        Some(s) if !swapped => &s.options,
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
    Ok(())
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

/// The provider of a backend or an account id: the catalog lists each
/// provider once, never its accounts.
fn provider_of(login: &str) -> &str {
    h7_accounts::backend_of(login).unwrap_or(login)
}

/// The name of `model` when the catalog has none for it.
fn unlisted(
    book: &Book,
    provider: &str,
    model: &str,
    label: impl Fn(&str, &str) -> String,
) -> Option<String> {
    let mut listed = book.provider(provider).into_iter().flat_map(|p| &p.models);
    let named = model.is_empty() || listed.any(|m| m.id == model);
    (!named).then(|| label(provider, model))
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
            files,
            hook,
            write: Mutex::new(()),
            offered: std::sync::Mutex::new(None),
        })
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
        Ok(merged_settings(&self.settings, book, &values))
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
        if settings != book.settings {
            self.append("settings_set", &c::SettingsSetEvent { settings }, origin)
                .await?;
        }
        let actions = merged_actions(&self.actions, &book);
        if actions != book.actions {
            self.append("actions_set", &c::ActionsSetEvent { actions }, origin)
                .await?;
        }
        Ok(())
    }

    /// Writes the merged lists if they differ from the last ones written:
    /// call it when the server starts (the builtins may have changed).
    pub async fn publish(&self) -> Result<(), ServiceError> {
        let _one = self.write.lock().await;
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
        let book = self.book().await?;
        let origin = self.server();
        if book.provider(&p.id) != Some(&p) {
            self.append("provider_set", &p, &origin).await?;
        }
        self.republish(&origin).await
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
    /// `skill:<provider>`.
    pub async fn command_source(&self, name: &str) -> Result<Option<String>, ServiceError> {
        let name = name.strip_prefix('/').unwrap_or(name);
        let book = self.book().await?;
        Ok(book
            .commands
            .iter()
            .find(|cmd| cmd.name == name)
            .map(|cmd| cmd.source.clone()))
    }

    /// The entry `seq` of `thread`'s log, written at `time_ms`, moved it to
    /// `login`, a backend or an account of one, with `model` if one was chosen for it. What was picked
    /// for the login it left counts no longer: neither its model nor its
    /// options run there, but the effort of a model that goes along stays
    /// between accounts of one provider, as on the thread. `label` names a provider's model for people.
    pub async fn moved(
        &self,
        thread: &Address,
        seq: u64,
        time_ms: u64,
        login: &str,
        model: Option<&str>,
        label: impl Fn(&str, &str) -> String,
    ) -> Result<(), ServiceError> {
        let key = thread.to_string();
        let _one = self.write.lock().await;
        let book = self.book().await?;
        // Told again: a pick made since then stays.
        let current = book.selections.get(&key);
        let known = match current.and_then(|s| s.moved_seq) {
            Some(known) => seq <= known,
            // A pick from before H7 noted the entry: its time says which
            // came first.
            None => book.selected_ms.get(&key).is_some_and(|ms| time_ms <= *ms),
        };
        if known {
            return Ok(());
        }
        let model = model.unwrap_or_default();
        let provider = provider_of(login).to_owned();
        let goes_along = current.filter(|s| s.provider == provider && s.model == model);
        let effort = goes_along.and_then(|s| s.options.get_key_value(EFFORT));
        let options = effort.map(|(id, e)| (id.clone(), e.clone()));
        let next = c::SelectedEvent {
            thread: key,
            model_label: unlisted(&book, &provider, model, label),
            provider,
            model: model.to_owned(),
            options: options.into_iter().collect(),
            moved_seq: Some(seq),
            follows: model.is_empty().then_some(true),
        };
        self.append("selected", &next, &self.server()).await
    }

    /// The entry `seq` of `thread`'s log says that it runs `model`. It counts
    /// for a thread that moved and for which nobody chose a model since.
    pub async fn reported(
        &self,
        thread: &Address,
        seq: u64,
        model: &str,
        label: impl Fn(&str, &str) -> String,
    ) -> Result<(), ServiceError> {
        let _one = self.write.lock().await;
        let book = self.book().await?;
        let Some(current) = book.selections.get(&thread.to_string()) else {
            return Ok(());
        };
        let before_the_move = current.moved_seq.is_none_or(|moved| seq <= moved);
        let picked = !current.follows.unwrap_or(false);
        if picked || before_the_move || model.is_empty() || current.model == model {
            return Ok(());
        }
        let next = c::SelectedEvent {
            model: model.to_owned(),
            model_label: unlisted(&book, &current.provider, model, label),
            ..current.clone()
        };
        self.append("selected", &next, &self.server()).await
    }

    /// The entry `seq` of `thread`'s log says that a person or client chose
    /// `model` on the thread itself. It replaces the model shown, with the
    /// options that were picked for that one.
    pub async fn chosen(
        &self,
        thread: &Address,
        seq: u64,
        model: &str,
        label: impl Fn(&str, &str) -> String,
    ) -> Result<(), ServiceError> {
        let _one = self.write.lock().await;
        let book = self.book().await?;
        let Some(current) = book.selections.get(&thread.to_string()) else {
            return Ok(());
        };
        // Told again: a pick made since then stays.
        if model.is_empty() || current.moved_seq.is_some_and(|known| seq <= known) {
            return Ok(());
        }
        let options = match current.model == model {
            true => current.options.clone(),
            false => BTreeMap::new(),
        };
        let next = c::SelectedEvent {
            model: model.to_owned(),
            model_label: unlisted(&book, &current.provider, model, label),
            options,
            moved_seq: Some(seq),
            follows: None,
            ..current.clone()
        };
        self.append("selected", &next, &self.server()).await
    }

    /// The last entry of `thread`'s log; `None` without one.
    async fn head_of(&self, thread: &Address) -> Result<Option<u64>, CatalogError> {
        let head = self.store.logs().head(thread).await;
        let head = head.map_err(|e| other(internal(format!("reading {thread}'s log: {e}"))))?;
        Ok((head.0 > 0).then_some(head.0))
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
    pub async fn own_name(&self, name: &str) -> Result<String, ServiceError> {
        let name = name.strip_prefix('/').unwrap_or(name);
        let book = self.book().await?;
        Ok(book
            .commands
            .iter()
            .find(|cmd| cmd.shadowed_by.is_some() && cmd.name.eq_ignore_ascii_case(name))
            .map_or(name, own_name)
            .to_owned())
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

    async fn select_now(&self, ctx: &CallCtx, req: c::SelectRequest) -> Result<(), CatalogError> {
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
        // A client may name the thread's own backend, which can be an account.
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
            (None, Some(s)) if same_provider && !s.model.is_empty() => s.model.clone(),
            // A new provider, or a thread that moved and did not start yet,
            // and no model named: the default, else the first.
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
        let options = resolve_selection(&model.options, kept, &req.options)?;
        let next = c::SelectedEvent {
            thread: key,
            provider: provider.id.clone(),
            model: model.id.clone(),
            options,
            moved_seq: current.and_then(|s| s.moved_seq),
            follows: None,
            model_label: None,
        };
        if current != Some(&next) {
            apply_pick(ctx, &thread, current, &next, &model.options).await?;
            // What the thread logged of it is this pick, told again later.
            let next = c::SelectedEvent {
                moved_seq: next.moved_seq.max(self.head_of(&thread).await?),
                ..next
            };
            self.append("selected", &next, &Origin::call(ctx))
                .await
                .map_err(other)?;
        }
        Ok(())
    }

    async fn set_now(&self, ctx: &CallCtx, req: c::SetRequest) -> Result<(), CatalogError> {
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
        let origin = Origin::call(ctx);
        match option.source.strip_prefix("plugin:") {
            Some(plugin) => {
                let (files, plugin, id, value) = (
                    Arc::clone(&self.files),
                    plugin.to_owned(),
                    req.id.clone(),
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
            self.select_now(ctx, req).await?;
            Ok(c::SelectReply {})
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
