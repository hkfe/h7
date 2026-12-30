//! The catalog's state, folded from its own log, and the merged lists.

use std::collections::{BTreeMap, BTreeSet};

use h7_errors::codes;
use h7_services_api::catalog_rules::{Place, check_option};
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::catalog::Option as CatOption;
use h7_services_api::registry;
use h7_store::frame::StoredEntry;
use prost::Message;

/// Everything the catalog log says, folded. Derived state (spec 6): kept in
/// redb by `own_log::folded`, rebuilt from the log when missing.
#[derive(Clone, PartialEq, prost::Message)]
pub(crate) struct Book {
    #[prost(message, repeated, tag = "1")]
    pub providers: Vec<c::ProviderSetEvent>,
    #[prost(btree_map = "string, message", tag = "2")]
    pub plugin_commands: BTreeMap<String, c::PluginCommandsSetEvent>,
    #[prost(btree_map = "string, message", tag = "3")]
    pub plugin_options: BTreeMap<String, c::PluginOptionsSetEvent>,
    /// Builtin setting values by id.
    #[prost(btree_map = "string, string", tag = "4")]
    pub values: BTreeMap<String, String>,
    /// Each thread's selection, by thread address.
    #[prost(btree_map = "string, message", tag = "5")]
    pub selections: BTreeMap<String, c::SelectedEvent>,
    /// The last merged lists written.
    #[prost(message, repeated, tag = "6")]
    pub commands: Vec<c::Command>,
    #[prost(message, repeated, tag = "7")]
    pub settings: Vec<CatOption>,
    #[prost(btree_map = "string, message", tag = "8")]
    pub plugin_actions: BTreeMap<String, c::PluginActionsSetEvent>,
    #[prost(message, repeated, tag = "9")]
    pub actions: Vec<c::Action>,
    /// When each thread's selection was written (Unix ms).
    #[prost(btree_map = "string, uint64", tag = "10")]
    pub selected_ms: BTreeMap<String, u64>,
}

fn decode<M: Message + Default>(e: &StoredEntry) -> Option<M> {
    match M::decode(e.entry.payload.as_ref()) {
        Ok(m) => Some(m),
        Err(err) => {
            tracing::warn!(
                code = %codes::INTERNAL,
                kind = %e.entry.kind,
                seq = e.entry.seq,
                "the catalog log holds an entry it cannot read: {err}"
            );
            None
        }
    }
}

/// Folds one entry of the catalog log into the book.
pub(crate) fn apply(book: &mut Book, e: &StoredEntry) {
    match e.entry.kind.as_str() {
        "catalog.provider_set" => {
            if let Some(p) = decode::<c::ProviderSetEvent>(e) {
                book.providers.retain(|old| old.id != p.id);
                book.providers.push(p);
            }
        }
        "catalog.provider_removed" => {
            if let Some(p) = decode::<c::ProviderRemovedEvent>(e) {
                book.providers.retain(|old| old.id != p.id);
            }
        }
        "catalog.plugin_commands_set" => {
            if let Some(p) = decode::<c::PluginCommandsSetEvent>(e) {
                if p.commands.is_empty() {
                    book.plugin_commands.remove(&p.plugin);
                } else {
                    book.plugin_commands.insert(p.plugin.clone(), p);
                }
            }
        }
        "catalog.plugin_options_set" => {
            if let Some(p) = decode::<c::PluginOptionsSetEvent>(e) {
                if p.options.is_empty() {
                    book.plugin_options.remove(&p.plugin);
                } else {
                    book.plugin_options.insert(p.plugin.clone(), p);
                }
            }
        }
        "catalog.plugin_actions_set" => {
            if let Some(p) = decode::<c::PluginActionsSetEvent>(e) {
                if p.actions.is_empty() {
                    book.plugin_actions.remove(&p.plugin);
                } else {
                    book.plugin_actions.insert(p.plugin.clone(), p);
                }
            }
        }
        "catalog.setting_changed" => {
            if let Some(s) = decode::<c::SettingChangedEvent>(e) {
                if s.value.is_empty() {
                    book.values.remove(&s.id);
                } else {
                    book.values.insert(s.id, s.value);
                }
            }
        }
        "catalog.selected" => {
            if let Some(s) = decode::<c::SelectedEvent>(e) {
                book.selected_ms.insert(s.thread.clone(), e.entry.time_ms);
                book.selections.insert(s.thread.clone(), s);
            }
        }
        "catalog.commands_set" => {
            if let Some(s) = decode::<c::CommandsSetEvent>(e) {
                book.commands = s.commands;
            }
        }
        "catalog.settings_set" => {
            if let Some(s) = decode::<c::SettingsSetEvent>(e) {
                book.settings = s.settings;
            }
        }
        "catalog.actions_set" => {
            if let Some(s) = decode::<c::ActionsSetEvent>(e) {
                book.actions = s.actions;
            }
        }
        _ => {}
    }
}

