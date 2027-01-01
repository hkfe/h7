//! What Claude Code offers, from its answer to `initialize`: the models
//! (with the effort levels each lists) and the slash commands. Each is
//! reported as one whole list; a later answer replaces it whole.
//!
//! That answer can also hold account details: only `models` and
//! `commands` are read from it.
//!
//! The answer gives no context window: each model takes its window from
//! `backend.toml`'s `[[models]] context` by id, so a moved thread's seed
//! is sized against it (routes spec 7.3).

use std::collections::BTreeMap;
use std::sync::LazyLock;

use h7_backend_contract::catalog::{
    self, CommandSource, OptionChoice, ProviderCommand, ProviderModel,
};
use h7_backend_contract::{BackendManifest, EventBody};
use serde_json::Value;

use crate::backend::MANIFEST;

/// The id under which the CLI lists its default model.
const DEFAULT: &str = "default";

/// The context windows of `backend.toml`'s models by id. `default` is the
/// manifest's default model. Empty if the manifest does not parse, which
/// its own tests rule out.
static WINDOWS: LazyLock<BTreeMap<String, u64>> = LazyLock::new(|| {
    let Ok(manifest) = BackendManifest::parse(MANIFEST) else {
        return BTreeMap::new();
    };
    let mut windows: BTreeMap<String, u64> = manifest
        .models
        .iter()
        .map(|m| (m.id.clone(), m.context))
        .collect();
    if let Some(m) = manifest.default_model() {
        windows.insert(DEFAULT.to_owned(), m.context);
    }
    windows
});

/// The context window of the model the CLI lists as `id`, when
/// `backend.toml` knows it.
fn window(id: &str) -> Option<u64> {
    WINDOWS.get(id).copied()
}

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

/// The models of the answer, each as the CLI lists it. `default` is a
/// model like any other, marked as the provider's default. An entry with
/// no `value` is skipped.
fn models(entries: &[Value]) -> Vec<ProviderModel> {
    entries.iter().filter_map(model).collect()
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
            risk: None,
        })
        .collect();
    Some(ProviderModel {
        label: text(&entry["displayName"]).unwrap_or_else(|| id.clone()),
        help: text(&entry["description"]).unwrap_or_default(),
        hidden: false,
        // The answer does not say; every model Claude Code offers takes
        // images.
        images: true,
        is_default: id == DEFAULT,
        context_window: window(&id),
        options: catalog::effort_option(choices, None).into_iter().collect(),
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
