//! What a backend says its provider offers: models (with the options each
//! model takes, such as effort and mode) and commands. Provider-neutral:
//! every backend reports these records from the real provider, never from
//! a guessed list. The catalog service turns them into Options under
//! `catalog/main/provider/<id>/model/<model>` and the `commands` list of
//! `catalog/main`, adding
//! the value, enabled state and `source = provider:<id>` (client parity
//! design, section 2).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{EventBody, ModeSpec, codes};

/// One model a provider offers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderModel {
    /// The provider's id of the model, as H7 sends it back to select it.
    pub id: String,
    /// The name to show.
    pub label: String,
    /// A line about the model, as the provider words it; may be empty.
    #[serde(default)]
    pub help: String,
    /// Offered only by its id, not in pickers.
    #[serde(default)]
    pub hidden: bool,
    /// Takes images.
    #[serde(default)]
    pub images: bool,
    /// The provider's default model.
    #[serde(default)]
    pub is_default: bool,
    /// Context window in tokens, when the provider says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// What the user can choose for this model.
    #[serde(default)]
    pub options: Vec<ModelOption>,
}

/// A choice the user makes for a model, as the provider reports it.
/// A provider report, not the state tree's Option: it has no value,
/// enabled state, reason or source (the catalog service adds those).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelOption {
    /// `effort`, `mode`, or the provider's own id of the option.
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub help: String,
    pub kind: OptionKind,
    /// The allowed values of a `choice` option; empty for other kinds.
    #[serde(default)]
    pub choices: Vec<OptionChoice>,
    /// The provider's default value, when it says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptionKind {
    /// One of `choices`.
    Choice,
    /// On or off (`true` or `false`).
    Toggle,
    /// Free text.
    Text,
    /// A number.
    Number,
}

/// One allowed value of a `choice` option.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OptionChoice {
    pub value: String,
    pub label: String,
    #[serde(default)]
    pub help: String,
    /// How much it lets the agent do without asking, when the backend
    /// knows. Unset means normal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk: Option<Risk>,
}

/// How much a choice lets the agent do without asking (the catalog's
/// `Risk`). A client confirms a change to `Elevated` and asks again for
/// `Bypass`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Risk {
    /// Asks as usual.
    Normal,
    /// Does more without asking, such as editing files.
    Elevated,
    /// Runs every tool without asking.
    Bypass,
}

/// The risk of a mode, from which of H7's modes it is: `acceptEdits` and
/// `auto` act without asking for some things, `bypassPermissions` for
/// everything. A mode its manifest marks `bypass` is `Bypass` whatever it
/// is called. `None` for any other mode.
pub fn mode_risk(h7: Option<&str>, bypass: bool) -> Option<Risk> {
    if bypass {
        return Some(Risk::Bypass);
    }
    match h7? {
        "acceptEdits" | "auto" => Some(Risk::Elevated),
        "bypassPermissions" => Some(Risk::Bypass),
        _ => None,
    }
}

/// The id of the effort option, the same for every provider.
pub const EFFORT: &str = "effort";

/// The effort option of a model, with the same id and wording for every
/// backend: `choices` are the levels the provider lists, `default` its
/// default level when it says. `None` when the provider lists no level,
/// so no backend guesses one.
pub fn effort_option(choices: Vec<OptionChoice>, default: Option<String>) -> Option<ModelOption> {
    (!choices.is_empty()).then(|| ModelOption {
        id: EFFORT.into(),
        label: "Reasoning effort".into(),
        help: "How long the model thinks before it answers.".into(),
        kind: OptionKind::Choice,
        choices,
        default,
    })
}

/// The id of the mode option, the same for every provider.
pub const MODE: &str = "mode";

/// The mode option of a backend whose provider reports no modes of its
/// own (Claude Code, Codex): its manifest's modes, in order, without
/// those marked `bypass` (they need the person's consent, which no client
/// asks for). `default` is the mode named `default`, if any. Each choice
/// carries its [`mode_risk`]. `None` when no mode is left, so no backend
/// guesses one.
pub fn mode_option(modes: &[ModeSpec]) -> Option<ModelOption> {
    let choices: Vec<OptionChoice> = modes
        .iter()
        .filter(|m| !m.bypass)
        .map(|m| OptionChoice {
            value: m.id.clone(),
            label: m.name.clone(),
            help: m.description.clone(),
            risk: mode_risk(m.h7.as_deref(), m.bypass),
        })
        .collect();
    let default = choices
        .iter()
        .find(|c| c.value == "default")
        .map(|c| c.value.clone());
    (!choices.is_empty()).then(|| ModelOption {
        id: MODE.into(),
        label: "Mode".into(),
        help: "What the agent may do without asking.".into(),
        kind: OptionKind::Choice,
        choices,
        default,
    })
}

/// `models` with `option` added to each model that has no option of its
/// id (a provider's own report wins).
pub fn with_option(models: Vec<ProviderModel>, option: Option<ModelOption>) -> Vec<ProviderModel> {
    let Some(option) = option else {
        return models;
    };
    models
        .into_iter()
        .map(|mut m| {
            if !m.options.iter().any(|o| o.id == option.id) {
                m.options.push(option.clone());
            }
            m
        })
        .collect()
}

