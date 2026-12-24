//! What may be done to the plugins' floats in this window (`view.event`):
//! any of them may be closed, and in the models plugin's list a model and
//! an effort may be chosen. Nothing else: a float can hold anything a
//! plugin can do.
//!
//! `/mode` draws its list in the same float, under the same id: only the
//! title and the ids tell the two apart, and choosing there can turn
//! approvals off. So the gate keeps the float as the server has it, from
//! the server's own messages, and what it cannot follow it no longer knows.
//!
//! The server does not look at the `rev` of a key, so an `enter` may meet
//! a list newer than the one checked here. That is why only `select` and
//! `enter` pass, and not the digits the plugin takes too: an `enter`
//! chooses what is selected, in a new list what is set already, and an id
//! of one list that the other does not have chooses nothing.

use h7_protocol::view::{EventKind, MAX_MOUNT_BYTES, Node, Op, Surface, apply};
use serde::Deserialize;
use serde_json::Value;

use super::settings::is_mode;
use super::{Refusal, Ruling};

/// The most floats kept: one more and the oldest is no longer known.
const MAX_FLOATS: usize = 32;

/// The titles of the lists `/model` opens. `/mode`'s says "permission mode".
const TITLES: [&str; 2] = ["model", "effort"];

/// Where the list is in the float: under its title.
const LIST: [u32; 1] = [1];

/// The plugins' floats in this window, the oldest first.
#[derive(Default)]
pub(super) struct Floats(Vec<Float>);

struct Float {
    view: String,
    /// Kept for the models plugin's float only, and only while every
    /// patch fitted.
    drawn: Option<Drawn>,
}

struct Drawn {
    rev: u64,
    tree: Node,
}

/// A `view.event`, without the view.
pub(super) struct Event<'a> {
    pub(super) node: &'a [u32],
    pub(super) kind: EventKind,
    pub(super) value: Option<&'a Value>,
}

/// Whether `view` is `models/pick#w<window>#float`.
fn is_models(view: &str) -> bool {
    view.strip_prefix("models/pick#w")
        .and_then(|rest| rest.strip_suffix("#float"))
        .is_some_and(|window| !window.is_empty() && window.bytes().all(|b| b.is_ascii_digit()))
}

impl Floats {
    pub(super) fn heard(&mut self, message: &Value) {
        let Some(view) = message["view"].as_str() else {
            return;
        };
        match message["type"].as_str() {
            Some("view.mount") => {
                self.0.retain(|float| float.view != view);
                if message["surface"]["kind"] != "float" {
                    return;
                }
                if self.0.len() >= MAX_FLOATS {
                    self.0.remove(0);
                }
                self.0.push(Float {
                    view: view.into(),
                    drawn: is_models(view).then(|| Drawn::mounted(message)).flatten(),
                });
            }
            Some("view.patch") => {
                if let Some(float) = self.0.iter_mut().find(|float| float.view == view) {
                    float.drawn = (float.drawn.take()).and_then(|drawn| drawn.patched(message));
                }
            }
            Some("view.unmount") => self.0.retain(|float| float.view != view),
            _ => {}
        }
    }

    pub(super) fn event(&self, view: &str, event: &Event<'_>) -> Ruling {
        let Some(float) = self.0.iter().find(|float| float.view == view) else {
            return no("the app has no such float");
        };
        let value = event.value.and_then(Value::as_str);
        // Closing changes nothing, whatever the float is.
        if event.kind == EventKind::Key && event.node.is_empty() && value == Some("esc") {
            return Ok(None);
        }
        let Some(ids) = float.drawn.as_ref().and_then(|drawn| choices(&drawn.tree)) else {
            return no("the app may only close this float");
        };
        match (event.kind, event.node, value) {
            (EventKind::Select, node, Some(id)) if node == LIST && ids.contains(&id) => Ok(None),
            (EventKind::Key, [], Some("enter")) => Ok(None),
            _ => no("the app may only choose a model or an effort here"),
        }
    }
}

impl Drawn {
    fn mounted(message: &Value) -> Option<Drawn> {
        Drawn {
            rev: message["rev"].as_u64()?,
            tree: Node::deserialize(&message["tree"]).ok()?,
        }
        .small()
    }

