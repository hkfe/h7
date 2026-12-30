//! The models Codex offers, from its app-server's `model/list`. The
//! parser asks for every page itself and reports the whole list once, as
//! one `ModelsOffered`; a later listing replaces it whole.
//!
//! A model's context window, so a moved thread's seed is sized against it
//! (routes spec 7.3): the one `model/list` gives, else `backend.toml`'s
//! `[seed.windows]`, else the last `modelContextWindow` Codex reported for
//! that model in a turn's usage.

use std::collections::BTreeMap;

use h7_backend_contract::catalog::{self, ModelOption, OptionChoice, OptionKind, ProviderModel};
use h7_backend_contract::rpc::{RpcError, RpcId};
use h7_backend_contract::{EventBody, codes};
use serde_json::{Value, json};

/// The request that lists the models, one page at a time.
const LIST: &str = "model/list";
/// What Codex 0.178.0 sends when the account (and so the models it may
/// use) changed: login, logout, a workspace switch, or routing ready at
/// startup. Its protocol has no notification for the model list itself.
pub(crate) const MODELS_CHANGED: &str = "account/updated";
/// More pages than this is not a list to wait for.
const MAX_PAGES: usize = 20;
/// The ids of the listing's own requests start with this; 6B's never do.
const PREFIX: &str = "h7-models-";

/// The listing under way, if any.
#[derive(Debug, Default)]
pub(crate) struct Listing {
    /// The number the next request's id takes.
    next: u64,
    pending: Option<Pending>,
    /// `backend.toml`'s `[seed.windows]`, by model.
    windows: BTreeMap<String, u64>,
    /// The last window Codex reported for each model in a turn's usage.
    reported: BTreeMap<String, u64>,
}

#[derive(Debug)]
struct Pending {
    /// The id of the request whose reply is awaited.
    id: RpcId,
    /// Pages asked for so far.
    pages: usize,
    cursors: Vec<String>,
    models: Vec<ProviderModel>,
}

impl Listing {
    /// The windows `backend.toml` gives models `model/list` gives none.
    pub(crate) fn set_windows(&mut self, windows: BTreeMap<String, u64>) {
        self.windows = windows;
    }

    /// Codex reported `window` for `model` in a turn's usage: a later list
    /// gives it to that model when nothing else does.
    pub(crate) fn reported(&mut self, model: &str, window: u64) {
        self.reported.insert(model.to_owned(), window);
    }

    /// `model`'s window when `model/list` gave none.
    fn window(&self, model: &str) -> Option<u64> {
        (self.windows.get(model))
            .or_else(|| self.reported.get(model))
            .copied()
    }

    /// The first request line of a fresh listing. A listing under way is
    /// dropped: replies to its requests are ignored.
    pub(crate) fn start(&mut self) -> String {
        let (id, line) = self.request(None);
        self.pending = Some(Pending {
            id,
            pages: 1,
            cursors: Vec::new(),
            models: Vec::new(),
        });
        line
    }

    /// Whether `id` names one of the listing's own requests, current or
    /// dropped.
    pub(crate) fn owns(id: &RpcId) -> bool {
        matches!(id, RpcId::Str(id) if id.starts_with(PREFIX))
    }

