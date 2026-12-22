//! What the user answered about plugin permissions, and what they are
//! being asked, kept across reloads: a denial lasts until H7 restarts, and
//! a question is asked once even if the plugin's runtime reloads while it
//! is open.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};

use h7_protocol::UiPiece;

use crate::PluginId;

/// An open question: its pick and what it shows, the plugin, and what
/// Allow grants.
#[derive(Clone)]
struct Question {
    ui_id: String,
    piece: UiPiece,
    id: PluginId,
    grants: Vec<String>,
}

#[derive(Default)]
struct State {
    /// `(PluginId::key, kind)` the user said no to.
    denied: BTreeSet<(String, String)>,
    /// Open questions by `(PluginId::key, kind)`.
    asking: BTreeMap<(String, String), Question>,
}

/// The user's answers and open questions about plugin permissions, by
/// plugin identity ([`PluginId::key`]) and kind (`model`, `run`, ...).
/// Cloning shares it: H7 keeps one for every runtime.
#[derive(Clone, Default)]
pub struct Consent(Arc<Mutex<State>>);

/// A question answered after the runtime that asked it reloaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Settled {
    pub id: PluginId,
    /// What was asked about: `model`, `presence`, `run`, `agents`, `bypass`, `sessions`,
    /// `swap`, ...
    pub kind: String,
    /// What Allow grants: `model`, `run:gh`, `agents`, `bypass`, ...
    pub grants: Vec<String>,
}

impl Consent {
    pub fn new() -> Self {
        Consent::default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn at(id: &PluginId, kind: &str) -> (String, String) {
        (id.key(), kind.to_string())
    }

    /// Whether the user said no to `id` having `kind`, since H7 started.
    pub fn denied(&self, id: &PluginId, kind: &str) -> bool {
        self.state().denied.contains(&Consent::at(id, kind))
    }

    /// The user said no: until H7 restarts.
    pub fn deny(&self, id: &PluginId, kind: &str) {
        self.state().denied.insert(Consent::at(id, kind));
    }

    /// The pick that asks whether `id` may have `kind`, if one is open.
    pub fn asking(&self, id: &PluginId, kind: &str) -> Option<String> {
        let state = self.state();
        state
            .asking
            .get(&Consent::at(id, kind))
            .map(|q| q.ui_id.clone())
    }

    /// The open question whether `id` may have `kind`: its pick and what
    /// it shows, to show it again to a window that never answered it.
    pub fn open(&self, id: &PluginId, kind: &str) -> Option<(String, UiPiece)> {
        let state = self.state();
        let question = state.asking.get(&Consent::at(id, kind))?;
        Some((question.ui_id.clone(), question.piece.clone()))
    }

    /// Pick `ui_id`, showing `piece`, asks whether `id` may have `kind`;
    /// Allow grants `grants`.
    pub fn ask(&self, id: &PluginId, kind: &str, ui_id: &str, piece: UiPiece, grants: Vec<String>) {
        let question = Question {
            ui_id: ui_id.to_string(),
            piece,
            id: id.clone(),
            grants,
        };
        self.state().asking.insert(Consent::at(id, kind), question);
    }

    /// Pick `ui_id` was answered: the question it asked, now closed.
    pub fn settle(&self, ui_id: &str) -> Option<Settled> {
        let mut state = self.state();
        let at = (state.asking.iter())
            .find(|(_, q)| q.ui_id == ui_id)
            .map(|(at, _)| at.clone())?;
        let question = state.asking.remove(&at)?;
        Some(Settled {
            id: question.id,
            kind: at.1,
            grants: question.grants,
        })
    }
}
