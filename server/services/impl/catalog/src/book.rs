//! The catalog's state, folded from its own log, and the merged lists.

use std::collections::{BTreeMap, BTreeSet};

use h7_errors::codes;
use h7_services_api::catalog_rules::{Place, check_option};
use h7_services_api::pb::catalog as c;
use h7_services_api::pb::catalog::Option as CatOption;
use h7_services_api::pb::catalog::{LayerValue, SettingLayer};
use h7_services_api::registry;
use h7_store::frame::StoredEntry;
use prost::Message;

use crate::service::KeyBindings;
use crate::settings::setting_id;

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
    /// The last conflicts list written.
    #[prost(message, repeated, tag = "10")]
    pub conflicts: Vec<c::Conflict>,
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
        "catalog.conflicts_set" => {
            if let Some(s) = decode::<c::ConflictsSetEvent>(e) {
                book.conflicts = s.conflicts;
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

    /// The `seed_fill` setting: the default when unset or out of range.
    pub fn seed_fill(&self) -> f64 {
        crate::settings::seed_fill_of(
            self.values
                .get(crate::settings::SEED_FILL)
                .map(String::as_str),
        )
    }

    /// The `context/max_per_turn` setting for `thread` (an address as
    /// the book keys it): the thread's own value, else the global one,
    /// else the default.
    pub fn max_per_turn(&self, thread: &str) -> u32 {
        let id = crate::settings::MAX_PER_TURN;
        let own = (self.selections.get(thread)).and_then(|s| s.options.get(id));
        crate::settings::max_per_turn_of(
            own.map(String::as_str),
            self.values.get(id).map(String::as_str),
        )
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
            usage: None,
            needs_thread: None,
            takes_args: None,
            arg_option: None,
            shadowed_by: None,
            args: Vec::new(),
            aliases: Vec::new(),
            category: None,
            hidden: None,
        })
        .collect()
}

/// What a command that loses its name is listed under (contract spec 6.5):
/// `<plugin>:<name>` for a plugin's, `<provider>:<name>` for a skill. A
/// client or builtin command has no prefix: it is not listed again.
fn prefix(source: &str) -> Option<&str> {
    source
        .strip_prefix("plugin:")
        .or_else(|| source.strip_prefix("skill:"))
}

/// The merged commands list (contract spec 6.5): the client commands, then
/// builtin, then plugins by name, then the skills of each enabled provider
/// in order. The first of them with a name keeps it. A plugin command or a
/// skill that loses its name is listed as `<plugin>:<name>` or
/// `<provider>:<name>`, with `shadowed_by` the winner's source. Skills are
/// listed per provider: two providers' skills never take a name from each
/// other, as a client shows only those of the thread's provider.
///
/// Then the aliases (plugin API v3 10.1): a name always beats an alias,
/// and of two commands with one alias the first in the list keeps it. A
/// lost alias is dropped from its command and listed in `conflicts`. Only
/// a client, builtin or plugin command holds an alias: a skill named like
/// a kept alias loses its name to it, as to a plugin command's name.
pub(crate) fn merged_commands(builtin: &[c::Command], book: &Book) -> Vec<c::Command> {
    merge(builtin, book).0
}

/// One alias a command lost: (alias, who keeps it, who lost it), each by
/// its source.
type LostAlias = (String, String, String);

/// Drops each alias of `cmds` that a listed name, or an alias earlier in
/// the list, already holds. Names match in any case. Returns who holds
/// each name and alias, and what went.
fn settle_aliases(cmds: &mut [c::Command]) -> (BTreeMap<String, String>, Vec<LostAlias>) {
    let mut holders: BTreeMap<String, String> = BTreeMap::new();
    for cmd in cmds.iter() {
        holders
            .entry(cmd.name.to_ascii_lowercase())
            .or_insert_with(|| cmd.source.clone());
    }
    let mut gone = Vec::new();
    for cmd in cmds.iter_mut() {
        let source = cmd.source.clone();
        cmd.aliases.retain(|alias| {
            let key = alias.to_ascii_lowercase();
            match holders.get(&key) {
                Some(winner) => {
                    gone.push((key, winner.clone(), source.clone()));
                    false
                }
                None => {
                    holders.insert(key, source.clone());
                    true
                }
            }
        });
    }
    (holders, gone)
}

