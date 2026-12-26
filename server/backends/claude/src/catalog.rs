//! What Claude Code offers, from its answer to `initialize`: the models
//! (with the effort levels each lists) and the slash commands. Each is
//! reported as one whole list; a later answer replaces it whole.
//!
//! That answer can also hold account details: only `models` and
//! `commands` are read from it.

use h7_backend_contract::EventBody;
use h7_backend_contract::catalog::{
    self, CommandSource, ModelOption, OptionChoice, OptionKind, ProviderCommand, ProviderModel,
};
use serde_json::Value;

/// The events in a successful `initialize` answer (its `response`): the
/// whole model list, then the whole command list, each followed by the
/// fixes `tidy` made to it. A list the answer does not hold as an array is not reported.
pub(crate) fn offered(answer: &Value) -> Vec<EventBody> {
    let mut events = Vec::new();
    if let Some(entries) = answer["models"].as_array() {
        let (models, notices) = catalog::tidy(models(entries));
        events.push(EventBody::ModelsOffered { models });
        events.extend(notices);
    }
    if let Some(entries) = answer["commands"].as_array() {
        let (commands, notices) =
            catalog::tidy_commands(entries.iter().filter_map(command).collect());
        events.push(EventBody::CommandsOffered { commands });
        events.extend(notices);
    }
    events
}

/// The models of the answer. `default` is hidden: `/model` has a row of
/// its own for it. A list with no other model offers none. An entry with
/// no `value` is skipped.
fn models(entries: &[Value]) -> Vec<ProviderModel> {
    let models: Vec<ProviderModel> = entries.iter().filter_map(model).collect();
    if models.iter().all(|model| model.hidden) {
        return Vec::new();
    }
    models
}

fn model(entry: &Value) -> Option<ProviderModel> {
    let id = text(&entry["value"])?;
    // Only levels the CLI lists: one that says it takes an effort but not
    // which gets no effort option.
    let choices: Vec<OptionChoice> = (entry["supportedEffortLevels"].as_array())
        .into_iter()
        .flatten()
        .filter_map(text)
        .map(|level| OptionChoice {
            label: level.clone(),
            help: String::new(),
            value: level,
        })
        .collect();
    let options = if choices.is_empty() {
        Vec::new()
    } else {
        vec![ModelOption {
            id: "effort".into(),
            label: "Effort".into(),
            help: "How hard the model works on each answer.".into(),
            kind: OptionKind::Choice,
            choices,
            default: None,
        }]
    };
    Some(ProviderModel {
        label: text(&entry["displayName"]).unwrap_or_else(|| id.clone()),
        help: text(&entry["description"]).unwrap_or_default(),
        hidden: id == "default",
        images: true,
        is_default: false,
        context_window: None,
        options,
        id,
    })
}

/// One slash command, or `None` when its name is not text. `tidy_commands`
/// strips the leading `/` and drops blank names.
fn command(entry: &Value) -> Option<ProviderCommand> {
    Some(ProviderCommand {
        name: entry["name"].as_str()?.trim().to_owned(),
        description: text(&entry["description"]).unwrap_or_default(),
        args_hint: text(&entry["argumentHint"]),
        source: CommandSource::Provider,
    })
}

/// A string value, trimmed, or `None` when it is not text or is blank.
fn text(value: &Value) -> Option<String> {
    let text = value.as_str()?.trim();
    (!text.is_empty()).then(|| text.to_owned())
}
