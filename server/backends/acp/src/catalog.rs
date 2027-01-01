//! The agent's models, their options and its commands, from what the agent
//! itself says: the `session/new` or `session/load` answer's
//! `configOptions` (or the older `models` and `modes`), the
//! `session/set_config_option` answer, then the `config_option_update` and
//! `available_commands_update` notifications. Every report is the WHOLE
//! list, never a change to merge (client parity design, section 2).
//!
//! ACP config options belong to one session. So the catalog
//! (`ModelsOffered`) holds only what the agent offers, with no current
//! values, and the session's current model and option values go out
//! apart as `SelectionReported`, which belongs to the thread.
//!
//! ACP names no context window: a model takes the one its preset's
//! `[seed.windows]` gives, so a moved thread's seed is sized against it
//! (routes spec 7.3).

use std::collections::{BTreeMap, HashSet};

use h7_backend_contract::catalog::{mode_risk, tidy, tidy_commands};
use h7_backend_contract::{
    CommandSource, EventBody, ModelOption, OptionChoice, OptionKind, ProviderCommand,
    ProviderModel, Risk, codes,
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
    /// Warnings already given in this session (code and text): each is
    /// given once, not again with every update.
    warned: HashSet<(String, String)>,
    /// The preset's `[seed.windows]`, by model id.
    windows: BTreeMap<String, u64>,
}

impl Catalog {
    /// The windows the preset gives models, by id.
    pub(crate) fn set_windows(&mut self, windows: BTreeMap<String, u64>) {
        self.windows = windows;
    }