/// The merged commands list and the aliases its commands lost.
fn merge(builtin: &[c::Command], book: &Book) -> (Vec<c::Command>, Vec<LostAlias>) {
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
    // Who keeps each name, by its source. A typed name comes lowercased, so
    // names that differ only in case are one name.
    let mut owners: BTreeMap<String, String> = BTreeMap::new();
    // Every listed (name, source), so nothing is listed twice.
    let mut listed = BTreeSet::new();
    let mut out = Vec::new();
    let mut list = |cmd: c::Command, out: &mut Vec<c::Command>| {
        if listed.insert((cmd.name.clone(), cmd.source.clone())) {
            out.push(cmd);
        }
    };
    let shadowed = |cmd: &c::Command, winner: &str| {
        prefix(&cmd.source).map(|p| c::Command {
            name: format!("{p}:{}", cmd.name),
            shadowed_by: Some(winner.to_owned()),
            ..cmd.clone()
        })
    };
    for cmd in client.iter().chain(builtin).chain(plugins) {
        let key = cmd.name.to_ascii_lowercase();
        match owners.get(&key) {
            Some(winner) => {
                if let Some(cmd) = shadowed(cmd, winner.as_str()) {
                    list(cmd, &mut out);
                }
            }
            None => {
                owners.insert(key, cmd.source.clone());
                list(cmd.clone(), &mut out);
            }
        }
    }
    // The aliases are settled before the skills, so a skill never holds
    // one and loses its name to a kept one.
    let (holders, gone) = settle_aliases(&mut out);
    for cmd in skills {
        let key = cmd.name.to_ascii_lowercase();
        match holders.get(&key) {
            Some(winner) => {
                if let Some(cmd) = shadowed(cmd, winner.as_str()) {
                    list(cmd, &mut out);
                }
            }
            None => {
                let mut cmd = cmd.clone();
                cmd.aliases
                    .retain(|a| !holders.contains_key(&a.to_ascii_lowercase()));
                list(cmd, &mut out);
            }
        }
    }
    (out, gone)
}

