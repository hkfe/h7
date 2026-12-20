//! Protocol 8: plugin views. A plugin's surface (a bar segment, a row
//! decoration, a split, a float, a screen) is a tree of [`Node`]s the
//! server mounts in a window and then patches ([`Op`]); the client sends
//! back what the user did to it ([`EventKind`]).
//!
//! The wire has one generic node, not a type per component: a component
//! or a prop added later is a UI-service change, not a protocol change.
//! What a client can draw it says in its declaration ([`ViewCaps`]); a
//! component it lacks it draws as the node's `Fallback` text, or its
//! children's text.

mod ops;

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub use ops::{Op, OpError, apply};

/// The largest `view.mount`, in bytes of JSON: a bigger tree is not sent.
pub const MAX_MOUNT_BYTES: usize = 256 * 1024;

/// The deepest a view message's JSON nests (objects and arrays): a deeper
/// one is not sent. Clients read with serde_json's limit of 128; each tree
/// level is two (a node and its `c`), so about 48 levels fit, with room
/// for props.
pub const MAX_NESTING: usize = 100;

/// How deep `json` nests: its deepest object or array, counting from 1.
pub fn nesting(json: &str) -> usize {
    let (mut depth, mut deepest) = (0usize, 0usize);
    let (mut in_string, mut escaped) = (false, false);
    for b in json.bytes() {
        if in_string {
            match b {
                _ if escaped => escaped = false,
                b'\\' => escaped = true,
                b'"' => in_string = false,
                _ => {}
            }
            continue;
        }
        match b {
            b'"' => in_string = true,
            b'{' | b'[' => {
                depth += 1;
                deepest = deepest.max(depth);
            }
            b'}' | b']' => depth = depth.saturating_sub(1),
            _ => {}
        }
    }
    deepest
}

/// The node a `view.event` names, by the rule for stale events: `node` is
/// read against the tree at `event_rev` only. An event sent before a patch
/// the server has since made (`event_rev` is not `rev`, the tree's) is
/// dropped, as its path may now name another node.
pub fn event_target<'a>(
    tree: &'a Node,
    rev: u64,
    node: &[u32],
    event_rev: u64,
) -> Option<&'a Node> {
    if event_rev != rev {
        return None;
    }
    tree.get(node)
}

/// One node of a view: a component (`t`), its key among its siblings
/// (`k`), its props (`p`) and its children (`c`).
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ViewNode"))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Node {
    /// The component: `Text`, `Row`, `List`, ...
    pub t: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub k: Option<String>,
    #[serde(default)]
    #[cfg_attr(test, ts(type = "Record<string, unknown>", optional = false))]
    pub p: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(test, ts(as = "Option<Vec<Node>>", optional))]
    pub c: Vec<Node>,
}

impl Node {
    /// A `component` with no key, props or children.
    pub fn new(component: impl Into<String>) -> Node {
        Node {
            t: component.into(),
            k: None,
            p: BTreeMap::new(),
            c: Vec::new(),
        }
    }

    pub fn key(mut self, key: impl Into<String>) -> Node {
        self.k = Some(key.into());
        self
    }

    pub fn prop(mut self, name: impl Into<String>, value: Value) -> Node {
        self.p.insert(name.into(), value);
        self
    }

    pub fn child(mut self, node: Node) -> Node {
        self.c.push(node);
        self
    }

    /// The node at `path` (child indices from this node, as in an op or a
    /// `view.event`), if there is one.
    pub fn get(&self, path: &[u32]) -> Option<&Node> {
        path.iter()
            .try_fold(self, |node, &i| node.c.get(i as usize))
    }
}

/// Where a view is drawn in its window.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ViewSurface"))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Surface {
    /// A segment of a bar: `top`, `status`, `composer.left`,
    /// `composer.right` or `winbar`. A narrow bar drops the highest
    /// `order` first.
    Segment { bar: String, order: i32 },
    /// On a transcript row (`row`, an entry id) of thread `session_id`:
    /// `place` is `replace`, `below`, `label` or `gutter`.
    Decoration {
        session_id: String,
        row: String,
        place: String,
    },
    /// A row of its own in thread `session_id`'s transcript, after entry
    /// `after` (at the end without one).
    Row {
        session_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    /// Beside the chat: `side` is `left`, `right` or `bottom`. `size` is
    /// in columns (rows for `bottom`); one below 1 is a fraction of the
    /// window. Below `min_columns` the split shows as a float instead.
    Split {
        side: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        size: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min_columns: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// Over the chat, newest on top; never over an approval card.
    /// `anchor` is `center`, `top`, `bottom`, `bottom-right` or `cursor`;
    /// `width` and `height` in cells. `right` is drawn at the right of the
    /// title bar, `footer` below the body.
    Float {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        anchor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        width: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        height: Option<u32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        right: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        footer: Option<String>,
        /// Whether it takes the keys (`false` for a passive float).
        #[serde(default = "yes")]
        #[cfg_attr(test, ts(optional = false))]
        focus: bool,
    },
    /// The whole window; Esc pops it.
    Screen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
    },
    /// A surface this build does not know (from a newer server). Never sent.
    #[serde(other)]
    #[cfg_attr(test, ts(skip))]
    Other,
}