    /// The answer to `session/new` or `session/load`: a new session, the
    /// whole list.
    pub(crate) fn session(&mut self, result: &Value) -> Vec<EventBody> {
        self.config = result["configOptions"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        self.models = result["models"].clone();
        self.modes = result["modes"].clone();
        self.warned.clear();
        self.report()
    }

    /// A `config_option_update`, or the answer to
    /// `session/set_config_option`: both carry every option again, with
    /// any change the agent made to other options because of it.
    pub(crate) fn options_changed(&mut self, carrier: &Value) -> Vec<EventBody> {
        let Some(options) = carrier["configOptions"].as_array() else {
            return vec![EventBody::warn(
                codes::BAD_LINE,
                "The agent sent a change of its options without the options; it is ignored."
                    .to_owned(),
            )];
        };
        self.config = options.clone();
        self.report()
    }

    /// The model config option, if the agent sent one.
    fn model_option(&self) -> Option<&Value> {
        self.config.iter().find(|o| o["category"] == "model")
    }

    /// The id of the agent's config option of `category` (`model`,
    /// `mode`), if it sent one: H7 sets the session's model or mode
    /// through it (`session/set_config_option`), as config options replace
    /// the older `session/set_model` and `session/set_mode`.
    pub(crate) fn config_id(&self, category: &str) -> Option<String> {
        self.config
            .iter()
            .find(|o| o["category"] == category)
            .and_then(|o| o["id"].as_str())
            .filter(|id| !id.is_empty())
            .map(String::from)
    }

    /// The session's current model, when the agent says.
    fn current_model(&self) -> Option<String> {
        let current = match self.model_option() {
            Some(option) => &option["currentValue"],
            None => &self.models["currentModelId"],
        };
        current.as_str().filter(|m| !m.is_empty()).map(String::from)
    }

    /// Every option a model takes, each with the session's current value,
    /// and a warning per option H7 cannot show. From the config options
    /// other than the model; with no config options at all, from the
    /// older `modes` (config options replace them).
    fn options(&self) -> (Vec<(ModelOption, Option<String>)>, Vec<EventBody>) {
        if self.config.is_empty() {
            let legacy = legacy_mode(&self.modes).map(|mode| {
                let current = self.modes["currentModeId"].as_str().map(String::from);
                (mode, current)
            });
            return (legacy.into_iter().collect(), Vec::new());
        }
        let mut options = Vec::new();
        let mut notices = Vec::new();
        for option in self.config.iter().filter(|o| o["category"] != "model") {
            match config_option(option) {
                Some(mut kept) => {
                    // The mode option is H7's `mode` whatever the agent
                    // calls it: a pick of it goes through `set_mode`,
                    // which sets the agent's option (`config_id`).
                    if option["category"] == "mode" {
                        kept.0.id = "mode".into();
                        with_risk(&mut kept.0.choices);
                    }
                    options.push(kept);
                }
                None => notices.push(
                    EventBody::warn(
                        codes::UNSUPPORTED,
                        format!(
                            "The agent's option \"{}\" is of a kind H7 cannot show; it is left out.",
                            text(&option["id"])
                        ),
                    )
                    .with_cause(format!(
                        "type {}",
                        option["type"].as_str().unwrap_or("none")
                    )),
                ),
            }
        }
        (options, notices)
    }

    /// The catalog (`ModelsOffered`), the session's selection
    /// (`SelectionReported`), then each warning not yet given.
    fn report(&mut self) -> Vec<EventBody> {
        let (options, mut notices) = self.options();
        let current = self.current_model();
        let mut models: Vec<ProviderModel> = match self.model_option() {
            Some(option) => choices(&option["options"])
                .into_iter()
                .map(|c| model(c.value, c.label, c.help))
                .collect(),
            None => list(&self.models["availableModels"])
                .map(|m| {
                    model(
                        text(&m["modelId"]),
                        text(&m["name"]),
                        text(&m["description"]),
                    )
                })
                .collect(),
        };
        if models.is_empty()
            && let Some(id) = &current
        {
            // No list, but the agent names the model it runs.
            models.push(model(id.clone(), String::new(), String::new()));
        }
        // With no model at all the options have no model to sit on: they
        // reach the thread only through the selection.
        for model in &mut models {
            model.options = options.iter().map(|(o, _)| o.clone()).collect();
            model.context_window = self.windows.get(&model.id).copied();
        }
        let (models, fixes) = tidy(models);
        notices.extend(fixes);
        let selection = EventBody::SelectionReported {
            model: current,
            options: options
                .into_iter()
                .filter_map(|(o, value)| value.map(|v| (o.id, v)))
                .collect::<BTreeMap<_, _>>(),
        };
        let mut events = vec![EventBody::ModelsOffered { models }, selection];
        for notice in notices {
            let key = match &notice {
                EventBody::Notice { code, text, .. } => {
                    (code.clone().unwrap_or_default(), text.clone())
                }
                _ => (String::new(), String::new()),
            };
            if self.warned.insert(key) {
                events.push(notice);
            }
        }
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

/// One config option other than the model, with the session's current
/// value; `None` for a kind H7 has no Option kind for. The agent's
/// current value is the session's choice, not a provider default, so the
/// option has no default.
fn config_option(option: &Value) -> Option<(ModelOption, Option<String>)> {
    let (kind, choices, current) = match option["type"].as_str() {
        Some("select") => (
            OptionKind::Choice,
            choices(&option["options"]),
            option["currentValue"].as_str().map(String::from),
        ),
        // Sent only to clients that advertise
        // `session.configOptions.boolean` (Plan 6B).
        Some("boolean") => (
            OptionKind::Toggle,
            Vec::new(),
            option["currentValue"].as_bool().map(|on| on.to_string()),
        ),
        _ => return None,
    };
    let id = text(&option["id"]);
    Some((
        ModelOption {
            label: label_or(&option["name"], &id),
            id,
            help: text(&option["description"]),
            kind,
            choices,
            default: None,
        },
        current,
    ))
}

/// The older `modes` as the mode option, if the agent listed any.
fn legacy_mode(modes: &Value) -> Option<ModelOption> {
    let choices: Vec<OptionChoice> = list(&modes["availableModes"])
        .map(|m| {
            let value = text(&m["id"]);
            OptionChoice {
                label: label_or(&m["name"], &value),
                risk: mode_risk(Some(value.as_str()), false),
                value,
                help: text(&m["description"]),
            }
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
        default: None,
    })
}

/// Each mode choice with the risk of the H7 mode of the same id: an agent
/// that names a mode `acceptEdits` or `bypassPermissions` means what
/// Claude Code means by it. Gemini CLI's `yolo` runs every tool without
/// asking and its `autoEdit` edits without asking, so they carry the same
/// risks (contract spec 6.2). Other ids say nothing.
fn with_risk(choices: &mut [OptionChoice]) {
    for c in choices {
        c.risk = match c.value.as_str() {
            "yolo" => Some(Risk::Bypass),
            "autoEdit" => Some(Risk::Elevated),
            id => mode_risk(Some(id), false),
        };
    }
}

/// A select option's values, its groups flattened in order.
fn choices(options: &Value) -> Vec<OptionChoice> {
    let mut out = Vec::new();
    for choice in list(options) {
        if choice["options"].is_array() {
            out.extend(choices(&choice["options"]));
        } else {
            let value = text(&choice["value"]);
            out.push(OptionChoice {
                label: label_or(&choice["name"], &value),
                value,
                help: text(&choice["description"]),
                risk: None,
            });
        }
    }
    out
}

/// An `available_commands_update`: the whole command list, through
/// `tidy_commands`, then its warnings.
pub(crate) fn commands(update: &Value) -> Vec<EventBody> {
    let commands = list(&update["availableCommands"])
        .map(|c| ProviderCommand {
            name: text(&c["name"]),
            description: text(&c["description"]),
            args_hint: c["input"]["hint"]
                .as_str()
                .filter(|h| !h.is_empty())
                .map(String::from),
            source: CommandSource::Provider,
        })
        .collect();
    let (commands, notices) = tidy_commands(commands);
    let mut events = vec![EventBody::CommandsOffered { commands }];
    events.extend(notices);
    events
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// The agent's name for something, or its id when the name is empty.
fn label_or(name: &Value, id: &str) -> String {
    match name.as_str() {
        Some(name) if !name.is_empty() => name.to_owned(),
        _ => id.to_owned(),
    }
}
