//! What a plugin registered while its `init.luau` ran.

use h7_protocol::event::{EVENT_TYPES, NOT_HOOKABLE};
use h7_protocol::plugin::{ArgSpec, KeyBinding, SettingInfo, ToolInfo};
use h7_protocol::ui::{UiEvent, UiEventKind};
use mlua::Function;
use std::collections::HashMap;

/// One `h7.on` registration. Bit `i` of `mask` is `EVENT_TYPES[i]`.
pub struct Hook {
    pub mask: u32,
    pub handler: Function,
}

/// One `h7.on` registration for a server topic (`memory_changed`).
pub struct TopicHook {
    pub name: String,
    pub handler: Function,
}

pub struct CommandEntry {
    pub name: String,
    pub description: String,
    /// Declared arguments; empty: the command takes plain text.
    pub args: Vec<ArgSpec>,
    /// `complete` functions of `string` and `rest` arguments, by argument name.
    pub completers: Vec<(String, Function)>,
    pub handler: Function,
}

pub struct ToolEntry {
    pub info: ToolInfo,
    /// What the plugin asked for with `timeout_ms`; `None`: the instance's tool budget.
    pub timeout: Option<std::time::Duration>,
    pub handler: Function,
}

/// `h7.export(name, fn)` (Task 18).
pub struct ExportEntry {
    pub name: String,
    pub handler: Function,
}

/// `h7.mention(name, { description, complete, expand })` (Task 14).
pub struct MentionEntry {
    pub name: String,
    pub description: String,
    pub complete: Function,
    pub expand: Option<Function>,
}

#[derive(Default)]
pub struct Registry {
    /// True only while `init.luau` runs.
    pub open: bool,
    /// The `h7.job.define` names.
    pub jobs: std::collections::BTreeSet<String>,
    pub hooks: Vec<Hook>,
    pub commands: Vec<CommandEntry>,
    pub tools: Vec<ToolEntry>,
    pub topics: Vec<TopicHook>,
    pub status: Option<Function>,
    pub settings: Vec<SettingInfo>,
    /// `h7.key` bindings; `plugin` is filled in by the manager.
    pub keys: Vec<KeyBinding>,
    /// Panel handlers, by local panel id (sidebar, bottom).
    pub ui: HashMap<String, UiHandlers>,
    /// Overlay handlers, by full overlay id (`<plugin>/<local>@<client>`): one set per window.
    pub overlays: HashMap<String, UiHandlers>,
    /// `h7.ui.formatter` functions, by custom event name.
    pub formatters: HashMap<String, Function>,
    /// `h7.export` functions (Task 18).
    pub exports: Vec<ExportEntry>,
    /// `h7.mention` providers (Task 14).
    pub mentions: Vec<MentionEntry>,
    /// `h7.input.on_submit` (Task 14).
    pub on_submit: Option<Function>,
    /// `h7.on("<plugin>:<event>")` handlers (Task 19).
    pub plugin_events: Vec<TopicHook>,
}

/// The widget-event handlers of one panel or overlay.
#[derive(Clone, Default)]
pub struct UiHandlers {
    pub on_select: Option<Function>,
    pub on_submit: Option<Function>,
    pub on_cancel: Option<Function>,
}

impl UiHandlers {
    /// The events handled, in the order Select, Submit, Cancel.
    pub fn events(&self) -> Vec<UiEventKind> {
        let mut events = Vec::new();
        if self.on_select.is_some() {
            events.push(UiEventKind::Select);
        }
        if self.on_submit.is_some() {
            events.push(UiEventKind::Submit);
        }
        if self.on_cancel.is_some() {
            events.push(UiEventKind::Cancel);
        }
        events
    }

    pub fn for_event(&self, event: &UiEvent) -> Option<Function> {
        match event {
            UiEvent::Select { .. } => self.on_select.clone(),
            UiEvent::Submit { .. } => self.on_submit.clone(),
            UiEvent::Cancel => self.on_cancel.clone(),
        }
    }
}

/// The bit of an event type; 0 for the `NOT_HOOKABLE` types (they never pass through
/// plugins) and unknown names.
pub fn mask_of(type_name: &str) -> u32 {
    if NOT_HOOKABLE.contains(&type_name) {
        return 0;
    }
    EVENT_TYPES
        .iter()
        .position(|name| *name == type_name)
        .map_or(0, |i| 1 << i)
}

const fn same_bytes(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut i = 0;
    while i < a.len() {
        if a[i] != b[i] {
            return false;
        }
        i += 1;
    }
    true
}

const fn is_unhookable(name: &[u8]) -> bool {
    let mut i = 0;
    while i < NOT_HOOKABLE.len() {
        if same_bytes(name, NOT_HOOKABLE[i].as_bytes()) {
            return true;
        }
        i += 1;
    }
    false
}

/// Every event type a hook can take, as `h7.on("*", …)` does.
pub const ALL_HOOKS: u32 = {
    let mut mask = 0;
    let mut i = 0;
    while i < EVENT_TYPES.len() {
        if !is_unhookable(EVENT_TYPES[i].as_bytes()) {
            mask |= 1 << i;
        }
        i += 1;
    }
    mask
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_hookable_type_has_a_bit() {
        for (i, name) in EVENT_TYPES.iter().enumerate() {
            if NOT_HOOKABLE.contains(name) {
                assert_eq!(mask_of(name), 0);
                assert_eq!(ALL_HOOKS & (1 << i), 0);
            } else {
                assert_eq!(mask_of(name), 1 << i);
                assert_ne!(ALL_HOOKS & (1 << i), 0);
            }
        }
        assert_eq!(mask_of("nope"), 0);
    }
}
