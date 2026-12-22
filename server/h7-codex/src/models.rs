//! The models Codex offers, from its app-server's `model/list`.

use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

use h7_backend::rpc::Peer;
use h7_backend::{Catalog, ModelInfo, live};
use serde_json::{Value, json};

use crate::backend::ID;

/// How long Codex may take for the whole list.
const LIMIT: Duration = Duration::from_secs(30);
/// More pages than this is not a list to wait for.
const MAX_PAGES: usize = 20;

/// The models, and the id of the one marked as the default.
type List = (Vec<ModelInfo>, Option<String>);

/// Asks for the models on a thread of its own and keeps them for
/// `program`, then calls `learned`. An answer that is late, missing or odd
/// changes nothing: the chat never waits for it or hears of it.
pub(crate) fn learn(
    peer: Peer,
    program: PathBuf,
    learned: impl FnOnce() + Send + 'static,
) -> io::Result<()> {
    thread::Builder::new().spawn(move || {
        if let Some((models, default_model)) = list(&peer, LIMIT) {
            live::learn(ID, &program, models, default_model);
            learned();
        }
    })?;
    Ok(())
}

/// The model to ask Codex for when H7 is set to `model`. H7's `default` is
/// no model of Codex's: it is the one Codex marked as its default, or
/// `None` while that is not known.
pub(crate) fn resolve(model: &str, program: Option<&Path>) -> Option<String> {
    if model != "default" {
        return Some(model.into());
    }
    live::apply(ID, program?, Catalog::default()).default_model
}

/// Every model and the default one, or `None` unless the whole list came
/// within `limit`. Closing the connection ends the wait.
fn list(peer: &Peer, limit: Duration) -> Option<List> {
    let start = Instant::now();
    let mut models: Vec<ModelInfo> = Vec::new();
    let mut default_model = None;
    let mut cursors: Vec<String> = Vec::new();
    for _ in 0..MAX_PAGES {
        let params = match cursors.last() {
            Some(cursor) => json!({"cursor": cursor}),
            None => json!({}),
        };
        let reply = peer.request("model/list", params).ok()?;
        let left = limit.saturating_sub(start.elapsed());
        let page = reply.recv_timeout(left).ok()?.ok()?;
        for entry in page["data"].as_array()? {
            let Some(model) = model(entry) else { continue };
            if default_model.is_none() && entry["isDefault"] == true {
                default_model = Some(model.id.clone());
            }
            // Two entries can be presets of one model.
            if !models.iter().any(|m| m.id == model.id) {
                models.push(model);
            }
        }
        match &page["nextCursor"] {
            Value::Null => return Some((models, default_model)),
            // A cursor seen before would go round forever.
            Value::String(next) if !cursors.contains(next) => cursors.push(next.clone()),
            _ => return None,
        }
    }
    None
}

/// One entry of the list, or `None` if nothing in it can name the model.
fn model(entry: &Value) -> Option<ModelInfo> {
    let text = |value: &Value| value.as_str().filter(|s| !s.is_empty()).map(String::from);
    // `model` is what turn/start takes; `id` names the entry.
    let id = text(&entry["model"]).or_else(|| text(&entry["id"]))?;
    Some(ModelInfo {
        name: text(&entry["displayName"]).unwrap_or_else(|| id.clone()),
        description: text(&entry["description"]).unwrap_or_default(),
        efforts: (entry["supportedReasoningEfforts"].as_array().into_iter())
            .flatten()
            .filter_map(|effort| text(&effort["reasoningEffort"]))
            .collect(),
        default_effort: text(&entry["defaultReasoningEffort"]),
        // Left out by an older Codex, it means text and images.
        images: (entry["inputModalities"].as_array())
            .is_none_or(|kinds| kinds.iter().any(|kind| kind == "image")),
        hidden: entry["hidden"] == true,
        id,
    })
}

#[cfg(test)]
mod tests;
