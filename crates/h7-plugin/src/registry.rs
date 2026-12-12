//! What a plugin registered while its `init.luau` ran.

use h7_protocol::event::EVENT_TYPES;
use h7_protocol::plugin::ToolInfo;
use mlua::Function;

/// One `h7.on` registration. Bit `i` of `mask` is `EVENT_TYPES[i]`.
pub struct Hook {
    pub mask: u32,
    pub handler: Function,
}

pub struct CommandEntry {
    pub name: String,
    pub description: String,
    pub handler: Function,
}

pub struct ToolEntry {
    pub info: ToolInfo,
    pub handler: Function,
}

#[derive(Default)]
pub struct Registry {
    /// True only while `init.luau` runs.
    pub open: bool,
    pub hooks: Vec<Hook>,
    pub commands: Vec<CommandEntry>,
    pub tools: Vec<ToolEntry>,
    pub status: Option<Function>,
}

/// The bit of an event type; 0 for "notice" (it never passes through plugins) and unknown names.
pub fn mask_of(type_name: &str) -> u32 {
    if type_name == "notice" {
        return 0;
    }
    EVENT_TYPES
        .iter()
        .position(|name| *name == type_name)
        .map_or(0, |i| 1 << i)
}

const fn is_notice(name: &[u8]) -> bool {
    let notice = b"notice";
    if name.len() != notice.len() {
        return false;
    }
    let mut i = 0;
    while i < notice.len() {
        if name[i] != notice[i] {
            return false;
        }
        i += 1;
    }
    true
}

/// Every event type a hook can take, as `h7.on("*", …)` does.
pub const ALL_HOOKS: u32 = {
    let mut mask = 0;
    let mut i = 0;
    while i < EVENT_TYPES.len() {
        if !is_notice(EVENT_TYPES[i].as_bytes()) {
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
    fn every_type_but_notice_has_a_bit() {
        for (i, name) in EVENT_TYPES.iter().enumerate() {
            if *name == "notice" {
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