impl Book {
    /// Providers in display order.
    pub fn providers_in_order(&self) -> Vec<&c::ProviderSetEvent> {
        let mut all: Vec<&c::ProviderSetEvent> = self.providers.iter().collect();
        all.sort_by(|a, b| a.order.cmp(&b.order).then_with(|| a.id.cmp(&b.id)));
        all
    }

    pub fn provider(&self, id: &str) -> Option<&c::ProviderSetEvent> {
        self.providers.iter().find(|p| p.id == id)
    }
}

/// The client commands (contract spec 6.5): the `/` commands a window runs
/// itself, from the schema's registry, with the source `client`.
pub(crate) fn client_commands() -> Vec<c::Command> {
    registry::CLIENT_COMMANDS
        .iter()
        .map(|cmd| c::Command {
            name: cmd.name.to_owned(),
            description: cmd.doc.to_owned(),
            args_hint: String::new(),
            source: "client".to_owned(),
        })
        .collect()
}

/// The merged commands list: the client commands, then builtin, then
/// plugins by name, then the enabled providers in order. The first command
/// with a name keeps it.
pub(crate) fn merged_commands(builtin: &[c::Command], book: &Book) -> Vec<c::Command> {
    let client = client_commands();
    let plugins = book
        .plugin_commands
        .values()
        .flat_map(|p| p.commands.iter());
    let providers = book.providers_in_order();
    let skills = providers
        .iter()
        .filter(|p| p.enabled)
        .flat_map(|p| p.commands.iter());
    let mut seen = BTreeSet::new();
    client
        .iter()
        .chain(builtin)
        .chain(plugins)
        .chain(skills)
        .filter(|c| seen.insert(c.name.clone()))
        .cloned()
        .collect()
}

/// The merged actions list: the built-in client actions, then each
/// plugin's by plugin name. The first action with an id keeps it.
pub(crate) fn merged_actions(builtin: &[c::Action], book: &Book) -> Vec<c::Action> {
    let plugins = book.plugin_actions.values().flat_map(|p| p.actions.iter());
    let mut seen = BTreeSet::new();
    builtin
        .iter()
        .chain(plugins)
        .filter(|a| seen.insert(a.id.clone()))
        .cloned()
        .collect()
}

/// `o` with `value`, when the value is one it takes; else with none.
fn with_value(mut o: CatOption, value: Option<&String>) -> CatOption {
    // A secret's value is never in the catalog.
    o.value = value.filter(|_| o.secret != Some(true)).cloned();
    if o.value.is_some() && check_option(&o, Place::Settings).is_err() {
        o.value = None;
    }
    o
}

/// The merged settings list: builtin settings with their stored values,
/// then each plugin's options by plugin name with the values of its
/// settings file (`plugin_values`). The first option with an id keeps it.
pub(crate) fn merged_settings(
    builtin: &[CatOption],
    book: &Book,
    plugin_values: &BTreeMap<String, BTreeMap<String, String>>,
) -> Vec<CatOption> {
    let none = BTreeMap::new();
    let builtin = builtin
        .iter()
        .map(|o| with_value(o.clone(), book.values.get(&o.id)));
    let plugins = book.plugin_options.iter().flat_map(|(name, p)| {
        let values = plugin_values.get(name).unwrap_or(&none);
        p.options
            .iter()
            .map(move |o| with_value(o.clone(), values.get(&o.id)))
    });
    let mut seen = BTreeSet::new();
    builtin
        .chain(plugins)
        .filter(|o| seen.insert(o.id.clone()))
        .collect()
}
