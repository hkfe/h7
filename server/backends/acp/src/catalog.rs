//! The agent's models, their options and its commands, from what the agent
//! itself says: the `session/new` or `session/load` answer's
//! `configOptions` (or the older `models` and `modes`), then the
//! `config_option_update`, `current_mode_update` and
//! `available_commands_update` notifications. Every report is the WHOLE
//! list, never a change to merge (client parity design, section 2).

use h7_backend_contract::catalog::tidy;
use h7_backend_contract::{
    CommandSource, EventBody, ModelOption, OptionChoice, OptionKind, ProviderCommand,
    ProviderModel, codes,
};
use serde_json::Value;

/// What the agent last said it offers.
#[derive(Debug, Default)]
pub(crate) struct Catalog {
    /// The latest `configOptions`, as the agent sent them.
    config: Vec<Value>,
    /// The session answer's older `models` (`availableModels`,
    /// `currentModelId`), for agents with no model config option.
    models: Value,
    /// The session answer's older `modes` (`availableModes`,
    /// `currentModeId`), for agents with no config options.
    modes: Value,
}

impl Catalog {
    /// The answer to `session/new` or `session/load`: the whole list.
    pub(crate) fn session(&mut self, result: &Value) -> Vec<EventBody> {
        self.config = result["configOptions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        self.models = result["models"].clone();
        self.modes = result["modes"].clone();
        self.offer()
    }

    /// A `config_option_update`: it carries every option again.
    pub(crate) fn options_changed(&mut self, update: &Value) -> Vec<EventBody> {
        let Some(options) = update["configOptions"].as_array() else {
            return Vec::new();
        };
        self.config = options.clone();
        self.offer()
    }

    /// A `current_mode_update`: the mode option's current value moves to
    /// `mode`. The whole list again only if there is a mode option.
    pub(crate) fn mode_changed(&mut self, mode: &str) -> Vec<EventBody> {
        for option in &mut self.config {
            if is_mode(option) {
                option["currentValue"] = Value::String(mode.to_owned());
            }
        }
        if self.modes["availableModes"].is_array() {
            self.modes["currentModeId"] = Value::String(mode.to_owned());
        }
        if self.options().0.iter().any(|o| o.0) {
            self.offer()
        } else {
            Vec::new()
        }
    }

    /// The model config option, if the agent sent one.
    fn model_option(&self) -> Option<&Value> {
        self.config.iter().find(|o| o["category"] == "model")
    }

    /// Every option a model takes, each with whether it is the mode, and
    /// a warning per option H7 cannot show. From the config options other
    /// than the model; with no config options at all, from the older
    /// `modes` (config options replace them).
    fn options(&self) -> (Vec<(bool, ModelOption)>, Vec<EventBody>) {
        if self.config.is_empty() {
            let legacy = legacy_mode(&self.modes);
            return (legacy.map(|o| (true, o)).into_iter().collect(), Vec::new());
        }
        let mut options = Vec::new();
        let mut notices = Vec::new();
        for option in self.config.iter().filter(|o| o["category"] != "model") {
            match config_option(option) {
                Some(kept) => options.push((is_mode(option), kept)),
                None => notices.push(EventBody::warn(
                    codes::UNSUPPORTED,
                    format!(
                        "The agent's option \"{}\" is of a kind H7 cannot show; it is left out.",
                        text(&option["id"])
                    ),
                )
                .with_cause(format!("type {}", option["type"]))),
            }
        }
        (options, notices)
    }

    /// The whole model list, each model with every option, through `tidy`.
    fn offer(&self) -> Vec<EventBody> {
        let (options, mut notices) = self.options();
        let options: Vec<ModelOption> = options.into_iter().map(|(_, o)| o).collect();
        let (mut models, current) = match self.model_option() {
            Some(option) => (
                choices(&option["options"])
                    .into_iter()
                    .map(|c| model(c.value, c.label, c.help))
                    .collect::<Vec<_>>(),
                text(&option["currentValue"]),
            ),
            None => (
                list(&self.models["availableModels"])
                    .map(|m| {
                        model(
                            text(&m["modelId"]),
                            text(&m["name"]),
                            text(&m["description"]),
                        )
                    })
                    .collect(),
                text(&self.models["currentModelId"]),
            ),
        };
        for model in &mut models {
            model.is_default = !current.is_empty() && current == model.id;
        }
        if models.is_empty() {
            // No list at all: the one model the agent runs.
            let id = if current.is_empty() {
                "default".to_owned()
            } else {
                current
            };
            let mut only = model(id.clone(), id, String::new());
            only.is_default = true;
            models.push(only);
        }
        for model in &mut models {
            model.options = options.clone();
        }
        let (models, fixes) = tidy(models);
        notices.extend(fixes);
        let mut events = vec![EventBody::ModelsOffered { models }];
        events.extend(notices);
        events
    }
}

fn model(id: String, label: String, help: String) -> ProviderModel {
    ProviderModel {
        label: if label.is_empty() { id.clone() } else { label },
        id,
        help,
        ..ProviderModel::default()
    }
}

fn is_mode(option: &Value) -> bool {
    option["category"] == "mode"
}

/// One config option other than the model; `None` for a kind H7 has no
/// Option kind for.
fn config_option(option: &Value) -> Option<ModelOption> {
    let (kind, choices, default) = match option["type"].as_str() {
        Some("select") => (
            OptionKind::Choice,
            choices(&option["options"]),
            option["currentValue"].as_str().map(String::from),
        ),
        Some("boolean") => (
            OptionKind::Toggle,
            Vec::new(),
            option["currentValue"].as_bool().map(|on| on.to_string()),
        ),
        _ => return None,
    };
    Some(ModelOption {
        id: text(&option["id"]),
        label: text(&option["name"]),
        help: text(&option["description"]),
        kind,
        choices,
        default,
    })
}

/// The older `modes` as the mode option, if the agent listed any.
fn legacy_mode(modes: &Value) -> Option<ModelOption> {
    let choices: Vec<OptionChoice> = list(&modes["availableModes"])
        .map(|m| OptionChoice {
            value: text(&m["id"]),
            label: text(&m["name"]),
            help: text(&m["description"]),
        })
        .collect();
    if choices.is_empty() {
        return None;
    }
    Some(ModelOption {
        id: "mode".into(),
        label: "Mode".into(),
        help: String::new(),
        kind: OptionKind::Choice,
        choices,
        default: modes["currentModeId"].as_str().map(String::from),
    })
}

/// A select option's values, its groups flattened in order.
fn choices(options: &Value) -> Vec<OptionChoice> {
    let mut out = Vec::new();
    for choice in list(options) {
        if choice["options"].is_array() {
            out.extend(choices(&choice["options"]));
        } else {
            out.push(OptionChoice {
                value: text(&choice["value"]),
                label: text(&choice["name"]),
                help: text(&choice["description"]),
            });
        }
    }
    out
}

/// An `available_commands_update`: the whole command list.
pub(crate) fn commands(update: &Value) -> EventBody {
    let commands = list(&update["availableCommands"])
        .filter_map(|c| {
            let name = text(&c["name"]);
            let name = name.trim_start_matches('/');
            (!name.is_empty()).then(|| ProviderCommand {
                name: name.to_owned(),
                description: text(&c["description"]),
                args_hint: c["input"]["hint"]
                    .as_str()
                    .filter(|h| !h.is_empty())
                    .map(String::from),
                source: CommandSource::Provider,
            })
        })
        .collect();
    EventBody::CommandsOffered { commands }
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}
