//! What a plugin's manifest offers the catalog (spec 9.5): its
//! `[commands.<name>]` as catalog Commands, its `[settings.<key>]` as
//! catalog Options and its `[keys.<name>]` as catalog Actions (contract
//! spec 5.7). The host lists every plugin it can start (eager, lazy and
//! stopped ones), so a lazy plugin's command or key is listed before it
//! ever ran: running it is what wakes the plugin.
//!
//! Its `[tools.<name>]` go to the tools service instead, as
//! `<plugin>.<name>` (plugin API v3 14.1): listed the same way, so a lazy
//! plugin's tools are offered before it loads.
//!
//! Sources are left empty: the catalog sets `plugin:<name>` itself.

use h7_services_api::pb::catalog::{
    Action, ActionMode, ArgKind, Choice, Command, CommandArg, LayerValue, Option as CatOption,
    OptionKind, SettingLayer,
};

use crate::manifest::{ArgDecl, Decl, KeyDecl, Kind, Manifest, Setting};

/// One plugin's offer to the catalog.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Listing {
    /// `[commands]`, by name, with what a schema 3 manifest gives: `usage`
    /// (made from its args when unset), `needs_thread`, its args, aliases,
    /// category and hidden. The manifest has no args hint, so it is empty.
    pub commands: Vec<Command>,
    /// `[settings]`, in file order (the order of the settings form).
    pub options: Vec<CatOption>,
    /// `[keys]`, by name, each as the action `<plugin>.<name>`.
    pub actions: Vec<Action>,
    /// The setting keys no Option kind can hold: a list of lists.
    pub left_out: Vec<String>,
    /// `[tools]`, by name.
    pub tools: Vec<ListedTool>,
    /// `[provides]`: the named interfaces it provides, sorted.
    pub provides: Vec<String>,
}

/// One `[tools.<name>]`, as the tools service lists it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ListedTool {
    /// Its name in `[tools]`; the service names it `<plugin>.<name>`.
    pub name: String,
    /// What the person reads.
    pub description: String,
    /// What the model reads, when it is not the description.
    pub model_doc: Option<String>,
    /// The approval card's text, with `{field}` holes.
    pub confirm: Option<String>,
    /// The input's JSON Schema, as JSON text.
    pub input_schema_json: String,
}

/// The listing of `m`.
pub fn listing(m: &Manifest) -> Listing {
    let commands = m
        .commands
        .iter()
        .map(|(name, decl)| command(name, decl))
        .collect();
    let mut options = Vec::new();
    let mut left_out = Vec::new();
    for s in &m.settings {
        match option(s) {
            Some(o) => options.push(o),
            None => left_out.push(s.key.clone()),
        }
    }
    let actions = m
        .keys
        .iter()
        .map(|(name, decl)| action(&m.name, name, decl))
        .collect();
    let tools = m
        .tools
        .iter()
        .map(|(name, t)| ListedTool {
            name: name.clone(),
            description: t.description.clone(),
            model_doc: t.model_doc.clone(),
            confirm: t.confirm.clone(),
            input_schema_json: t.input.to_string(),
        })
        .collect();
    Listing {
        commands,
        options,
        actions,
        left_out,
        tools,
        provides: m.provides.keys().cloned().collect(),
    }
}

/// `[commands.<name>]` as a catalog Command.
fn command(name: &str, decl: &Decl) -> Command {
    let usage = decl.usage.clone().or_else(|| usage_of(name, &decl.args));
    Command {
        name: name.to_owned(),
        description: decl.description.clone(),
        args_hint: String::new(),
        source: String::new(),
        // Words after `/<name>` in its usage are its arguments.
        takes_args: usage
            .as_ref()
            .map(|u| u.trim().contains(char::is_whitespace)),
        usage,
        needs_thread: decl.needs_thread,
        arg_option: None,
        shadowed_by: None,
        args: decl.args.iter().map(arg).collect(),
        aliases: decl.aliases.clone(),
        category: decl.category.clone(),
        hidden: decl.hidden,
    }
}

/// The usage made from a command's args (plugin API v3 10.1):
/// `/review <target> [base]`, a required one in angle brackets and an
/// optional one in square ones. None for a command with no args.
pub fn usage_of(name: &str, args: &[ArgDecl]) -> Option<String> {
    if args.is_empty() {
        return None;
    }
    let mut usage = format!("/{name}");
    for a in args {
        if a.required {
            usage.push_str(&format!(" <{}>", a.name));
        } else {
            usage.push_str(&format!(" [{}]", a.name));
        }
    }
    Some(usage)
}

fn arg(a: &ArgDecl) -> CommandArg {
    let kind = match a.kind.as_str() {
        "choice" => ArgKind::Choice,
        "thread" => ArgKind::Thread,
        "path" => ArgKind::Path,
        "model" => ArgKind::Model,
        "option" => ArgKind::Option,
        _ => ArgKind::Text,
    };
    CommandArg {
        name: a.name.clone(),
        kind: kind as i32,
        required: a.required.then_some(true),
        complete: a.complete.then_some(true),
        doc: a.doc.clone().unwrap_or_default(),
    }
}

