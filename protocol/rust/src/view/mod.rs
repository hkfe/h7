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

pub mod components;
mod ops;

use std::collections::BTreeMap;

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

pub use ops::{Op, OpError, apply};

/// The largest `view.mount`, in bytes of JSON: a bigger tree is not sent.
pub const MAX_MOUNT_BYTES: usize = 256 * 1024;

/// The deepest a view message's JSON nests (objects and arrays): a deeper
/// one is not sent. Clients read with serde_json's limit of 128; each tree
/// level is two (a node and its `c`), so about 48 levels fit, with room
/// for props.
pub const MAX_NESTING: usize = 100;

/// The deepest a tree's own JSON nests ([`Node::nesting`]): a mount of a
/// deeper one is not sent. A patch wraps a node three levels deeper than
/// its own (the message, `ops`, the op), a mount one, so a tree that
/// mounts also fits in any op that carries it. A tree of nodes with flat
/// props is two levels a node: 48 nodes deep fit.
pub const MAX_TREE_NESTING: usize = MAX_NESTING - 3;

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

/// What a `view.event`'s `node` names in the tree as it is now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EventTarget<'a> {
    /// The node the user acted on.
    Node(&'a Node),
    /// A patch the client had not seen when it sent the event inserted,
    /// removed, moved or replaced a node on its path, so the path may now
    /// name another node. The event is dropped, answered `ok` with
    /// `stale: true` ([`EventResult`]).
    Stale,
    /// No node at the path, though no patch since moved it: the client
    /// sent a wrong path (`not_found`).
    Missing,
}

/// The node a `view.event` names, by the rule for stale events. `tree` is
/// at `rev`; `patches` are the latest patches, oldest first, each the rev
/// it made and its ops. An event sent at `event_rev` is read against the
/// ops after it: a `set` does not make it stale, as it moves no node (so
/// a field's edits, each sent before the echo of the one before, all
/// count, last writer wins). An insert, remove, move or replace on its
/// path does. So does an event older than the patches kept, or from a rev
/// not made yet.
pub fn event_target<'a>(
    tree: &'a Node,
    rev: u64,
    patches: &[(u64, Vec<Op>)],
    node: &[u32],
    event_rev: u64,
) -> EventTarget<'a> {
    if event_rev > rev {
        return EventTarget::Stale;
    }
    if event_rev < rev {
        let since: Vec<&(u64, Vec<Op>)> = patches.iter().filter(|(r, _)| *r > event_rev).collect();
        // Every rev from `event_rev + 1` to `rev`, or the history is gone.
        let whole = since.len() as u64 == rev - event_rev
            && since
                .iter()
                .zip(event_rev + 1..)
                .all(|((r, _), want)| *r == want);
        if !whole
            || since
                .iter()
                .flat_map(|(_, ops)| ops)
                .any(|op| op.moves(node))
        {
            return EventTarget::Stale;
        }
    }
    match tree.get(node) {
        Some(found) => EventTarget::Node(found),
        None => EventTarget::Missing,
    }
}

/// `result` of `view.event`: `stale` when the event was dropped (see
/// [`EventTarget::Stale`]). A client does nothing more on it: the patches
/// it had not seen are on their way, and the user acts again on what they
/// show.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ViewEventResult"))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventResult {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(test, ts(as = "Option<bool>", optional))]
    pub stale: bool,
}

/// A view as the server keeps it in a window: what its `view.mount`
/// sends, at `rev` (and sends again on `view.resync`).
#[derive(Debug, Clone, PartialEq)]
pub struct Mounted {
    pub view: String,
    pub window: u64,
    pub surface: Surface,
    pub rev: u64,
    pub tree: Node,
}

impl Mounted {
    /// Its `view.mount`.
    pub fn mount(&self) -> crate::ServerMessage {
        crate::ServerMessage::ViewMount {
            view: self.view.clone(),
            window: self.window,
            surface: self.surface.clone(),
            rev: self.rev,
            tree: self.tree.clone(),
        }
    }