/// The name its owner knows a listed command by: a command listed with
/// `shadowed_by` set is `<prefix>:<name>`, and its owner knows it as
/// `<name>`; any other is its own name.
pub(crate) fn own_name(cmd: &c::Command) -> &str {
    if cmd.shadowed_by.is_none() {
        return &cmd.name;
    }
    prefix(&cmd.source)
        .and_then(|p| cmd.name.strip_prefix(p))
        .and_then(|rest| rest.strip_prefix(':'))
        .unwrap_or(&cmd.name)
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

/// One chord of the person's `[keys]` left out because it starts with a
/// key H7 keeps: (action id, chord, the reserved key).
pub(crate) type Refused = (String, String, String);

/// `actions` with the person's own keys applied (plugin API v3 spec 10.2):
/// an id a folder's `.h7/config.toml` unbinds gets no keys and
/// `keys_from = folder`; else an id in `config.toml` `[keys]` gets those
/// chords and `keys_from = user`. A chord that starts with a key H7 keeps
/// (the schema's `[reserved]`) is left out and returned.
pub(crate) fn bound_actions(
    actions: Vec<c::Action>,
    keys: &KeyBindings,
) -> (Vec<c::Action>, Vec<Refused>) {
    let mut refused = Vec::new();
    let actions = actions
        .into_iter()
        .map(|mut a| {
            if keys.folder.contains(&a.id) {
                a.keys.clear();
                a.keys_from = Some("folder".to_owned());
            } else if let Some(chords) = keys.user.get(&a.id) {
                let surface = a.mode == c::ActionMode::Surface as i32;
                let mut kept = Vec::new();
                for chord in chords {
                    match registry::reserved_start(chord, surface) {
                        Some(key) => refused.push((a.id.clone(), chord.clone(), key)),
                        None => kept.push(chord.clone()),
                    }
                }
                a.keys = kept;
                a.keys_from = Some("user".to_owned());
            }
            a
        })
        .collect();
    (actions, refused)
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

/// `o` with its layers as the settings list shows them (plugin API v3
/// spec 11.2): thread and folder when its source allows them, with no
/// value (a thread's lives in its Selection, a folder's in its repo), then
/// global with the stored value. Its origin is global when that value is
/// set; else the default applies and origin is unset.
fn layered(mut o: CatOption) -> CatOption {
    let mut layers: Vec<LayerValue> = [SettingLayer::Thread, SettingLayer::Folder]
        .into_iter()
        .filter(|l| o.layers.iter().any(|x| x.layer == *l as i32))
        .map(|l| LayerValue {
            layer: l as i32,
            value: None,
        })
        .collect();
    layers.push(LayerValue {
        layer: SettingLayer::Global as i32,
        value: o.value.clone(),
    });
    o.origin = o.value.is_some().then_some(SettingLayer::Global as i32);
    o.layers = layers;
    o
}

/// Whether `o` may be set for one thread: its layers list thread.
pub(crate) fn takes_thread(o: &CatOption) -> bool {
    o.layers
        .iter()
        .any(|l| l.layer == SettingLayer::Thread as i32)
}

/// The thread setting values among a Selection's `options`: those whose
/// id is a setting of `settings` that takes the thread layer. A thread
/// keeps them when its route changes (a thread does not belong to one
/// model).
pub(crate) fn thread_values(
    settings: &[CatOption],
    options: &BTreeMap<String, String>,
) -> BTreeMap<String, String> {
    let ids: BTreeSet<&str> = (settings.iter())
        .filter(|o| takes_thread(o))
        .map(|o| o.id.as_str())
        .collect();
    (options.iter())
        .filter(|(id, _)| ids.contains(id.as_str()))
        .map(|(id, v)| (id.clone(), v.clone()))
        .collect()
}

/// The merged settings list: builtin settings with their stored values,
/// then each plugin's options by plugin name with the values of its
/// settings file (`plugin_values`, by the plugin's own key). A plugin's
/// option is listed as `<plugin>/<key>` (contract spec 8.8): two plugins
/// with a `model` setting both list it, and none hides a builtin.
pub(crate) fn merged_settings(
    builtin: &[CatOption],
    book: &Book,
    plugin_values: &BTreeMap<String, BTreeMap<String, String>>,
    providers: &Providers,
) -> Vec<CatOption> {
    let none = BTreeMap::new();
    let builtin = builtin
        .iter()
        .map(|o| layered(with_value(o.clone(), book.values.get(&o.id))))
        .chain(interface_options(providers, book).into_iter().map(layered))
        .chain(picker_option(providers, book).map(layered));
    let plugins = book.plugin_options.iter().flat_map(|(name, p)| {
        let values = plugin_values.get(name).unwrap_or(&none);
        p.options.iter().map(move |o| {
            let mut o = layered(with_value(o.clone(), values.get(&o.id)));
            o.id = setting_id(name, &o.id);
            o
        })
    });
    builtin.chain(plugins).collect()
}

/// The plugins that provide each named interface, by interface, each
/// list sorted by name (plugin API v3 13.2).
pub(crate) type Providers = BTreeMap<String, Vec<String>>;

/// The builtin setting that picks among the providers of interface `name`.
pub(crate) fn interface_setting(name: &str) -> String {
    format!("interfaces/{name}")
}

/// The plugin that provides interface `name`: the one its setting names
/// while it still provides it, else the first by name. The plugin host
/// picks the same way when the catalog has named none
/// (`h7_plugins_host::interfaces::winner`).
fn interface_winner<'a>(name: &str, providers: &'a [String], book: &Book) -> Option<&'a String> {
    let chosen = book.values.get(&interface_setting(name));
    chosen
        .and_then(|c| providers.iter().find(|p| *p == c))
        .or_else(|| providers.first())
}

/// The plugin each named interface goes to, by interface.
pub(crate) fn interface_winners(providers: &Providers, book: &Book) -> BTreeMap<String, String> {
    (providers.iter())
        .filter_map(|(name, plugins)| {
            interface_winner(name, plugins, book).map(|w| (name.clone(), w.clone()))
        })
        .collect()
}

/// Whether the setting `interfaces/<name>` picks among the providers of
/// interface `name`. Not for `picker`: `ui/picker` picks who draws, the
/// window's own picker among them, so one setting decides.
fn picked_by_interface_setting(name: &str) -> bool {
    name != PICKER_INTERFACE
}