/// `[keys.<name>]` of plugin `plugin` as the catalog action
/// `<plugin>.<name>`. A schema 3 key names an action with its default keys
/// and mode; a schema 2 key is itself the key (`[keys."ctrl+b"]`), global.
fn action(plugin: &str, name: &str, decl: &KeyDecl) -> Action {
    let (keys, mode) = match decl.mode.as_deref() {
        None => (vec![name.to_owned()], ActionMode::Global),
        Some(mode) => (decl.keys.clone(), mode_of(mode)),
    };
    Action {
        id: format!("{plugin}.{name}"),
        label: decl.description.clone(),
        doc: String::new(),
        keys,
        mode: mode as i32,
        source: String::new(),
        keys_from: None,
    }
}

/// A manifest key mode as the catalog's. Composer and transcript keys
/// resolve as global in plugin API 2.0, as the manifest check warns, so
/// they are listed as global until those modes come.
fn mode_of(mode: &str) -> ActionMode {
    match mode {
        "surface" => ActionMode::Surface,
        _ => ActionMode::Global,
    }
}

/// `s` as a catalog Option: bool is a toggle, int
/// and float a number, enum a choice, string, path and model text. A list
/// is its item's kind with `list` set; a list of lists has none. A secret
/// is a text Option with `secret` set and no value: its value lives in
/// `secrets.toml`, never in the catalog, and a client stores it with
/// `secrets.set_plugin`.
pub fn option(s: &Setting) -> Option<CatOption> {
    let (kind, choices, list) = match &s.kind {
        Kind::List { item, .. } => {
            let (kind, choices) = one(item)?;
            (kind, choices, true)
        }
        k => {
            let (kind, choices) = one(k)?;
            (kind, choices, false)
        }
    };
    let label = if s.title.trim().is_empty() {
        s.key.clone()
    } else {
        s.title.clone()
    };
    if s.secret {
        return Some(CatOption {
            id: s.key.clone(),
            label,
            help: s.help.clone().unwrap_or_default(),
            kind: OptionKind::Text as i32,
            choices: Vec::new(),
            value: None,
            default: None,
            enabled: true,
            reason: None,
            source: String::new(),
            list: None,
            secret: Some(true),
            origin: None,
            // A secret is set only globally, in the vault.
            layers: Vec::new(),
        });
    }
    let default = s.default.as_ref().and_then(|v| match v {
        toml::Value::Array(items) if list => items
            .iter()
            .map(text_of)
            .collect::<Option<Vec<_>>>()
            .map(|items| items.join("\n")),
        v => text_of(v),
    });
    Some(CatOption {
        id: s.key.clone(),
        label,
        help: s.help.clone().unwrap_or_default(),
        kind: kind as i32,
        choices,
        value: None,
        // An empty list has no items to show: no default.
        default: default.filter(|d| !(list && d.is_empty())),
        enabled: true,
        reason: None,
        source: String::new(),
        list: list.then_some(true),
        secret: None,
        origin: None,
        layers: layers_of(s),
    })
}

/// The layers besides global that may set `s` (plugin API v3 spec 11):
/// thread when it says `thread = true`, folder when a folder may set it.
/// The catalog adds global and fills the values.
fn layers_of(s: &Setting) -> Vec<LayerValue> {
    let thread = s.thread.then_some(SettingLayer::Thread);
    let folder = s.folder_refuses().is_none().then_some(SettingLayer::Folder);
    [thread, folder]
        .into_iter()
        .flatten()
        .map(|l| LayerValue {
            layer: l as i32,
            value: None,
        })
        .collect()
}

/// The Option kind (and choices) of one value of kind `k`; none for a list.
fn one(k: &Kind) -> Option<(OptionKind, Vec<Choice>)> {
    Some(match k {
        Kind::Bool => (OptionKind::Toggle, Vec::new()),
        Kind::Int { .. } | Kind::Float { .. } => (OptionKind::Number, Vec::new()),
        Kind::String { .. } | Kind::Path { .. } | Kind::Model => (OptionKind::Text, Vec::new()),
        Kind::Enum { values, labels } => {
            let choices = values
                .iter()
                .enumerate()
                .map(|(i, v)| Choice {
                    value: v.clone(),
                    label: labels
                        .get(i)
                        .filter(|l| !l.trim().is_empty())
                        .unwrap_or(v)
                        .clone(),
                    help: String::new(),
                    risk: None,
                })
                .collect();
            (OptionKind::Choice, choices)
        }
        Kind::List { .. } => return None,
    })
}

/// A checked default as an Option value string.
fn text_of(v: &toml::Value) -> Option<String> {
    match v {
        toml::Value::String(s) => Some(s.clone()),
        toml::Value::Integer(i) => Some(i.to_string()),
        toml::Value::Float(f) => Some(f.to_string()),
        toml::Value::Boolean(b) => Some(b.to_string()),
        _ => None,
    }
}