fn yes() -> bool {
    true
}

/// What the user did to a node (`view.event`).
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ViewEventKind"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    /// Enter or a click.
    Activate,
    /// The selection moved (`value`: the new selection).
    Select,
    /// Opened or closed, on or off (`value`: the new state).
    Toggle,
    /// A form was sent.
    Submit,
    /// A field's value changed (`value`: the new value).
    Change,
    /// A key the surface asked for (`value`: the key).
    Key,
    /// An event this build does not know (from a newer client). Never sent.
    #[serde(other)]
    #[cfg_attr(test, ts(skip))]
    Other,
}

/// How many colours a client draws. One without colour draws by role
/// (`accent` bold, `t3` dim).
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ViewColor"))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Color {
    #[default]
    #[serde(rename = "none")]
    None,
    #[serde(rename = "16")]
    Ansi16,
    #[serde(rename = "256")]
    Ansi256,
    #[serde(rename = "truecolor")]
    Truecolor,
    /// A value this build does not know (from a newer client): drawn as
    /// `none`. Never sent.
    #[serde(other, rename = "other")]
    #[cfg_attr(test, ts(skip))]
    Other,
}

/// What views a client can draw: in its declaration's `view`, with the
/// `view` capability.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewCaps {
    /// The components it draws: `Text`, `Row`, ...
    #[serde(default)]
    #[cfg_attr(test, ts(optional = false))]
    pub components: Vec<String>,
    /// The surfaces it has: `segment`, `decoration`, `row`, `split`,
    /// `float`, `screen`. A split falls back to a float; a float or a
    /// screen to a toast.
    #[serde(default)]
    #[cfg_attr(test, ts(optional = false))]
    pub surfaces: Vec<String>,
    /// Whether it runs animations (`Anim`, spinners).
    #[serde(default)]
    #[cfg_attr(test, ts(optional = false))]
    pub anim: bool,
    #[serde(default)]
    #[cfg_attr(test, ts(optional = false))]
    pub color: Color,
    /// The narrowest window it draws views in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_columns: Option<u32>,
}

/// The most components a client may list.
pub const MAX_COMPONENTS: usize = 256;
/// The most surfaces a client may list.
pub const MAX_SURFACES: usize = 32;
/// The longest component or surface name.
pub const MAX_NAME: usize = 32;

