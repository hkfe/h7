//! What a backend says its provider offers: models (with the options each
//! model takes, such as effort and mode) and commands. Provider-neutral:
//! every backend reports these records from the real provider, never from
//! a guessed list. The catalog service turns them into Options under
//! `catalog/providers/<id>/models/<model>` and `catalog/commands`, adding
//! the value, enabled state and `source = provider:<id>` (client parity
//! design, section 2).

use std::collections::HashSet;

use serde::{Deserialize, Serialize};

use crate::{EventBody, codes};

/// One model a provider offers.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ProviderModel {
    /// The provider's id of the model, as H7 sends it back to select it.
    pub id: String,
    /// The name to show.
    pub label: String,
    /// A line about the model, as the provider words it; may be empty.
    pub help: String,
    /// Offered only by its id, not in pickers.
    pub hidden: bool,
    /// Takes images.
    pub images: bool,
    /// The provider's default model.
    pub is_default: bool,
    /// Context window in tokens, when the provider says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub context_window: Option<u64>,
    /// What the user can choose for this model.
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
    pub help: String,
    pub kind: OptionKind,
    /// The allowed values of a `choice` option; empty for other kinds.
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
    pub help: String,
}

/// A slash command the provider offers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProviderCommand {
    /// Without the leading `/`.
    pub name: String,
    pub description: String,
    /// What goes after the name, as the provider words it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub args_hint: Option<String>,
    pub source: CommandSource,
}

/// Where a provider's command comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CommandSource {
    /// Built into the agent CLI.
    Builtin,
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
/// ids within a model (the first one wins), clears a `choice` default that
/// is not among its choices, and keeps only the first `is_default`. Each
/// fix comes back as one warning notice with a code; order is kept.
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
