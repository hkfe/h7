//! Input-box hooks on the wire: completion items, mentions, refusals (Task 13).
//!
//! All of it is behind `capability::INPUT_HOOKS`: a server advertises it when its plugin host has
//! input hooks; a client that does not list it still gets `candidates` and plain errors.

use serde::{Deserialize, Serialize};

/// The longest `@query` a client sends.
pub const MAX_MENTION_QUERY_CHARS: usize = 64;

/// One completion candidate with what a popup shows for it. `value` replaces the last word.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompletionItem {
    pub value: String,
    /// Shown instead of `value`; empty: `value` is shown.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl CompletionItem {
    pub fn plain(value: impl Into<String>) -> Self {
        CompletionItem {
            value: value.into(),
            label: String::new(),
            detail: String::new(),
        }
    }

    /// What a popup shows: the label, or the value.
    pub fn shown(&self) -> &str {
        if self.label.is_empty() {
            &self.value
        } else {
            &self.label
        }
    }
}

/// One `@` provider a plugin registered (`h7.mention`), for `command.list`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionInfo {
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub plugin: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionCompleteParams {
    pub session_id: String,
    /// What follows the `@` up to the cursor; may be empty.
    #[serde(default)]
    pub query: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionCompleteResult {
    #[serde(default)]
    pub items: Vec<MentionItem>,
}

/// One item of the mention popup. Accepting it puts `@<value>` in the input.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionItem {
    pub provider: String,
    pub value: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub label: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub detail: String,
}

impl MentionItem {
    /// What a popup shows: the label, or the value.
    pub fn shown(&self) -> &str {
        if self.label.is_empty() {
            &self.value
        } else {
            &self.label
        }
    }
}

/// A mention the user accepted from the popup and kept in the message (`session.send`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MentionRef {
    pub provider: String,
    pub value: String,
}

/// `data` of a `MESSAGE_REFUSED` error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageRefused {
    pub plugin: String,
    pub reason: String,
}

/// `^[a-z][a-z0-9_-]{0,31}$`, the same rule as command names.
pub fn is_mention_name(name: &str) -> bool {
    crate::plugin::is_command_name(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn items_and_mentions_round_trip_with_optional_fields_left_out() {
        let item = CompletionItem::plain("src/");
        assert_eq!(
            serde_json::to_value(&item).unwrap(),
            json!({"value": "src/"})
        );
        assert_eq!(item.shown(), "src/");
        let rich: CompletionItem =
            serde_json::from_value(json!({"value": "a", "label": "Alpha", "detail": "first"}))
                .unwrap();
        assert_eq!(rich.shown(), "Alpha");
        let info: MentionInfo =
            serde_json::from_value(json!({"name": "files", "plugin": "p"})).unwrap();
        assert_eq!(info.description, "");
        let params: MentionCompleteParams =
            serde_json::from_value(json!({"session_id": "s"})).unwrap();
        assert_eq!(params.query, "");
        let result: MentionCompleteResult = serde_json::from_value(json!({})).unwrap();
        assert!(result.items.is_empty());
        let item = MentionItem {
            provider: "files".into(),
            value: "notes".into(),
            label: String::new(),
            detail: String::new(),
        };
        assert_eq!(
            serde_json::to_value(&item).unwrap(),
            json!({"provider": "files", "value": "notes"})
        );
        assert_eq!(item.shown(), "notes");
        let refused = MessageRefused {
            plugin: "g".into(),
            reason: "no".into(),
        };
        assert_eq!(
            serde_json::from_value::<MessageRefused>(serde_json::to_value(&refused).unwrap())
                .unwrap(),
            refused
        );
        assert!(is_mention_name("files") && !is_mention_name("Files") && !is_mention_name("1x"));
    }
}