/// One builtin choice per interface that more than one plugin provides:
/// the setting `interfaces/<name>`, its choices the providers, by default
/// the first by name. The picker has `ui/picker` instead.
fn interface_options(providers: &Providers, book: &Book) -> Vec<CatOption> {
    (providers.iter())
        .filter(|(name, plugins)| plugins.len() > 1 && picked_by_interface_setting(name))
        .map(|(name, plugins)| {
            let id = interface_setting(name);
            let o = CatOption {
                id: id.clone(),
                label: format!("Provider of {name}"),
                help: format!("Several plugins provide {name}; H7 uses this one."),
                kind: c::OptionKind::Choice as i32,
                choices: (plugins.iter())
                    .map(|p| c::Choice {
                        value: p.clone(),
                        label: p.clone(),
                        ..c::Choice::default()
                    })
                    .collect(),
                default: plugins.first().cloned(),
                enabled: true,
                source: "builtin".to_owned(),
                ..Default::default()
            };
            with_value(o, book.values.get(&id))
        })
        .collect()
}

/// The builtin setting that picks who draws pick and multi asks (plugin
/// API v3 9.3): the window's own picker, or a plugin that provides the
/// interface `picker`.
pub(crate) const PICKER_SETTING: &str = "ui/picker";

/// The mount interface whose providers draw pick and multi asks.
const PICKER_INTERFACE: &str = "picker";

/// `ui/picker`'s value for the window's own picker, its default.
pub(crate) const PICKER_CLIENT: &str = "client";

/// `ui/picker`, once a plugin provides `picker`: its choices the window's
/// own picker and each provider by name.
fn picker_option(providers: &Providers, book: &Book) -> Option<CatOption> {
    let plugins = providers.get(PICKER_INTERFACE).filter(|p| !p.is_empty())?;
    let own = c::Choice {
        value: PICKER_CLIENT.to_owned(),
        label: "This window's own".to_owned(),
        ..c::Choice::default()
    };
    let o = CatOption {
        id: PICKER_SETTING.to_owned(),
        label: "Picker".to_owned(),
        help: "Who draws a question's choices. A plugin only draws them: \
               you still answer in the window."
            .to_owned(),
        kind: c::OptionKind::Choice as i32,
        choices: std::iter::once(own)
            .chain(plugins.iter().map(|p| c::Choice {
                value: p.clone(),
                label: p.clone(),
                ..c::Choice::default()
            }))
            .collect(),
        default: Some(PICKER_CLIENT.to_owned()),
        enabled: true,
        source: "builtin".to_owned(),
        ..Default::default()
    };
    Some(with_value(o, book.values.get(PICKER_SETTING)))
}

/// Adds `loser` to the conflict over `name` that `winner` keeps, or starts
/// one. `rows` keeps the order names were first found in.
fn lost(rows: &mut Vec<c::Conflict>, kind: c::ConflictKind, name: &str, winner: &str, loser: &str) {
    let found = rows
        .iter_mut()
        .find(|r| r.kind == kind as i32 && r.name == name && r.winner == winner);
    match found {
        Some(r) => {
            if !r.losers.iter().any(|l| l == loser) {
                r.losers.push(loser.to_owned());
            }
        }
        None => rows.push(c::Conflict {
            name: name.to_owned(),
            kind: kind as i32,
            winner: winner.to_owned(),
            losers: vec![loser.to_owned()],
        }),
    }
}