/// A slash command the provider offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCommand {
    /// Without the leading `/`.
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// What goes after the name, as the provider words it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_hint: Option<String>,
    pub source: CommandSource,
}

/// Where a provider's command comes from, inside the provider. A hint
/// only: the catalog service maps EVERY backend command, whatever its
/// `CommandSource`, to `source = skill:<provider>` in `catalog/main.commands`.
/// None of these is H7's own `builtin` source (commands built into H7),
/// so a backend command never outranks an H7 or plugin command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandSource {
    /// Built into the agent CLI (for example its own `/compact`); not
    /// built into H7.
    Agent,
    /// A skill.
    Skill,
    /// The user's own command (their home directory).
    User,
    /// A command of the project (the working directory).
    Project,
    /// Listed by the provider with no further origin.
    Provider,
}

/// `models` made fit to report as one whole list: drops models and
/// options with an empty id, drops repeated model ids and repeated option
/// ids within a model (the first one wins), gives a model with an empty
/// label its id as label, clears a `choice` default that is not among its
/// choices, and keeps only the first `is_default`. Each fix comes back as
/// one warning notice with a code; order is kept.
pub fn tidy(models: Vec<ProviderModel>) -> (Vec<ProviderModel>, Vec<EventBody>) {
    let mut notices = Vec::new();
    let mut seen = HashSet::new();
    let mut has_default = false;
    let mut kept = Vec::with_capacity(models.len());
    for mut model in models {
        if model.id.trim().is_empty() {
            notices.push(EventBody::warn(
                codes::CATALOG_EMPTY_ID,
                format!(
                    "The backend listed a model with no id (\"{}\"); it is left out.",
                    model.label
                ),
            ));
            continue;
        }
        if !seen.insert(model.id.clone()) {
            notices.push(EventBody::warn(
                codes::CATALOG_DUPLICATE,
                format!(
                    "The backend listed model \"{}\" more than once; the first one is kept.",
                    model.id
                ),
            ));
            continue;
        }
        if model.label.trim().is_empty() {
            notices.push(EventBody::warn(
                codes::CATALOG_NO_LABEL,
                format!(
                    "The backend listed model \"{}\" with no name; its id is shown instead.",
                    model.id
                ),
            ));
            model.label = model.id.clone();
        }
        if model.is_default {
            if has_default {
                notices.push(EventBody::warn(
                    codes::CATALOG_MANY_DEFAULTS,
                    format!(
                        "The backend marked more than one default model; \"{}\" is not the default.",
                        model.id
                    ),
                ));
                model.is_default = false;
            }
            has_default = true;
        }
        model.options = tidy_options(&model.id, model.options, &mut notices);
        kept.push(model);
    }
    (kept, notices)
}

fn tidy_options(
    model: &str,
    options: Vec<ModelOption>,
    notices: &mut Vec<EventBody>,
) -> Vec<ModelOption> {
    let mut seen = HashSet::new();
    let mut kept = Vec::with_capacity(options.len());
    for mut option in options {
        if option.id.trim().is_empty() {
            notices.push(EventBody::warn(
                codes::CATALOG_EMPTY_ID,
                format!(
                    "The backend listed an option with no id for model \"{model}\"; it is left out."
                ),
            ));
            continue;
        }
        if !seen.insert(option.id.clone()) {
            notices.push(EventBody::warn(
                codes::CATALOG_DUPLICATE,
                format!(
                    "The backend listed option \"{}\" of model \"{model}\" more than once; the first one is kept.",
                    option.id
                ),
            ));
            continue;
        }
        let bad_default = option.kind == OptionKind::Choice
            && option
                .default
                .as_ref()
                .is_some_and(|value| !option.choices.iter().any(|c| &c.value == value));
        if bad_default {
            notices.push(EventBody::warn(
                codes::CATALOG_BAD_DEFAULT,
                format!(
                    "The default of option \"{}\" of model \"{model}\" is not one of its choices; it has no default.",
                    option.id
                ),
            ));
            option.default = None;
        }
        kept.push(option);
    }
    kept
}

/// `commands` made fit to report as one whole list: strips one leading
/// `/` from each name, drops commands with an empty name, and drops
/// repeated names (the first one wins). Each fix that drops a command
/// comes back as one warning notice with a code; order is kept.
pub fn tidy_commands(commands: Vec<ProviderCommand>) -> (Vec<ProviderCommand>, Vec<EventBody>) {
    let mut notices = Vec::new();
    let mut seen = HashSet::new();
    let mut kept = Vec::with_capacity(commands.len());
    for mut command in commands {
        if let Some(name) = command.name.strip_prefix('/') {
            command.name = name.to_owned();
        }
        if command.name.trim().is_empty() {
            notices.push(EventBody::warn(
                codes::CATALOG_EMPTY_ID,
                format!(
                    "The backend listed a command with no name (\"{}\"); it is left out.",
                    command.description
                ),
            ));
            continue;
        }
        if !seen.insert(command.name.clone()) {
            notices.push(EventBody::warn(
                codes::CATALOG_DUPLICATE,
                format!(
                    "The backend listed command \"/{}\" more than once; the first one is kept.",
                    command.name
                ),
            ));
            continue;
        }
        kept.push(command);
    }
    (kept, notices)
}