    /// This view after `ops` and, if there is one, a new `surface`, at
    /// the next `rev`; and the `view.patch` that makes it. A view whose
    /// surface alone changes (a float's title) is patched with no ops,
    /// so events sent before it stay fresh ([`event_target`]). A new
    /// surface must be of the view's kind ([`OpError::SurfaceKind`]).
    pub fn patch(
        &self,
        ops: Vec<Op>,
        surface: Option<Surface>,
    ) -> Result<(Mounted, crate::ServerMessage), OpError> {
        if let Some(new) = &surface
            && std::mem::discriminant(new) != std::mem::discriminant(&self.surface)
        {
            return Err(OpError::SurfaceKind);
        }
        let mut tree = self.tree.clone();
        for op in &ops {
            apply(&mut tree, op)?;
        }
        let next = Mounted {
            view: self.view.clone(),
            window: self.window,
            surface: surface.clone().unwrap_or_else(|| self.surface.clone()),
            rev: self.rev + 1,
            tree,
        };
        let patch = crate::ServerMessage::ViewPatch {
            view: self.view.clone(),
            rev: next.rev,
            ops,
            surface,
        };
        Ok((next, patch))
    }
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

    /// How deep this node's JSON nests, counting from 1: its props and
    /// children with it (as [`nesting`] counts the encoded node).
    pub fn nesting(&self) -> usize {
        fn value(v: &Value) -> usize {
            match v {
                Value::Array(items) => 1 + items.iter().map(value).max().unwrap_or(0),
                Value::Object(fields) => 1 + fields.values().map(value).max().unwrap_or(0),
                _ => 0,
            }
        }
        let props = 1 + self.p.values().map(value).max().unwrap_or(0);
        let children = match self.c.iter().map(Node::nesting).max() {
            Some(deepest) => 1 + deepest,
            None => 0,
        };
        1 + props.max(children)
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
    /// `composer.right` or `winbar`. Segments are drawn by `order`, low
    /// first; equal ones by plugin name, then by the rest of the view id
    /// (`<plugin>/<name>#w<window>`, as `git/branch#w3`): see
    /// [`segment_key`]. A narrow bar drops the highest `order` first. A
    /// plugin's `Order` is a number: the server rounds it to the nearest
    /// whole number (a half away from zero) and clamps it to `i32`.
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
        /// The keys the plugin handles itself (its `Keys`), Esc never
        /// among them: one of these goes to the plugin as a `key` event
        /// with no node before any node takes it.
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(test, ts(as = "Option<Vec<String>>", optional))]
        keys: Vec<String>,
    },
    /// The whole window; Esc pops it. `keys` as a float's.
    Screen {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        title: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        #[cfg_attr(test, ts(as = "Option<Vec<String>>", optional))]
        keys: Vec<String>,
    },
    /// A surface this build does not know (from a newer server). Never sent.
    #[serde(other)]
    #[cfg_attr(test, ts(skip))]
    Other,
}

/// What segments in a bar are drawn by, lowest first: `order`, then the
/// plugin name (view id `view` up to its first `/`), then the rest of the
/// id. Not the whole id: a name may hold `-` or `.`, which sort before
/// `/`, so `git-lens/x` would come before `git/branch`.
pub fn segment_key(order: i32, view: &str) -> (i32, &str, &str) {
    let (plugin, rest) = view.split_once('/').unwrap_or((view, ""));
    (order, plugin, rest)
}

fn yes() -> bool {
    true
}

/// What the user did to a node (`view.event`).
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ViewEventKind"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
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
    #[cfg_attr(test, ts(skip))]
    Other,
}

impl<'de> Deserialize<'de> for EventKind {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        by_name(d, |name| match name {
            "activate" => EventKind::Activate,
            "select" => EventKind::Select,
            "toggle" => EventKind::Toggle,
            "submit" => EventKind::Submit,
            "change" => EventKind::Change,
            "key" => EventKind::Key,
            _ => EventKind::Other,
        })
    }
}

/// How many colours a client draws. One without colour draws by role
/// (`accent` bold, `t3` dim).
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(rename = "ViewColor"))]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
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
    #[serde(rename = "other")]
    #[cfg_attr(test, ts(skip))]
    Other,
}