    /// It after a `view.patch`; none if one was missed or does not fit.
    fn patched(mut self, message: &Value) -> Option<Drawn> {
        let rev = message["rev"].as_u64()?;
        if rev != self.rev.checked_add(1)? {
            return None;
        }
        match message.get("surface") {
            None | Some(Value::Null) => {}
            Some(surface) => {
                let Surface::Float { .. } = Surface::deserialize(surface).ok()? else {
                    return None;
                };
            }
        }
        for op in Vec::<Op>::deserialize(&message["ops"]).ok()? {
            apply(&mut self.tree, &op).ok()?;
        }
        self.rev = rev;
        self.small()
    }

    /// It, unless patches made it larger than the server would mount.
    fn small(self) -> Option<Drawn> {
        let bytes = serde_json::to_vec(&self.tree).ok()?.len();
        (bytes <= MAX_MOUNT_BYTES).then_some(self)
    }
}

/// What can be chosen in `tree`, if it is the list of models or of
/// efforts, just as the plugin draws them: a title and a list under it.
fn choices(tree: &Node) -> Option<Vec<&str>> {
    let [title, list] = tree.c.as_slice() else {
        return None;
    };
    let named = title.t == "Text"
        && (title.p.get("text").and_then(Value::as_str)).is_some_and(|text| TITLES.contains(&text));
    if tree.t != "Column" || !named || list.t != "List" {
        return None;
    }
    let items = list.p.get("items")?.as_array()?;
    let ids: Option<Vec<&str>> = items.iter().map(|item| item["id"].as_str()).collect();
    // A list of modes under a model's title is no list of models.
    ids.filter(|ids| !ids.iter().any(|id| is_mode(id)))
}

