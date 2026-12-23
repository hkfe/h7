//! The models and modes a backend offers, for the pickers.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Catalog {
    pub models: Vec<ModelInfo>,
    pub modes: Vec<ModeInfo>,
    pub default_model: Option<String>,
    /// The reasoning efforts the backend takes whatever the model; a
    /// model's own [`ModelInfo::efforts`] add to them. Empty with no models
    /// listed: the backend takes none.
    #[serde(default)]
    pub efforts: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ModelInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    /// The reasoning efforts it takes; empty if none.
    pub efforts: Vec<String>,
    pub default_effort: Option<String>,
    pub images: bool,
    /// Offered only by its id, not in pickers.
    pub hidden: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModeInfo {
    pub id: String,
    pub name: String,
    pub description: String,
    /// Which of H7's modes this one is, if any.
    pub h7: Option<H7Mode>,
    /// It runs without asking: it needs the same consent as
    /// `bypassPermissions`. Every bypass check reads this, never the id.
    pub bypass: bool,
}

/// H7's modes: Claude Code's permission modes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum H7Mode {
    Default,
    AcceptEdits,
    Plan,
    /// Claude approves or refuses each action itself, asking no one.
    Auto,
    BypassPermissions,
}

impl H7Mode {
    pub fn id(self) -> &'static str {
        match self {
            H7Mode::Default => "default",
            H7Mode::AcceptEdits => "acceptEdits",
            H7Mode::Plan => "plan",
            H7Mode::Auto => "auto",
            H7Mode::BypassPermissions => "bypassPermissions",
        }
    }
}

impl Catalog {
    /// The mode named `id`, if offered.
    pub fn mode(&self, id: &str) -> Option<&ModeInfo> {
        self.modes.iter().find(|m| m.id == id)
    }

    /// Every effort it takes: [`Catalog::efforts`], then those only some
    /// models take, each once, in order.
    pub fn all_efforts(&self) -> Vec<&str> {
        let mut all: Vec<&str> = Vec::new();
        let listed = (self.efforts.iter()).chain(self.models.iter().flat_map(|m| &m.efforts));
        for effort in listed {
            if !all.contains(&effort.as_str()) {
                all.push(effort);
            }
        }
        all
    }

    /// Whether mode `id` runs without asking (see [`ModeInfo::bypass`]).
    pub fn bypasses(&self, id: &str) -> bool {
        self.mode(id).is_some_and(|m| m.bypass)
    }
}