impl<'de> Deserialize<'de> for Color {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        by_name(d, |name| match name {
            "none" => Color::None,
            "16" => Color::Ansi16,
            "256" => Color::Ansi256,
            "truecolor" => Color::Truecolor,
            _ => Color::Other,
        })
    }
}

/// Reads an enum of names from a string, an unknown name as `of` says.
/// Only a string: serde's derive would also read `{"name": null}`, which
/// clients (and the TUI's mock server) refuse.
fn by_name<'de, D: Deserializer<'de>, T>(d: D, of: fn(&str) -> T) -> Result<T, D::Error> {
    Ok(of(&String::deserialize(d)?))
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
                focus: true,
                keys: Vec::new(),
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
    fn an_event_or_color_is_only_ever_a_string() {
        for wire in [
            json!({"truecolor": null}),
            json!({"x": null}),
            json!(256),
            json!(null),
        ] {
            assert!(
                serde_json::from_value::<Color>(wire.clone()).is_err(),
                "{wire}"
            );
            assert!(
                serde_json::from_value::<EventKind>(wire.clone()).is_err(),
                "{wire}"
            );
        }
        let caps = json!({"components":["Text"],"color":{"truecolor":null}});
        assert!(serde_json::from_value::<ViewCaps>(caps).is_err());
    }

    fn key(target: EventTarget<'_>) -> Option<String> {
        match target {
            EventTarget::Node(n) => n.k.clone(),
            _ => None,
        }
    }

    fn list() -> Node {
        Node::new("List")
            .child(Node::new("Text").key("a"))
            .child(Node::new("Text").key("b"))
    }

    #[test]
    fn an_event_sent_before_a_reorder_is_stale() {
        // At rev 1 the user activates `a`, the first child.
        let mut tree = list();
        assert_eq!(
            key(event_target(&tree, 1, &[], &[0], 1)).as_deref(),
            Some("a")
        );
        // Before the event arrives, the server moves `b` first (rev 2).
        let reorder = Op::Move {
            path: vec![],
            from: 1,
            to: 0,
        };
        apply(&mut tree, &reorder).unwrap();
        let patches = [(2, vec![reorder])];
        // The event still says [0] at rev 1: that is `b` now, so it is
        // stale rather than sent to the wrong node.
        assert_eq!(
            event_target(&tree, 2, &patches, &[0], 1),
            EventTarget::Stale
        );
        // One sent at rev 2 names the node the user saw.
        assert_eq!(
            key(event_target(&tree, 2, &patches, &[1], 2)).as_deref(),
            Some("a")
        );
        // An event from a rev not yet made is stale, as is one older than
        // the patches kept.
        assert_eq!(
            event_target(&tree, 2, &patches, &[1], 3),
            EventTarget::Stale
        );
        assert_eq!(event_target(&tree, 2, &[], &[1], 1), EventTarget::Stale);
        // A path with no node, at the latest rev, is not stale: it is wrong.
        assert_eq!(
            event_target(&tree, 2, &patches, &[5], 2),
            EventTarget::Missing
        );
    }

    #[test]
    fn a_new_title_leaves_events_fresh() {
        let float = |title: &str| Surface::Float {
            anchor: None,
            width: None,
            height: None,
            title: Some(title.into()),
            right: None,
            footer: None,
            focus: true,
            keys: Vec::new(),
        };
        let view = Mounted {
            view: "git/log#w1".into(),
            window: 1,
            surface: float("Log"),
            rev: 1,
            tree: list(),
        };
        // The title changes (rev 2) before an event sent at rev 1 arrives.
        let (next, patch) = view.patch(vec![], Some(float("Log (2)"))).unwrap();
        assert_eq!(next.rev, 2);
        assert_eq!(next.surface, float("Log (2)"));
        assert_eq!(next.tree, view.tree);
        let crate::ServerMessage::ViewPatch {
            rev, ops, surface, ..
        } = patch
        else {
            panic!("not a patch: {patch:?}");
        };
        assert_eq!((rev, surface), (2, Some(float("Log (2)"))));
        let patches = [(rev, ops)];
        assert_eq!(
            key(event_target(&next.tree, next.rev, &patches, &[0], 1)).as_deref(),
            Some("a")
        );
        // A patch with no new surface keeps the old one; one whose op does
        // not fit makes nothing.
        let (same, _) = next.patch(vec![], None).unwrap();
        assert_eq!(same.surface, next.surface);
        assert!(next.patch(vec![Op::Remove { path: vec![] }], None).is_err());
    }

    #[test]
    fn a_patch_cannot_change_the_surface_kind() {
        let view = Mounted {
            view: "git/branch#w1".into(),
            window: 1,
            surface: Surface::Segment {
                bar: "status".into(),
                order: 1,
            },
            rev: 1,
            tree: list(),
        };
        let float = Surface::Float {
            anchor: None,
            width: None,
            height: None,
            title: None,
            right: None,
            footer: None,
            focus: true,
            keys: Vec::new(),
        };
        assert_eq!(
            view.patch(vec![], Some(float)).unwrap_err(),
            OpError::SurfaceKind
        );
        let moved = Surface::Segment {
            bar: "top".into(),
            order: 2,
        };
        let (next, _) = view.patch(vec![], Some(moved.clone())).unwrap();
        assert_eq!(next.surface, moved);
    }

    #[test]
    fn segments_tie_by_plugin_name() {
        let mut ids = ["git-lens/x#w1", "git/branch#w1", "a/z#w1", "git/a#w1"];
        ids.sort_by(|a, b| segment_key(0, a).cmp(&segment_key(0, b)));
        assert_eq!(
            ids,
            ["a/z#w1", "git/a#w1", "git/branch#w1", "git-lens/x#w1"]
        );
        assert!(segment_key(-1, "z/z#w1") < segment_key(0, "a/a#w1"));
    }

    #[test]
    fn a_set_does_not_make_an_event_stale() {
        // A field at [1]: the user types `a`, then `ab`, both at rev 1.
        // The server echoes `a` (rev 2) before `ab` arrives.
        let mut tree = list();
        let echo = |rev: u64, text: &str| {
            (
                rev,
                vec![Op::Set {
                    path: vec![1],
                    props: [("value".to_string(), json!(text))].into(),
                }],
            )
        };
        let mut patches = vec![echo(2, "a")];
        apply(&mut tree, &patches[0].1[0]).unwrap();
        assert_eq!(
            key(event_target(&tree, 2, &patches, &[1], 1)).as_deref(),
            Some("b")
        );
        // So `ab` counts, and its echo (rev 3) does not drop a third edit
        // sent at rev 1 or 2 either: last writer wins.
        patches.push(echo(3, "ab"));
        apply(&mut tree, &patches[1].1[0]).unwrap();
        for sent in [1, 2, 3] {
            assert_eq!(
                key(event_target(&tree, 3, &patches, &[1], sent)).as_deref(),
                Some("b")
            );
        }
    }

    #[test]
    fn an_event_result_says_stale_only_when_it_is() {
        let fresh = EventResult::default();
        assert_eq!(serde_json::to_value(fresh).unwrap(), json!({}));
        let stale = EventResult { stale: true };
        assert_eq!(serde_json::to_value(stale).unwrap(), json!({"stale": true}));
        let read: EventResult = serde_json::from_value(json!({})).unwrap();
        assert_eq!(read, fresh);
    }

    #[test]
    fn only_ops_on_the_path_make_an_event_stale() {
        let set = Op::Set {
            path: vec![0],
            props: BTreeMap::new(),
        };
        assert!(!set.moves(&[0]));
        let insert = |path: Vec<u32>, index| Op::Insert {
            path,
            index,
            node: Node::new("Text"),
        };
        // Inserting at or before a step shifts it; after it, or under a
        // sibling, does not.
        assert!(insert(vec![], 1).moves(&[1, 0]));
        assert!(insert(vec![], 0).moves(&[1, 0]));
        assert!(!insert(vec![], 2).moves(&[1, 0]));
        assert!(!insert(vec![0], 0).moves(&[1, 0]));
        assert!(insert(vec![1], 0).moves(&[1, 0]));
        // Inserting under the node itself names no other node.
        assert!(!insert(vec![1, 0], 0).moves(&[1, 0]));
        let remove = |path: Vec<u32>| Op::Remove { path };
        assert!(remove(vec![1]).moves(&[1, 0]));
        assert!(remove(vec![0]).moves(&[1, 0]));
        assert!(!remove(vec![2]).moves(&[1, 0]));
        assert!(!remove(vec![1, 0, 3]).moves(&[1, 0]));
        let mv = |from, to| Op::Move {
            path: vec![],
            from,
            to,
        };
        assert!(mv(0, 2).moves(&[1]));
        assert!(mv(3, 1).moves(&[1]));
        assert!(!mv(2, 3).moves(&[1]));
        // A move to where it is changes nothing.
        assert!(!mv(1, 1).moves(&[1]));
        assert!(!mv(0, 0).moves(&[0, 2]));
        let replace = |path: Vec<u32>| Op::Replace {
            path,
            node: Node::new("Text"),
        };
        assert!(replace(vec![]).moves(&[1]));
        assert!(replace(vec![1]).moves(&[1, 0]));
        assert!(!replace(vec![0]).moves(&[1, 0]));
        assert!(!replace(vec![1, 0, 0]).moves(&[1, 0]));
    }

    /// A `view.mount` line of a tree `levels` deep, as the server writes it.
    fn mount_line(levels: usize) -> String {
        let tree = (1..levels).fold(Node::new("Text"), |inner, _| {
            Node::new("Column").child(inner)
        });
        crate::framing::encode(&crate::ServerMessage::ViewMount {
            view: "v".into(),
            window: 1,
            surface: Surface::Screen {
                title: None,
                keys: Vec::new(),
            },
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
    fn a_node_nests_as_its_json_does() {
        let trees = [
            Node::new("Text"),
            Node::new("Text").prop("text", json!("hi")),
            Node::new("Row").prop("style", json!({"fg":[1,{"a":[]}]})),
            Node::new("Column")
                .child(Node::new("Text"))
                .child(Node::new("Row").child(Node::new("Text").prop("x", json!([[]])))),
        ];
        for tree in trees {
            let json = serde_json::to_string(&tree).unwrap();
            assert_eq!(tree.nesting(), nesting(&json), "{json}");
        }
    }

    #[test]
    fn a_tree_that_mounts_fits_every_op() {
        // The deepest tree that mounts, its props as deep as they may be.
        let leaf = (0..MAX_TREE_NESTING - 2).fold(json!(1), |inner, _| json!([inner]));
        let tree = Node::new("Text").prop("deep", leaf);
        assert_eq!(tree.nesting(), MAX_TREE_NESTING);
        use crate::framing::encode;
        let mount = crate::ServerMessage::ViewMount {
            view: "v".into(),
            window: 1,
            surface: Surface::Screen {
                title: None,
                keys: Vec::new(),
            },
            rev: 1,
            tree: tree.clone(),
        };
        let patch = |op: Op| crate::ServerMessage::ViewPatch {
            view: "v".into(),
            rev: 2,
            ops: vec![op],
            surface: None,
        };
        let lines = [
            encode(&mount),
            encode(&patch(Op::Replace {
                path: vec![],
                node: tree.clone(),
            })),
            encode(&patch(Op::Insert {
                path: vec![0, 1],
                index: 0,
                node: tree.clone(),
            })),
            encode(&patch(Op::Set {
                path: vec![],
                props: tree.p.clone(),
            })),
        ];
        for line in lines {
            assert!(nesting(&line) <= MAX_NESTING, "{line}");
            assert!(serde_json::from_str::<crate::ServerMessage>(&line).is_ok());
        }
    }

    #[test]
    fn nesting_counts_brackets_outside_strings() {
        assert_eq!(nesting("1"), 0);
        assert_eq!(nesting(r#"{"a":[{"b":[]}]}"#), 4);
        assert_eq!(nesting(r#"{"a":"[[[{{{\"]]"}"#), 1);
    }
}