fn no(why: &str) -> Ruling {
    Err(Refusal::forbidden(why))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    const VIEW: &str = "models/pick#w3#float";

    fn list(title: &str, ids: &[&str]) -> Value {
        let items: Vec<Value> = ids.iter().map(|id| json!({ "id": id })).collect();
        let rows: Vec<Value> = (ids.iter())
            .map(|id| json!({"t":"Row","p":{"gap":1},"c":[{"t":"Text","p":{"text":id}}]}))
            .collect();
        json!({"t":"Column","p":{},"c":[
            {"t":"Text","p":{"text":title,"color":"t2"}},
            {"t":"List","p":{"items":items,"selected":ids.first()},"c":rows}]})
    }

    fn mount(view: &str, tree: &Value) -> Value {
        json!({"type":"view.mount","view":view,"window":3,"rev":1,
               "surface":{"kind":"float","focus":true},"tree":tree})
    }

    fn patch(rev: u64, ops: &Value) -> Value {
        json!({"type":"view.patch","view":VIEW,"rev":rev,"ops":ops})
    }

    fn retitled(rev: u64, title: &str) -> Value {
        patch(
            rev,
            &json!([{"op":"set","path":[0],"props":{"text":title}}]),
        )
    }

    fn with(messages: &[Value]) -> Floats {
        let mut floats = Floats::default();
        for message in messages {
            floats.heard(message);
        }
        floats
    }

    fn models() -> Value {
        mount(VIEW, &list("model", &["default", "opus", "sonnet[1m]"]))
    }

    fn may(floats: &Floats, view: &str, node: &[u32], kind: EventKind, value: &Value) -> bool {
        let value = Some(value);
        match floats.event(view, &Event { node, kind, value }) {
            Ok(None) => true,
            Err(Refusal { why, .. }) => {
                assert!(!why.is_empty());
                false
            }
            Ok(Some(question)) => panic!("{question:?}"),
        }
    }

    fn selects(floats: &Floats, id: &str) -> bool {
        may(floats, VIEW, &LIST, EventKind::Select, &json!(id))
    }

    fn key(floats: &Floats, view: &str, key: &str) -> bool {
        may(floats, view, &[], EventKind::Key, &json!(key))
    }

    /// Neither a choice nor an enter, but it can be closed.
    fn only_closes(floats: &Floats) -> bool {
        !selects(floats, "default")
            && !selects(floats, "opus")
            && !key(floats, VIEW, "enter")
            && key(floats, VIEW, "esc")
    }

    #[test]
    fn a_model_and_an_effort_are_chosen_from_what_is_listed() {
        let mut floats = with(&[models()]);
        assert!(selects(&floats, "opus"));
        assert!(selects(&floats, "sonnet[1m]"));
        assert!(key(&floats, VIEW, "enter"));
        assert!(!selects(&floats, "haiku"));
        assert!(!selects(&floats, "Opus"));
        // The effort's list: another mount of the same float.
        let efforts = ["default", "low", "medium", "high", "xhigh", "max"];
        floats.heard(&json!({"type":"view.unmount","view":VIEW}));
        floats.heard(&mount(VIEW, &list("effort", &efforts)));
        assert!(selects(&floats, "high"));
        assert!(!selects(&floats, "opus"));
        assert!(key(&floats, VIEW, "enter"));
        // The server's echo of a selection.
        let echo = json!([{"op":"set","path":[1],"props":{"selected":"high"}}]);
        floats.heard(&patch(2, &echo));
        assert!(selects(&floats, "max"));
    }

    #[test]
    fn nothing_else_goes_to_the_list() {
        let floats = with(&[models()]);
        for (node, kind, value) in [
            // The digits choose by place, in whatever list is there then.
            (&[][..], EventKind::Key, json!("1")),
            (&[], EventKind::Key, json!("9")),
            (&[], EventKind::Key, json!("ctrl+c")),
            (&[], EventKind::Key, json!(null)),
            (&[], EventKind::Key, json!(["enter"])),
            (&LIST, EventKind::Key, json!("enter")),
            (&LIST, EventKind::Key, json!("esc")),
            (&LIST, EventKind::Activate, json!("opus")),
            (&LIST, EventKind::Select, json!(1)),
            (&LIST, EventKind::Select, json!({"id":"opus"})),
            (&[], EventKind::Select, json!("opus")),
            (&[1, 1], EventKind::Select, json!("opus")),
            (&[0], EventKind::Select, json!("opus")),
            (&LIST, EventKind::Toggle, json!("opus")),
            (&LIST, EventKind::Change, json!("opus")),
            (&[], EventKind::Submit, json!("enter")),
            (&[], EventKind::Other, json!("esc")),
        ] {
            assert!(!may(&floats, VIEW, node, kind, &value), "{kind:?} {value}");
        }
        let event = |kind| Event {
            node: &[],
            kind,
            value: None,
        };
        assert!(floats.event(VIEW, &event(EventKind::Key)).is_err());
        assert!(floats.event(VIEW, &event(EventKind::Activate)).is_err());
    }

    #[test]
    fn the_list_of_modes_is_refused_however_it_comes() {
        let modes = ["default", "acceptEdits", "plan", "bypassPermissions"];
        // As `/mode` mounts it, in place of the models' or not.
        let mode = mount(VIEW, &list("permission mode", &modes));
        assert!(only_closes(&with(std::slice::from_ref(&mode))));
        assert!(only_closes(&with(&[models(), mode])));
        // The title changes between two requests, and back.
        let mut floats = with(&[models()]);
        assert!(key(&floats, VIEW, "enter"));
        floats.heard(&retitled(2, "permission mode"));
        assert!(only_closes(&floats));
        floats.heard(&retitled(3, "model"));
        assert!(key(&floats, VIEW, "enter"));
        // The whole tree changes.
        let root = json!([{"op":"replace","path":[],"node":list("permission mode", &modes)}]);
        floats.heard(&patch(4, &root));
        assert!(only_closes(&floats));
        // The title says model, but the ids are modes, however written.
        for id in [
            "bypassPermissions",
            "BYPASSPERMISSIONS",
            "acceptEdits",
            "plan",
            "auto",
            "dontAsk",
        ] {
            let mixed = list("model", &["default", "opus", id]);
            assert!(only_closes(&with(&[mount(VIEW, &mixed)])), "{id}");
            let mut floats = with(&[models()]);
            let items = json!([{"id":"default"},{"id":"opus"},{"id":id}]);
            let ops = json!([{"op":"set","path":[1],"props":{"items":items}}]);
            floats.heard(&patch(2, &ops));
            assert!(only_closes(&floats), "{id}");
        }
    }

    #[test]
    fn a_float_drawn_otherwise_is_not_the_list() {
        let good = list("model", &["default", "opus"]);
        let changed = |path: &str, value: Value| {
            let mut tree = good.clone();
            *tree.pointer_mut(path).unwrap() = value;
            tree
        };
        let mut longer = good.clone();
        (longer["c"].as_array_mut().unwrap()).push(json!({"t":"Text","p":{"text":"x"}}));
        for tree in [
            changed("/t", json!("Row")),
            changed("/c/0/t", json!("Badge")),
            changed("/c/0/p/text", json!("Model")),
            changed("/c/0/p/text", json!("model ")),
            changed("/c/0/p/text", json!(null)),
            changed("/c/1/t", json!("Table")),
            changed("/c/1/p/items", json!("opus")),
            changed("/c/1/p/items/0", json!("default")),
            changed("/c/1/p/items/0/id", json!(1)),
            changed("/c", json!([])),
            longer,
            json!("model"),
        ] {
            assert!(only_closes(&with(&[mount(VIEW, &tree)])), "{tree}");
        }
    }

    #[test]
    fn another_plugin_s_float_is_only_closed_and_no_other_view_takes_anything() {
        let tree = list("model", &["default", "opus"]);
        for view in [
            "models/pick#w3",
            "models/pick#w#float",
            "models/pick#wx#float",
            "models/pick#w3#float#float",
            "models/pick2#w3#float",
            "other-models/pick#w3#float",
            "worktrees/list#w3#float",
        ] {
            let floats = with(&[mount(view, &tree)]);
            assert!(key(&floats, view, "esc"), "{view}");
            assert!(!key(&floats, view, "enter"), "{view}");
            let id = json!("opus");
            assert!(!may(&floats, view, &LIST, EventKind::Select, &id));
            assert!(!key(&floats, VIEW, "esc"), "{view}");
        }
        for kind in ["segment", "screen", "split", "row"] {
            let mut other = mount(VIEW, &tree);
            other["surface"]["kind"] = json!(kind);
            let floats = with(&[models(), other]);
            assert!(!key(&floats, VIEW, "esc"), "{kind}");
        }
    }

    #[test]
    fn what_cannot_be_followed_is_only_closed_until_it_is_mounted_again() {
        let surface = |kind: &str| {
            let mut patch = patch(2, &json!([]));
            patch["surface"] = json!({"kind":kind,"focus":true,"bar":"top","order":0});
            patch
        };
        for lost in [
            patch(1, &json!([])),
            patch(3, &json!([])),
            patch(2, &json!([{"op":"remove","path":[7]}])),
            patch(2, &json!([{"op":"turn","path":[]}])),
            patch(2, &json!(null)),
            surface("segment"),
            surface("no-such"),
        ] {
            let mut floats = with(&[models(), lost.clone()]);
            assert!(only_closes(&floats), "{lost}");
            // A later patch that would follow does not bring it back.
            floats.heard(&retitled(3, "model"));
            assert!(only_closes(&floats), "{lost}");
            floats.heard(&models());
            assert!(selects(&floats, "opus"), "{lost}");
        }
        let floats = with(&[models(), surface("float")]);
        assert!(selects(&floats, "opus"));
        let gone = with(&[models(), json!({"type":"view.unmount","view":VIEW})]);
        assert!(!key(&gone, VIEW, "esc"));
    }

    #[test]
    fn what_is_kept_is_bounded() {
        let long = "x".repeat(MAX_MOUNT_BYTES);
        let tree = list("model", &["default", "opus", &long]);
        assert!(only_closes(&with(&[mount(VIEW, &tree)])));
        let grown = json!([{"op":"set","path":[1],"props":{"empty":long}}]);
        assert!(only_closes(&with(&[models(), patch(2, &grown)])));

        let mut floats = with(&[models()]);
        let tree = json!({"t":"Text","p":{}});
        for n in 1..MAX_FLOATS {
            floats.heard(&mount(&format!("p/f{n}#w3#float"), &tree));
        }
        assert!(selects(&floats, "opus"));
        floats.heard(&mount("p/one-more#w3#float", &tree));
        assert!(!key(&floats, VIEW, "esc"));
        assert_eq!(floats.0.len(), MAX_FLOATS);
        // The next `/model` mounts it anew.
        floats.heard(&models());
        assert!(selects(&floats, "opus"));
    }
}