/// One spelling per key: no outer spaces, one space between the steps of
/// a chord, as `@h7/client`'s keymap reads it.
fn norm_key(k: &str) -> String {
    k.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A global action, or one whose mode is unknown, acts everywhere.
fn everywhere(mode: i32) -> bool {
    !matches!(
        c::ActionMode::try_from(mode),
        Ok(c::ActionMode::Composer | c::ActionMode::Transcript | c::ActionMode::Surface)
    )
}

/// Whether two actions' keys can act in the same place, as the keymap
/// in `@h7/client` decides it.
fn overlap(a: &c::Action, b: &c::Action) -> bool {
    if everywhere(a.mode) || everywhere(b.mode) {
        return true;
    }
    if a.mode != b.mode {
        return false;
    }
    a.mode != c::ActionMode::Surface as i32 || a.source == b.source
}

/// The names the merge does not settle by precedence (contract spec 8.8),
/// from the merged lists' inputs:
///
/// - a command two plugins offer: plugins have no order between them, so
///   the first by name keeps it. A plugin's command that loses to a client
///   or builtin one, or a skill that loses, is settled by precedence and is
///   not listed;
/// - an alias another command's name or an earlier alias holds: it is
///   dropped from its command;
/// - a setting id offered twice: the second is left out;
/// - an action id offered twice: the second is left out;
/// - a default key two actions want where both act: the first in the
///   actions list keeps it, as the keymap does. A key the person bound
///   comes before every default;
/// - a named interface two plugins provide: the setting
///   `interfaces/<name>` picks the one used, so it is listed under that
///   setting's id, with the plugins as winner and losers (plugin API v3
///   13.2). The schema has no interface kind yet.
pub(crate) fn conflicts(
    builtin: &[c::Command],
    builtin_actions: &[c::Action],
    settings: &[CatOption],
    book: &Book,
    providers: &Providers,
    keys: &KeyBindings,
) -> Vec<c::Conflict> {
    let mut rows = Vec::new();
    // Commands: who keeps each name; none for a client or builtin name,
    // which precedence settles.
    let mut owners: BTreeMap<String, Option<&str>> = BTreeMap::new();
    for cmd in client_commands().iter().chain(builtin) {
        owners.entry(cmd.name.to_ascii_lowercase()).or_insert(None);
    }
    for cmd in book
        .plugin_commands
        .values()
        .flat_map(|p| p.commands.iter())
    {
        let key = cmd.name.to_ascii_lowercase();
        match owners.get(&key) {
            Some(None) => {}
            Some(Some(winner)) => {
                lost(
                    &mut rows,
                    c::ConflictKind::Command,
                    &key,
                    winner,
                    &cmd.source,
                );
            }
            None => {
                owners.insert(key, Some(&cmd.source));
            }
        }
    }
    // Aliases: a name beats an alias, and the first alias in the list
    // keeps it.
    for (alias, winner, loser) in merge(builtin, book).1 {
        lost(&mut rows, c::ConflictKind::Command, &alias, &winner, &loser);
    }
    // Settings: the merged list keeps both; the first is the one used.
    let mut ids: BTreeMap<&str, &str> = BTreeMap::new();
    for o in settings {
        match ids.get(o.id.as_str()) {
            Some(winner) => lost(
                &mut rows,
                c::ConflictKind::Setting,
                &o.id,
                winner,
                &o.source,
            ),
            None => {
                ids.insert(&o.id, &o.source);
            }
        }
    }
    // Actions: the first with an id keeps it, as `merged_actions` does.
    let plugin_actions = book.plugin_actions.values().flat_map(|p| p.actions.iter());
    let mut kept: Vec<&c::Action> = Vec::new();
    for a in builtin_actions.iter().chain(plugin_actions) {
        match kept.iter().find(|k| k.id == a.id) {
            Some(winner) => lost(
                &mut rows,
                c::ConflictKind::Action,
                &a.id,
                &winner.source,
                &a.source,
            ),
            None => kept.push(a),
        }
    }
    // Interfaces: the setting's choice, or the first by name, is used.
    // The picker's providers are choices of ui/picker, not a conflict.
    let shared = (providers.iter()).filter(|(n, p)| p.len() > 1 && picked_by_interface_setting(n));
    for (name, plugins) in shared {
        let Some(winner) = interface_winner(name, plugins, book) else {
            continue;
        };
        let id = interface_setting(name);
        for loser in plugins.iter().filter(|p| *p != winner) {
            lost(
                &mut rows,
                c::ConflictKind::Setting,
                &id,
                &format!("plugin:{winner}"),
                &format!("plugin:{loser}"),
            );
        }
    }
    // Keys: the first action in the list keeps a key where both act, with
    // the person's own keys applied and first, as the keymap does.
    let (mut kept, _) = bound_actions(kept.into_iter().cloned().collect(), keys);
    kept.sort_by_key(|a| a.keys_from.is_none());
    let mut bound: Vec<(String, &c::Action)> = Vec::new();
    for a in &kept {
        let mut own: BTreeSet<String> = BTreeSet::new();
        for raw in &a.keys {
            let key = norm_key(raw);
            if key.is_empty() || !own.insert(key.clone()) {
                continue;
            }
            match bound.iter().find(|(k, b)| *k == key && overlap(b, a)) {
                Some((_, winner)) => {
                    lost(&mut rows, c::ConflictKind::Key, &key, &winner.id, &a.id);
                }
                None => bound.push((key, a)),
            }
        }
    }
    rows
}