    /// A reply to one of the listing's requests: the events it gives, and
    /// the next page's request line when there is one to ask for.
    pub(crate) fn reply(
        &mut self,
        id: &RpcId,
        result: Result<Value, RpcError>,
    ) -> (Vec<EventBody>, Option<String>) {
        if self.pending.as_ref().is_none_or(|p| p.id != *id) {
            return (Vec::new(), None);
        }
        let Some(mut pending) = self.pending.take() else {
            return (Vec::new(), None);
        };
        let page = match result {
            Ok(page) => page,
            Err(error) => {
                let warning = EventBody::warn(
                    codes::REFUSED,
                    format!("Codex did not list its models: {}", error.message),
                );
                return (vec![warning], None);
            }
        };
        let Some(entries) = page["data"].as_array() else {
            return (vec![abandoned("a page of the list has no models")], None);
        };
        for model in entries.iter().filter_map(model) {
            // Two entries can be presets of one model: the first is kept.
            if !pending.models.iter().any(|m| m.id == model.id) {
                pending.models.push(model);
            }
        }
        match &page["nextCursor"] {
            Value::Null => {
                let mut models = pending.models;
                for m in &mut models {
                    m.context_window = m.context_window.or_else(|| self.window(&m.id));
                }
                let (models, notices) = catalog::tidy(models);
                let mut events = vec![EventBody::ModelsOffered { models }];
                events.extend(notices);
                (events, None)
            }
            Value::String(cursor) if pending.cursors.contains(cursor) => (
                vec![abandoned("Codex sent the same page cursor twice")],
                None,
            ),
            Value::String(_) if pending.pages >= MAX_PAGES => (
                vec![abandoned(&format!("the list runs past {MAX_PAGES} pages"))],
                None,
            ),
            Value::String(cursor) => {
                let (id, line) = self.request(Some(cursor));
                pending.cursors.push(cursor.clone());
                pending.pages += 1;
                pending.id = id;
                self.pending = Some(pending);
                (Vec::new(), Some(line))
            }
            _ => (vec![abandoned("a page's cursor is not text")], None),
        }
    }

    /// A `model/list` request line, after `cursor` when given, and its id.
    /// Every page asks for hidden models too: they leave only the default
    /// picker, and can still be chosen by id.
    fn request(&mut self, cursor: Option<&str>) -> (RpcId, String) {
        let id = RpcId::Str(format!("{PREFIX}{}", self.next));
        self.next += 1;
        let params = match cursor {
            Some(cursor) => json!({"cursor": cursor, "includeHidden": true}),
            None => json!({"includeHidden": true}),
        };
        let line = json!({"id": id, "method": LIST, "params": params}).to_string();
        (id, line)
    }
}

/// The warning for a list given up on: no models are reported from it.
fn abandoned(why: &str) -> EventBody {
    EventBody::warn(
        codes::BACKEND_ERROR,
        format!("H7 gave up listing Codex's models: {why}"),
    )
}

/// One entry of the list, or `None` if nothing in it can name the model.
fn model(entry: &Value) -> Option<ProviderModel> {
    let text = |value: &Value| value.as_str().filter(|s| !s.is_empty()).map(String::from);
    // `model` is what turn/start takes; `id` names the entry.
    let id = text(&entry["model"]).or_else(|| text(&entry["id"]))?;
    let choices: Vec<OptionChoice> = (entry["supportedReasoningEfforts"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|effort| {
            let value = text(&effort["reasoningEffort"])?;
            Some(OptionChoice {
                label: value.clone(),
                help: text(&effort["description"]).unwrap_or_default(),
                value,
                risk: None,
            })
        })
        .collect();
    let options = if choices.is_empty() {
        Vec::new()
    } else {
        vec![ModelOption {
            id: "effort".into(),
            label: "Reasoning effort".into(),
            help: "How long the model thinks before it answers.".into(),
            kind: OptionKind::Choice,
            choices,
            default: text(&entry["defaultReasoningEffort"]),
        }]
    };
    Some(ProviderModel {
        label: text(&entry["displayName"]).unwrap_or_else(|| id.clone()),
        help: text(&entry["description"]).unwrap_or_default(),
        hidden: entry["hidden"] == true,
        // Left out by an older Codex, it means text and images.
        images: (entry["inputModalities"].as_array())
            .is_none_or(|kinds| kinds.iter().any(|kind| kind == "image")),
        is_default: entry["isDefault"] == true,
        context_window: entry["contextWindow"].as_u64().filter(|w| *w > 0),
        options,
        id,
    })
}