impl ViewCaps {
    /// Whether the lists are within their limits; why not, if they are not.
    pub fn check(&self) -> Result<(), String> {
        let list = |field: &str, names: &[String], most: usize| -> Result<(), String> {
            if names.len() > most {
                return Err(format!("declaration.view.{field}: at most {most}"));
            }
            for name in names {
                let n = name.chars().count();
                if n == 0 || n > MAX_NAME || name.chars().any(char::is_control) {
                    return Err(format!(
                        "declaration.view.{field}: names of 1 to {MAX_NAME} characters"
                    ));
                }
            }
            Ok(())
        };
        list("components", &self.components, MAX_COMPONENTS)?;
        list("surfaces", &self.surfaces, MAX_SURFACES)
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn caps_within_limits_pass() {
        let caps = ViewCaps {
            components: vec!["Text".into(), "Row".into()],
            surfaces: vec!["segment".into()],
            ..ViewCaps::default()
        };
        assert_eq!(caps.check(), Ok(()));
    }

    #[test]
    fn caps_out_of_limits_say_why() {
        let many = ViewCaps {
            components: vec!["Text".into(); MAX_COMPONENTS + 1],
            ..ViewCaps::default()
        };
        assert!(many.check().unwrap_err().contains("components"));
        let empty = ViewCaps {
            surfaces: vec![String::new()],
            ..ViewCaps::default()
        };
        assert!(empty.check().unwrap_err().contains("surfaces"));
        let long = ViewCaps {
            components: vec!["x".repeat(MAX_NAME + 1)],
            ..ViewCaps::default()
        };
        assert!(long.check().is_err());
        let control = ViewCaps {
            surfaces: vec!["seg\u{7}ment".into()],
            ..ViewCaps::default()
        };
        assert!(control.check().unwrap_err().contains("surfaces"));
    }

    #[test]
    fn a_float_takes_focus_unless_told_not_to() {
        let float: Surface = serde_json::from_value(serde_json::json!({"kind":"float"})).unwrap();
        assert_eq!(
            float,
            Surface::Float {
                anchor: None,
                width: None,
                height: None,
                title: None,
                right: None,
                footer: None,
                focus: true
            }
        );
    }

    /// A tree whose keys would read as other paths if `node` were a key
    /// path: `a/b` as two steps, and `2` as the child at index 2.
    fn tricky() -> Node {
        Node::new("Column")
            .child(Node::new("Text").key("2").prop("text", json!("keyed 2")))
            .child(Node::new("Text").key("a/b").prop("text", json!("slash")))
            .child(Node::new("Text").prop("text", json!("third")))
            .child(
                Node::new("Row")
                    .key("a")
                    .child(Node::new("Text").key("b").prop("text", json!("a then b"))),
            )
    }

    fn text_at(tree: &Node, path: &[u32]) -> Option<String> {
        tree.get(path)
            .and_then(|n| n.p.get("text"))
            .and_then(|v| v.as_str())
            .map(String::from)
    }

    #[test]
    fn an_index_path_names_one_node_whatever_the_keys() {
        let tree = tricky();
        // The child keyed `2` and the child at index 2 are different nodes.
        assert_eq!(text_at(&tree, &[0]).as_deref(), Some("keyed 2"));
        assert_eq!(text_at(&tree, &[2]).as_deref(), Some("third"));
        // The child keyed `a/b` and `b` under `a` are different nodes.
        assert_eq!(text_at(&tree, &[1]).as_deref(), Some("slash"));
        assert_eq!(text_at(&tree, &[3, 0]).as_deref(), Some("a then b"));
        assert_eq!(tree.get(&[]), Some(&tree));
        assert_eq!(tree.get(&[4]), None);
        assert_eq!(tree.get(&[2, 0]), None);
    }

    #[test]
    fn an_unknown_event_or_color_is_read_not_refused() {
        let event: EventKind = serde_json::from_value(json!("hover")).unwrap();
        assert_eq!(event, EventKind::Other);
        let color: Color = serde_json::from_value(json!("hdr")).unwrap();
        assert_eq!(color, Color::Other);
        // A declaration with a newer colour still parses.
        let caps: ViewCaps =
            serde_json::from_value(json!({"components":["Text"],"color":"hdr"})).unwrap();
        assert_eq!(caps.color, Color::Other);
        // Written back (as the debug tap writes a hello), it is `other`.
        assert_eq!(serde_json::to_value(Color::Other).unwrap(), json!("other"));
        assert_eq!(
            serde_json::to_value(EventKind::Other).unwrap(),
            json!("other")
        );
    }

    #[test]
    fn an_event_sent_before_a_reorder_is_dropped() {
        // At rev 1 the user activates `a`, the first child.
        let mut tree = Node::new("List")
            .child(Node::new("Text").key("a"))
            .child(Node::new("Text").key("b"));
        let key = |n: Option<&Node>| n.and_then(|n| n.k.clone());
        assert_eq!(key(event_target(&tree, 1, &[0], 1)).as_deref(), Some("a"));
        // Before the event arrives, the server moves `b` first (rev 2).
        apply(
            &mut tree,
            &Op::Move {
                path: vec![],
                from: 1,
                to: 0,
            },
        )
        .unwrap();
        // The event still says [0] at rev 1: that is `b` now, so it is
        // dropped rather than sent to the wrong node.
        assert_eq!(event_target(&tree, 2, &[0], 1), None);
        // One sent at rev 2 names the node the user saw.
        assert_eq!(key(event_target(&tree, 2, &[1], 2)).as_deref(), Some("a"));
        // An event from a rev not yet made is dropped too.
        assert_eq!(event_target(&tree, 2, &[1], 3), None);
    }

    /// A `view.mount` line of a tree `levels` deep, as the server writes it.
    fn mount_line(levels: usize) -> String {
        let tree = (1..levels).fold(Node::new("Text"), |inner, _| {
            Node::new("Column").child(inner)
        });
        crate::framing::encode(&crate::ServerMessage::ViewMount {
            view: "v".into(),
            window: 1,
            surface: Surface::Screen { title: None },
            rev: 1,
            tree,
        })
    }

    #[test]
    fn a_mount_within_the_nesting_limit_reads_and_a_deeper_one_may_not() {
        // A tree level is two levels of JSON: 49 levels nest 99 deep.
        let line = mount_line(49);
        assert_eq!(nesting(&line), 99);
        assert!(nesting(&line) <= MAX_NESTING);
        // As the Rust client reads a line, then as a message.
        let value: Value = serde_json::from_str(&line).unwrap();
        assert!(serde_json::from_value::<crate::ServerMessage>(value).is_ok());
        assert!(serde_json::from_str::<crate::ServerMessage>(&line).is_ok());
        // Past serde_json's limit of 128 the line cannot be read at all:
        // why the server sends nothing past MAX_NESTING.
        let line = mount_line(64);
        assert!(nesting(&line) > 128);
        let error = serde_json::from_str::<Value>(&line).unwrap_err();
        assert!(error.to_string().contains("recursion limit"), "{error}");
    }

    #[test]
    fn nesting_counts_brackets_outside_strings() {
        assert_eq!(nesting("1"), 0);
        assert_eq!(nesting(r#"{"a":[{"b":[]}]}"#), 4);
        assert_eq!(nesting(r#"{"a":"[[[{{{\"]]"}"#), 1);
    }
}
