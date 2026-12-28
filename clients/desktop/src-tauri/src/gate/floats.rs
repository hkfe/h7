//! What may be done to the plugins' views in this window (`view.event`):
//! any float, split or screen may be closed, and in those of H7's own
//! plugins named in [`rule_of`] what that table says. Nothing else: a view
//! can hold anything a plugin can do. A view of a plugin of the user's own
//! takes what its nodes and keys are for, once the user said yes to that
//! plugin ([`super::plugins`]).
//!
//! A view is known by its id and by what is drawn in it, so the gate keeps
//! its tree as the server has it, from the server's own messages, and what
//! it cannot follow it no longer knows: that view can only be closed.
//! `/mode` for one draws its list in the float of `/model`, under the same
//! id: only the title and the ids tell the two apart, and choosing there
//! can turn approvals off.
//!
//! The server does not look at the `rev` of a key, so an `enter` may meet
//! a list newer than the one checked here. That is why no digits pass,
//! which choose by place. In the lists of models an `enter` chooses what is
//! selected, in a new list what is set already, and an id of one list that
//! the other does not have chooses nothing. In the list of agents it lasts:
//! there it asks, and the yes is for one agent and one thread.
//!
//! A plugin of the user's own may have the name of one of H7's, and
//! nothing in the server's messages tells them apart. It then gets the few
//! events below, as it would from the terminal.

use std::collections::VecDeque;
use std::mem::discriminant;

use h7_protocol::view::{EventKind, MAX_MOUNT_BYTES, Node, Op, Surface, apply};
use serde::Deserialize;
use serde_json::Value;

use super::plugins::is_h7s;
use super::settings::is_mode;
use super::text::{FOLDER, quoted};
use super::threads::Threads;
use super::{Asked, Refusal, Ruling};
use crate::dialogs::Question;

/// The most views kept: one more and the oldest is no longer known.
const MAX_FLOATS: usize = 32;

/// The most rows' marks kept: the plugin itself keeps 500.
const MAX_MARKS: usize = 1024;

/// The titles of the lists `/model` opens. `/mode`'s says "permission mode".
const TITLES: [&str; 2] = ["model", "effort"];

/// Where the list of models, and that of agents, is in its float: under
/// its title.
const LIST: [u32; 1] = [1];

/// The longest name typed for a chat, as after `/rename`.
const MAX_NAME: usize = 1024;

/// The keys of `/plugins` that show something else, whatever its tab. Those
/// that install, update, remove or reload plugins or turn them on are the
/// terminal window's: `i`, `u`, `U`, `x`, `r` and `d`. So are `s` and, on a
/// plugin's page, `enter`: they change settings and keys. While the filter
/// is open the plugin takes each letter for that.
const LIST_KEYS: [&str; 18] = [
    "tab",
    "shift+tab",
    "1",
    "2",
    "3",
    "4",
    "5",
    "/",
    "enter",
    "backspace",
    "l",
    "c",
    "o",
    "p",
    "e",
    "w",
    "?",
    "q",
];
const PAGE_KEYS: [&str; 4] = ["tab", "l", "c", "q"];

/// The longest text in a field of the user's own plugin.
const MAX_TEXT: usize = 64 * 1024;

/// The plugins' views in this window that take events.
#[derive(Default)]
pub(super) struct Floats {
    /// The floats, splits and screens, the oldest first.
    views: Vec<Float>,
    /// How many were opened so far: the number of the last one.
    opened: u64,
    /// The marks of the approvals plugin, each with its row's thread.
    marks: VecDeque<(String, String)>,
    /// The thread of the last `/backend`, once the server ran it, and the
    /// number up to which a list is an older one's.
    agents_for: Option<(String, u64)>,
}

struct Float {
    view: String,
    /// Its number: another once it was closed and opened again.
    opened: u64,
    rule: Rule,
    /// Kept only if the rule looks at it, and only while every patch fitted.
    drawn: Option<Drawn>,
    chosen: Chosen,
}

/// What may be done in a view.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Rule {
    Models,
    Usage,
    Turns,
    Rename,
    Worktrees,
    Agents,
    /// `/plugins`: its lists.
    Plugins,
    /// A plugin's page in it.
    Plugin,
    /// Files the report. The user said yes to its words in a dialog, which
    /// `/dispatch` needs, so nothing else comes to be asked there.
    Report,
    Reports,
    /// Of a plugin of the user's own.
    Own,
    /// Only closed.
    Close,
}

/// Which agent the server has as chosen in the list of agents.
enum Chosen {
    /// The one drawn as selected.
    Drawn,
    /// This one, whose patch has not come yet.
    Sent(String),
    /// The server took a choice, but maybe for another list.
    Unsure,
}

struct Drawn {
    rev: u64,
    surface: Surface,
    tree: Node,
}

/// A `view.event`, without the view.
pub(super) struct Event<'a> {
    pub(super) node: &'a [u32],
    pub(super) kind: EventKind,
    pub(super) value: Option<&'a Value>,
}

impl<'a> Event<'a> {
    fn text(&self) -> Option<&'a str> {
        self.value.and_then(Value::as_str)
    }

    /// The key it is, of the whole view.
    fn key(&self) -> Option<&'a str> {
        let whole = self.kind == EventKind::Key && self.node.is_empty();
        self.text().filter(|_| whole)
    }

    /// Whether it closes the view.
    pub(super) fn closes(&self) -> bool {
        self.key() == Some("esc")
    }
}

/// `<name>` of `<name>#w<window><end>`, and what follows the window.
fn split_id(view: &str) -> Option<(&str, &str)> {
    let (name, rest) = view.split_once("#w")?;
    let end = rest.find(|c: char| !c.is_ascii_digit())?;
    (end > 0).then(|| (name, &rest[end..]))
}

/// The plugin of view `view`.
fn plugin_of(view: &str) -> Option<&str> {
    Some(split_id(view)?.0.split_once('/')?.0)
}

/// The table of what is known, by id and kind of surface. A screen's id
/// ends as a float's does.
fn rule_of(view: &str, kind: &str) -> Rule {
    let Some((name, "#float")) = split_id(view) else {
        return Rule::Close;
    };
    match (name, kind) {
        ("models/pick", "float") => Rule::Models,
        ("usage/usage", "screen") => Rule::Usage,
        ("usage/turns", "screen") => Rule::Turns,
        ("chats/rename", "float") => Rule::Rename,
        ("worktrees/worktrees", "float") => Rule::Worktrees,
        ("backend/pick", "float") => Rule::Agents,
        ("manager/plugins", "screen") => Rule::Plugins,
        ("manager/plugin", "screen") => Rule::Plugin,
        ("dispatch/confirm", "float") => Rule::Report,
        ("dispatch/status", "float") => Rule::Reports,
        (_, "float" | "screen") if plugin_of(view).is_some_and(|p| !p.is_empty() && !is_h7s(p)) => {
            Rule::Own
        }
        _ => Rule::Close,
    }
}

/// Whether `view` is a mark of the approvals plugin at a tool's row.
fn is_mark(view: &str) -> bool {
    split_id(view).is_some_and(|(name, row)| name == "approvals/matched" && row.starts_with("#d:"))
}

impl Floats {
    /// The number of the view opened last.
    pub(super) fn opened(&self) -> u64 {
        self.opened
    }

    /// The plugin of the user's own that shows `view`.
    pub(super) fn own(&self, view: &str) -> Option<&str> {
        let float = self.views.iter().find(|float| float.view == view)?;
        plugin_of(&float.view).filter(|_| float.rule == Rule::Own)
    }

    /// Learns from a message of the server; `answers` is the request it
    /// answers, if any.
    pub(super) fn heard(&mut self, message: &Value, answers: Option<&Asked>) {
        if let Some(asked) = answers {
            let result = (message["type"] == "ok").then(|| &message["result"]);
            self.answered(asked, result);
        }
        let Some(view) = message["view"].as_str() else {
            return;
        };
        match message["type"].as_str() {
            Some("view.mount") => self.mounted(view, message),
            Some("view.patch") => {
                if let Some(float) = self.views.iter_mut().find(|float| float.view == view) {
                    float.drawn = (float.drawn.take()).and_then(|drawn| drawn.patched(message));
                    float.settle();
                }
            }
            Some("view.unmount") => {
                self.views.retain(|float| float.view != view);
                self.marks.retain(|(mark, _)| mark != view);
            }
            _ => {}
        }
    }

    fn mounted(&mut self, view: &str, message: &Value) {
        self.marks.retain(|(mark, _)| mark != view);
        let before = (self.views.iter().position(|float| float.view == view))
            .map(|at| self.views.remove(at));
        let surface = &message["surface"];
        let kind = surface["kind"].as_str().unwrap_or_default();
        if kind == "decoration" && is_mark(view) {
            if let Some(session) = surface["session_id"].as_str() {
                if self.marks.len() >= MAX_MARKS {
                    self.marks.pop_front();
                }
                self.marks.push_back((view.into(), session.into()));
            }
            return;
        }
        if !matches!(kind, "float" | "split" | "screen") {
            return;
        }
        if self.views.len() >= MAX_FLOATS {
            self.views.remove(0);
        }
        // Not closed before, it is the same one sent again (`view.resync`).
        let (opened, chosen) = match before {
            Some(float) => (float.opened, float.chosen),
            None => {
                self.opened += 1;
                (self.opened, Chosen::Drawn)
            }
        };
        let rule = rule_of(view, kind);
        let mut float = Float {
            view: view.into(),
            opened,
            rule,
            drawn: (rule != Rule::Close)
                .then(|| Drawn::mounted(message))
                .flatten(),
            chosen,
        };
        float.settle();
        self.views.push(float);
    }

    /// `result`: of an `ok`.
    fn answered(&mut self, asked: &Asked, result: Option<&Value>) {
        match asked {
            Asked::Choose { view, opened, id } => {
                let took = result.is_some_and(|result| result["stale"] != true);
                let float = self.views.iter_mut().find(|float| float.view == *view);
                if let Some(float) = float.filter(|_| took) {
                    float.chosen = if float.opened == *opened {
                        Chosen::Sent(id.clone())
                    } else {
                        Chosen::Unsure
                    };
                    float.settle();
                }
            }
            // The server sends no `view.unmount` for it.
            Asked::Close { view, opened } if result.is_some() => {
                (self.views).retain(|float| float.view != *view || float.opened != *opened);
            }
            Asked::Backend { session, opened } => {
                let ran = result.is_some_and(|result| result["handled"] == true);
                self.agents_for = ran.then(|| (session.clone(), *opened));
            }
            _ => {}
        }
    }

    /// What `event` on `view`, which passed, asks for.
    pub(super) fn asked(&self, view: &str, event: &Event<'_>) -> Asked {
        let Some(float) = self.views.iter().find(|float| float.view == view) else {
            return Asked::Other;
        };
        let (view, opened) = (float.view.clone(), float.opened);
        match (event.kind, event.text()) {
            _ if event.key() == Some("esc") => Asked::Close { view, opened },
            (EventKind::Select, Some(id)) if float.rule == Rule::Agents => Asked::Choose {
                view,
                opened,
                id: id.into(),
            },
            _ => Asked::Other,
        }
    }

    /// `choice_waits`: a request without an answer yet may change what is
    /// chosen in `view`, or whose list it is.
    pub(super) fn event(
        &self,
        view: &str,
        event: &Event<'_>,
        threads: &Threads,
        choice_waits: bool,
    ) -> Ruling {
        if let Some((_, session)) = self.marks.iter().find(|(mark, _)| mark == view) {
            threads.mine(session)?;
            // Says which rule asked or refused.
            let press = event.kind == EventKind::Activate && event.node.is_empty();
            return match event.value {
                None | Some(Value::Null) if press => Ok(None),
                _ => no("the app may only press this mark"),
            };
        }
        let Some(float) = self.views.iter().find(|float| float.view == view) else {
            return no("the app has no such float");
        };
        // Closing changes nothing, whatever the view is.
        if event.key() == Some("esc") {
            return Ok(None);
        }
        let Some(drawn) = &float.drawn else {
            return no("the app may only close this float");
        };
        if float.rule == Rule::Models {
            return models(&drawn.tree, event);
        }
        if float.rule == Rule::Own {
            return own(drawn, event);
        }
        if let Some(key) = event.key() {
            let takes = match float.rule {
                Rule::Usage => ["tab", "enter", "r"].contains(&key),
                Rule::Rename | Rule::Agents | Rule::Report => key == "enter",
                Rule::Plugins => LIST_KEYS.contains(&key),
                Rule::Plugin => PAGE_KEYS.contains(&key),
                _ => false,
            };
            if !takes || !drawn.keys().iter().any(|k| k == key) {
                return no("the app may not send this key here");
            }
            return match float.rule {
                Rule::Agents if choice_waits => {
                    no("the last choice has no answer yet: try again in a moment")
                }
                Rule::Agents => self.agent(float, &drawn.tree, threads),
                _ => Ok(None),
            };
        }
        let node = shown(&drawn.tree, event.node);
        // The filter of `/plugins`, done.
        if float.rule == Rule::Plugins && node.is_some_and(|node| ends_form(node, event)) {
            return Ok(None);
        }
        let (Some(node), Some(text)) = (node, event.text()) else {
            return no("the app may not do this here");
        };
        let passes = match (float.rule, event.kind, node.t.as_str()) {
            (Rule::Usage, EventKind::Select, "Tabs") => has(node, "tabs", text),
            (Rule::Usage | Rule::Turns, EventKind::Select, "Table") => has(node, "rows", text),
            (Rule::Worktrees, EventKind::Select | EventKind::Activate, "Table") => {
                event.node.is_empty() && has(node, "rows", text)
            }
            (Rule::Rename, EventKind::Change, "TextField") => {
                event.node.is_empty() && text.len() <= MAX_NAME && !text.contains(char::is_control)
            }
            (Rule::Plugins, EventKind::Select, "Tabs") => has(node, "tabs", text),
            (Rule::Plugins | Rule::Reports, EventKind::Select | EventKind::Activate, "Table")
            | (Rule::Plugin, EventKind::Select, "Table") => has(node, "rows", text),
            (Rule::Plugins, EventKind::Change, "TextField") => {
                text.len() <= MAX_NAME && !text.contains(char::is_control)
            }
            (Rule::Agents, EventKind::Select, _) => {
                event.node == LIST && agents(&drawn.tree).is_some_and(|l| has(l, "items", text))
            }
            _ => false,
        };
        if passes {
            return Ok(None);
        }
        no("the app may not do this here")
    }

    /// Enter in the list of agents: the chosen one takes over the thread
    /// the list was opened in, or gets a new one, as its row says.
    fn agent(&self, float: &Float, tree: &Node, threads: &Threads) -> Ruling {
        let session = match &self.agents_for {
            Some((session, before)) if float.opened > *before => session,
            _ => return no("not known which thread this list is for: open it again"),
        };
        threads.mine(session)?;
        let chosen = match (&float.chosen, agents(tree)) {
            (Chosen::Sent(id), Some(list)) => Some((list, id.as_str())),
            (Chosen::Drawn, Some(list)) => selected(list).map(|id| (list, id)),
            _ => None,
        };
        let Some((list, id)) = chosen.filter(|(list, id)| has(list, "items", id)) else {
            return no("not known which agent is chosen: choose again");
        };
        let at = (list.p.get("items").and_then(Value::as_array))
            .and_then(|items| items.iter().position(|item| item["id"] == id));
        let row = at.and_then(|at| list.c.get(at)).and_then(words);
        let row = row.filter(|row| !row.trim().is_empty());
        let Some(says) = row.map(|row| quoted(&row, FOLDER)).filter(|row| !row.cut) else {
            return no("the choice cannot be shown whole: choose in the terminal window");
        };
        let says = says.text;
        Ok(Some(Question {
            title: "Change the coding agent?".into(),
            text: format!(
                "{}\n\nYou chose this, and the list says what it does:\n{says}\n\n\
                 An agent that takes over works in that folder from your next message, \
                 which also sends its provider the conversation so far. A new thread \
                 leaves this one as it is.",
                threads.shown(session)
            ),
            yes: "Switch".into(),
            about: format!(
                "agent {:?} {} {id:?} {session:?} {says:?}",
                float.view, float.opened
            ),
        }))
    }
}

impl Float {
    /// A choice the tree shows by now is the tree's: it may change there.
    fn settle(&mut self) {
        let Chosen::Sent(id) = &self.chosen else {
            return;
        };
        let list = self.drawn.as_ref().and_then(|drawn| agents(&drawn.tree));
        if list.and_then(selected) == Some(id) {
            self.chosen = Chosen::Drawn;
        }
    }
}

impl Drawn {
    fn mounted(message: &Value) -> Option<Drawn> {
        Drawn {
            rev: message["rev"].as_u64()?,
            surface: Surface::deserialize(&message["surface"]).ok()?,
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
                let surface = Surface::deserialize(surface).ok()?;
                if discriminant(&surface) != discriminant(&self.surface) {
                    return None;
                }
                self.surface = surface;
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

    /// The keys the plugin takes there.
    fn keys(&self) -> &[String] {
        match &self.surface {
            Surface::Float { keys, .. } | Surface::Screen { keys, .. } => keys,
            _ => &[],
        }
    }
}

/// Whether `event` sends the Form `node`, or leaves it by its cancel.
fn ends_form(node: &Node, event: &Event<'_>) -> bool {
    let cancels = || node.p.get("cancel") == Some(&Value::Bool(true));
    node.t == "Form"
        && match event.kind {
            EventKind::Submit => matches!(event.value, None | Some(Value::Null)),
            EventKind::Key => event.text() == Some("esc") && cancels(),
            _ => false,
        }
}

/// What is done in a view of the user's own plugin: a key it takes, or what
/// the node is for, with a value that node could have.
fn own(drawn: &Drawn, event: &Event<'_>) -> Ruling {
    if let Some(key) = event.key() {
        return if drawn.keys().iter().any(|k| k == key) {
            Ok(None)
        } else {
            no("the plugin does not take this key")
        };
    }
    let Some(node) = shown(&drawn.tree, event.node) else {
        return no("the plugin shows nothing there");
    };
    let lists = |prop: &str| event.text().is_some_and(|id| has(node, prop, id));
    let value = event.value.unwrap_or(&Value::Null);
    let passes = match (event.kind, node.t.as_str()) {
        (EventKind::Select | EventKind::Activate, "List" | "Tree") => lists("items"),
        (EventKind::Select | EventKind::Activate, "Table") => lists("rows"),
        (EventKind::Select, "Tabs") => lists("tabs"),
        (EventKind::Toggle, "Tree") => {
            (value.as_object()).is_some_and(|open| open.values().all(Value::is_boolean))
        }
        (EventKind::Toggle, "Toggle") => value.is_boolean(),
        (EventKind::Change, "NumberField") => value.is_number(),
        (EventKind::Change, "Select") => (node.p.get("options").and_then(Value::as_array))
            .is_some_and(|options| {
                options
                    .iter()
                    .any(|o| value.is_string() && o["value"] == *value)
            }),
        (EventKind::Change, "TextField") => event.text().is_some_and(|text| {
            let lines = node.p.get("multiline") == Some(&Value::Bool(true));
            let odd = |c: char| c.is_control() && !(lines && matches!(c, '\n' | '\t'));
            text.len() <= MAX_TEXT && !text.contains(odd)
        }),
        _ => ends_form(node, event),
    };
    if passes {
        return Ok(None);
    }
    no("the plugin's view does not take this")
}

/// What is done in the models plugin's float: a model or an effort chosen.
fn models(tree: &Node, event: &Event<'_>) -> Ruling {
    let Some(ids) = choices(tree) else {
        return no("the app may only close this float");
    };
    match (event.kind, event.node, event.text()) {
        (EventKind::Select, node, Some(id)) if node == LIST && ids.contains(&id) => Ok(None),
        (EventKind::Key, [], Some("enter")) => Ok(None),
        _ => no("the app may only choose a model or an effort here"),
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

/// The list of agents in `tree`, if it is drawn as the backend plugin
/// draws it: under a title.
fn agents(tree: &Node) -> Option<&Node> {
    match tree.c.as_slice() {
        [title, _] if tree.t == "Column" && title.t == "Text" => {}
        _ => return None,
    }
    shown(tree, &LIST).filter(|list| list.t == "List")
}

fn selected(list: &Node) -> Option<&str> {
    list.p.get("selected").and_then(Value::as_str)
}

/// The node at `path`, unless it or one it is in is not shown.
fn shown<'a>(tree: &'a Node, path: &[u32]) -> Option<&'a Node> {
    let seen = |node: &&Node| !matches!(node.p.get("visible"), Some(Value::Bool(false)));
    path.iter().try_fold(Some(tree).filter(seen)?, |node, &i| {
        node.c.get(i as usize).filter(seen)
    })
}

/// Whether `id` is of just one entry in the list `prop` of `node`, and of
/// one that can be chosen.
fn has(node: &Node, prop: &str, id: &str) -> bool {
    let entries = node.p.get(prop).and_then(Value::as_array);
    let mut named = entries.into_iter().flatten().filter(|e| e["id"] == id);
    let heading = |e: &Value| !matches!(e["heading"], Value::Null | Value::Bool(false));
    named.next().is_some_and(|e| !heading(e)) && named.next().is_none()
}

/// What a row of words says; none if it holds anything else.
fn words(node: &Node) -> Option<String> {
    match node.t.as_str() {
        "Text" => Some(node.p.get("text")?.as_str()?.to_owned()),
        "Row" => {
            let parts: Option<Vec<String>> = node.c.iter().map(words).collect();
            parts.map(|parts| parts.join(" "))
        }
        _ => None,
    }
}

fn no(why: &str) -> Ruling {
    Err(Refusal::forbidden(why))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Arc;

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
            floats.heard(message, None);
        }
        floats
    }

    /// The window opened thread `s`, `Fix it` in `/a`.
    fn threads() -> Threads {
        let mut threads = Threads::new(Arc::default());
        let session = json!({"session_id":"s","cwd":"/a","title":"Fix it"});
        let opened = json!({"type":"ok","id":1,"result":{"session":session}});
        threads.heard(&opened, Some(&Asked::Open));
        threads
    }

    fn models() -> Value {
        mount(VIEW, &list("model", &["default", "opus", "sonnet[1m]"]))
    }

    fn may(floats: &Floats, view: &str, node: &[u32], kind: EventKind, value: &Value) -> bool {
        let value = Some(value);
        match floats.event(view, &Event { node, kind, value }, &threads(), false) {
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
        floats.heard(&json!({"type":"view.unmount","view":VIEW}), None);
        floats.heard(&mount(VIEW, &list("effort", &efforts)), None);
        assert!(selects(&floats, "high"));
        assert!(!selects(&floats, "opus"));
        assert!(key(&floats, VIEW, "enter"));
        // The server's echo of a selection.
        let echo = json!([{"op":"set","path":[1],"props":{"selected":"high"}}]);
        floats.heard(&patch(2, &echo), None);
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
        for kind in [EventKind::Key, EventKind::Activate] {
            let ruling = floats.event(VIEW, &event(kind), &threads(), false);
            assert!(ruling.is_err());
        }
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
        floats.heard(&retitled(2, "permission mode"), None);
        assert!(only_closes(&floats));
        floats.heard(&retitled(3, "model"), None);
        assert!(key(&floats, VIEW, "enter"));
        // The whole tree changes.
        let root = json!([{"op":"replace","path":[],"node":list("permission mode", &modes)}]);
        floats.heard(&patch(4, &root), None);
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
            floats.heard(&patch(2, &ops), None);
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
            "worktrees/list#w3#float",
            "dispatch/confirm#w3#float",
            "manager/plugins#w3#float",
        ] {
            let floats = with(&[mount(view, &tree)]);
            assert!(key(&floats, view, "esc"), "{view}");
            assert!(!key(&floats, view, "enter"), "{view}");
            let id = json!("opus");
            assert!(!may(&floats, view, &LIST, EventKind::Select, &id));
            assert!(!key(&floats, VIEW, "esc"), "{view}");
        }
        let of = |kind: &str| {
            let mut other = mount(VIEW, &tree);
            other["surface"] = json!({"kind":kind,"bar":"top","order":0,"side":"left",
                "session_id":"s","row":"r","place":"below"});
            with(&[models(), other])
        };
        for kind in ["segment", "decoration", "row", "no-such"] {
            assert!(!key(&of(kind), VIEW, "esc"), "{kind}");
        }
        // Shown over the page or beside it, by a server that draws them so.
        for kind in ["screen", "split"] {
            assert!(only_closes(&of(kind)), "{kind}");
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
            floats.heard(&retitled(3, "model"), None);
            assert!(only_closes(&floats), "{lost}");
            floats.heard(&models(), None);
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
            floats.heard(&mount(&format!("p/f{n}#w3#float"), &tree), None);
        }
        assert!(selects(&floats, "opus"));
        floats.heard(&mount("p/one-more#w3#float", &tree), None);
        assert!(!key(&floats, VIEW, "esc"));
        assert_eq!(floats.views.len(), MAX_FLOATS);
        // The next `/model` mounts it anew.
        floats.heard(&models(), None);
        assert!(selects(&floats, "opus"));
    }

    /// A view of a plugin, as `kind` and taking `keys`.
    fn view(id: &str, kind: &str, keys: &[&str], tree: &Value) -> Value {
        json!({"type":"view.mount","view":id,"window":3,"rev":1,
               "surface":{"kind":kind,"focus":true,"keys":keys},"tree":tree})
    }

    fn rows(ids: &[&str]) -> Value {
        let rows: Vec<Value> = (ids.iter())
            .map(|id| json!({"id":id,"cells":{"name":id}}))
            .collect();
        json!({"t":"Table","p":{"columns":[{"key":"name"}],"rows":rows}})
    }

    const USAGE: &str = "usage/usage#w3#float";

    fn usage(tree: &Value) -> Value {
        view(USAGE, "screen", &["enter", "r", "tab"], tree)
    }

    fn usage_tree() -> Value {
        json!({"t":"Column","p":{},"c":[
            {"t":"Text","p":{"text":"7 days"}},
            {"t":"Tabs","p":{"tabs":[{"id":"day","title":"Day"},{"id":"thread","title":"Thread"}],
                             "selected":"day"},"c":[rows(&["c1", "c2"])]},
            {"t":"KeyHint","p":{"keys":[["tab","next tab"]]}}]})
    }

    #[test]
    fn the_usage_screen_takes_its_tabs_rows_and_keys() {
        use EventKind::{Activate, Change, Select};
        let floats = with(&[usage(&usage_tree())]);
        let does = |node: &[u32], kind, value: &str| may(&floats, USAGE, node, kind, &json!(value));
        for name in ["tab", "enter", "r", "esc"] {
            assert!(key(&floats, USAGE, name), "{name}");
        }
        for name in ["q", "1", "shift+tab", ""] {
            assert!(!key(&floats, USAGE, name), "{name}");
        }
        assert!(does(&[1], Select, "thread"));
        assert!(does(&[1, 0], Select, "c2"));
        for (node, kind, value) in [
            (&[1][..], Select, "limits"),
            (&[1], Select, "c1"),
            (&[1, 0], Select, "day"),
            (&[1, 0], Activate, "c1"),
            (&[1], Change, "day"),
            (&[], Select, "day"),
            (&[0], Select, "day"),
            (&[9], Select, "day"),
            (&[1, 0, 0], Select, "c1"),
        ] {
            assert!(!does(node, kind, value), "{node:?} {kind:?} {value}");
        }
        // Its other screen has rows and no keys, whatever it says it takes.
        let turns = "usage/turns#w3#float";
        let floats = with(&[view(turns, "screen", &["enter"], &rows(&["t1"]))]);
        assert!(may(&floats, turns, &[], Select, &json!("t1")));
        assert!(!key(&floats, turns, "enter"));
        assert!(key(&floats, turns, "esc"));
    }

    #[test]
    fn a_key_the_view_does_not_take_and_a_view_of_another_kind_get_nothing() {
        let floats = with(&[view(USAGE, "screen", &["tab"], &usage_tree())]);
        assert!(key(&floats, USAGE, "tab"));
        // The server would look for the key among the plugin's own.
        assert!(!key(&floats, USAGE, "r"));
        let floats = with(&[view(USAGE, "float", &["tab"], &usage_tree())]);
        assert!(!key(&floats, USAGE, "tab"));
        assert!(!may(&floats, USAGE, &[1], EventKind::Select, &json!("day")));
        assert!(key(&floats, USAGE, "esc"));
        let trees = "worktrees/worktrees#w3#float";
        let floats = with(&[view(trees, "screen", &[], &rows(&["/a"]))]);
        assert!(!may(&floats, trees, &[], EventKind::Activate, &json!("/a")));
    }

    #[test]
    fn only_what_is_shown_once_and_can_be_chosen_is() {
        let trees = "worktrees/worktrees#w3#float";
        let may_do = |tree: &Value, kind, id: &Value| {
            may(
                &with(&[view(trees, "float", &[], tree)]),
                trees,
                &[],
                kind,
                id,
            )
        };
        for kind in [EventKind::Select, EventKind::Activate] {
            assert!(may_do(&rows(&["/a", "/b"]), kind, &json!("/b")));
            assert!(!may_do(&rows(&["/a", "/b"]), kind, &json!("/c")));
            assert!(!may_do(&rows(&["/a", "/b", "/b"]), kind, &json!("/b")));
            assert!(!may_do(&rows(&["/a"]), kind, &json!(["/a"])));
            assert!(!may_do(&rows(&["/a"]), kind, &json!(null)));
            let mut heading = rows(&["/a", "/b"]);
            heading["p"]["rows"][1]["heading"] = json!(true);
            assert!(!may_do(&heading, kind, &json!("/b")));
            assert!(may_do(&heading, kind, &json!("/a")));
            let mut hidden = rows(&["/a"]);
            hidden["p"]["visible"] = json!(false);
            assert!(!may_do(&hidden, kind, &json!("/a")));
            let inside = json!({"t":"Column","p":{},"c":[rows(&["/a"])]});
            assert!(!may_do(&inside, kind, &json!("/a")));
        }
        // Inside what is not shown.
        let mut tree = usage_tree();
        tree["c"][1]["p"]["visible"] = json!(false);
        let floats = with(&[usage(&tree)]);
        assert!(!may(
            &floats,
            USAGE,
            &[1, 0],
            EventKind::Select,
            &json!("c1")
        ));
        // A patch takes a row away.
        let gone = json!({"type":"view.patch","view":USAGE,"rev":2,
            "ops":[{"op":"replace","path":[1,0],"node":rows(&["c1"])}]});
        let floats = with(&[usage(&usage_tree()), gone]);
        assert!(may(
            &floats,
            USAGE,
            &[1, 0],
            EventKind::Select,
            &json!("c1")
        ));
        assert!(!may(
            &floats,
            USAGE,
            &[1, 0],
            EventKind::Select,
            &json!("c2")
        ));
    }

    #[test]
    fn a_chat_s_name_is_one_short_line() {
        let id = "chats/rename#w3#float";
        let field = json!({"t":"TextField","p":{"label":"Name","value":""}});
        let floats = with(&[view(id, "float", &["enter"], &field)]);
        let types = |value: &Value| may(&floats, id, &[], EventKind::Change, value);
        for name in ["", "Fix the \u{e9}t\u{e9} build", &"x".repeat(MAX_NAME)] {
            assert!(types(&json!(name)), "{name:.40}");
        }
        for name in [
            json!("a\nb"),
            json!("a\u{1b}[0m"),
            json!("x".repeat(MAX_NAME + 1)),
            json!(1),
            json!(null),
        ] {
            assert!(!types(&name), "{name:.40}");
        }
        assert!(key(&floats, id, "enter"));
        assert!(!key(&floats, id, "tab"));
        assert!(!may(&floats, id, &[], EventKind::Submit, &json!("x")));
        // Another root than the field.
        let floats = with(&[view(id, "float", &["enter"], &rows(&["x"]))]);
        assert!(!may(&floats, id, &[], EventKind::Change, &json!("x")));
    }

    #[test]
    fn a_mark_is_pressed_only_on_a_thread_of_this_window() {
        let id = |row: &str| format!("approvals/matched#w3#d:{row}");
        let mark = |view: &str, session: &str| {
            json!({"type":"view.mount","view":view,"window":3,"rev":1,"tree":{"t":"Text","p":{"text":"!"}},
                   "surface":{"kind":"decoration","session_id":session,"row":"toolu_1","place":"gutter"}})
        };
        let press = |floats: &Floats, view: &str, node: &[u32], kind, value: Option<&Value>| {
            let event = Event { node, kind, value };
            matches!(floats.event(view, &event, &threads(), false), Ok(None))
        };
        let (mine, other) = (id("toolu_1"), id("toolu_2"));
        let mut floats = with(&[mark(&mine, "s"), mark(&other, "t")]);
        assert!(press(&floats, &mine, &[], EventKind::Activate, None));
        assert!(!press(&floats, &other, &[], EventKind::Activate, None));
        assert!(!press(&floats, &mine, &[0], EventKind::Activate, None));
        assert!(!press(&floats, &mine, &[], EventKind::Select, None));
        let value = json!("x");
        assert!(!press(
            &floats,
            &mine,
            &[],
            EventKind::Activate,
            Some(&value)
        ));
        assert!(!key(&floats, &mine, "esc"));
        for view in [
            "agents/subagent-card#w3#d:r",
            "approvals/matched#wx#d:r",
            "approvals/matched#w3#r",
        ] {
            let floats = with(&[mark(view, "s")]);
            assert!(
                !press(&floats, view, &[], EventKind::Activate, None),
                "{view}"
            );
        }
        floats.heard(&json!({"type":"view.unmount","view":mine}), None);
        assert!(!press(&floats, &mine, &[], EventKind::Activate, None));
        for n in 0..MAX_MARKS + 5 {
            floats.heard(&mark(&id(&n.to_string()), "s"), None);
        }
        assert_eq!(floats.marks.len(), MAX_MARKS);
    }

    const LISTS: &str = "manager/plugins#w3#float";

    /// `/plugins` with its filter open, taking `keys`.
    fn plugins(keys: &[&str]) -> Floats {
        let form = json!({"t":"Form","p":{"cancel":true},"c":[
            {"t":"TextField","p":{"label":"/","value":""}}]});
        let tabs = json!([{"id":"installed"},{"id":"logs"}]);
        let content = json!({"t":"Column","p":{},"c":[form, rows(&["git", "usage"])]});
        let tree = json!({"t":"Column","p":{},"c":[{"t":"Tabs","p":{"tabs":tabs},"c":[content]}]});
        with(&[view(LISTS, "screen", keys, &tree)])
    }

    #[test]
    fn the_list_of_plugins_is_read_and_nothing_in_it_is_changed() {
        use EventKind::{Activate, Change, Key, Select, Submit};
        let all = [
            "tab",
            "shift+tab",
            "/",
            "enter",
            "backspace",
            "d",
            "u",
            "U",
            "x",
            "r",
            "i",
            "l",
            "s",
            "c",
            "o",
            "p",
            "e",
            "w",
            "?",
            "q",
            "1",
            "5",
        ];
        let floats = plugins(&all);
        for name in all {
            let changes = ["d", "u", "U", "x", "r", "i", "s"].contains(&name);
            assert_eq!(key(&floats, LISTS, name), !changes, "{name}");
        }
        assert!(!key(&plugins(&["tab"]), LISTS, "enter"));
        for (node, kind, value, passes) in [
            (&[0][..], Select, json!("logs"), true),
            (&[0], Select, json!("browse"), false),
            (&[0, 0, 1], Select, json!("usage"), true),
            (&[0, 0, 1], Activate, json!("usage"), true),
            (&[0, 0, 1], Activate, json!("no-such"), false),
            (&[0, 0, 0, 0], Change, json!("git"), true),
            (&[0, 0, 0, 0], Change, json!("g\nit"), false),
            (&[0, 0, 0], Submit, json!(null), true),
            (&[0, 0, 0], Key, json!("esc"), true),
            (&[0, 0, 0], Key, json!("d"), false),
            (&[0, 0, 1], Submit, json!(null), false),
        ] {
            let did = may(&floats, LISTS, node, kind, &value);
            assert_eq!(did, passes, "{node:?} {kind:?} {value}");
        }
        // A plugin's page: `enter` would change a key, and a form a setting.
        let page = "manager/plugin#w3#float";
        let form = json!({"t":"Form","p":{"cancel":true},"c":[{"t":"Toggle","p":{"label":"x"}}]});
        let tree = json!({"t":"Column","p":{},"c":[form, rows(&["a"])]});
        let keys = ["tab", "l", "c", "q", "enter", "s", "u", "d", "r", "i", "x"];
        let floats = with(&[view(page, "screen", &keys, &tree)]);
        for name in keys {
            let shows = ["tab", "l", "c", "q"].contains(&name);
            assert_eq!(key(&floats, page, name), shows, "{name}");
        }
        assert!(may(&floats, page, &[1], Select, &json!("a")));
        assert!(!may(&floats, page, &[0], Submit, &json!(null)));
        let on = json!(true);
        assert!(!may(&floats, page, &[0, 0], EventKind::Toggle, &on));
        // By its kind too.
        let floats = with(&[view(LISTS, "float", &["tab"], &rows(&["git"]))]);
        assert!(!key(&floats, LISTS, "tab"));
    }

    #[test]
    fn a_report_is_filed_or_left_and_a_reported_one_opened() {
        let ask = "dispatch/confirm#w3#float";
        let text = json!({"t":"Row","p":{},"c":[{"t":"Text","p":{"text":"File it?"}}]});
        let floats = with(&[view(ask, "float", &["enter"], &text)]);
        assert!(key(&floats, ask, "enter") && key(&floats, ask, "esc"));
        assert!(!key(&floats, ask, "y"));
        let list = "dispatch/status#w3#float";
        let tree = json!({"t":"Column","p":{},"c":[rows(&["7"])]});
        let floats = with(&[view(list, "float", &[], &tree)]);
        assert!(may(&floats, list, &[0], EventKind::Activate, &json!("7")));
        assert!(!may(&floats, list, &[0], EventKind::Activate, &json!("8")));
    }

    #[test]
    fn a_view_of_the_user_s_own_plugin_takes_what_its_nodes_are_for() {
        use EventKind::{Activate, Change, Key, Select, Submit, Toggle};
        let id = "notes/list#w3#float";
        let tree = json!({"t":"Column","p":{},"c":[
            rows(&["a", "b"]),
            {"t":"Tree","p":{"items":[{"id":"x"}]},"c":[]},
            {"t":"Form","p":{"cancel":true},"c":[
                {"t":"TextField","p":{"label":"One"}},
                {"t":"TextField","p":{"label":"Many","multiline":true}},
                {"t":"NumberField","p":{"label":"n"}},
                {"t":"Toggle","p":{"label":"on"}},
                {"t":"Select","p":{"label":"s","options":[{"value":"v","label":"V"}]}}]},
            {"t":"Form","p":{}},
            {"t":"Toggle","p":{"label":"gone","visible":false}},
            {"t":"Text","p":{"text":"words"}}]});
        for kind in ["float", "screen"] {
            let floats = with(&[view(id, kind, &["enter", "x"], &tree)]);
            assert_eq!(floats.own(id), Some("notes"));
            for (name, takes) in [("enter", true), ("x", true), ("esc", true), ("y", false)] {
                assert_eq!(key(&floats, id, name), takes, "{name}");
            }
            for (node, event, value, passes) in [
                (&[0][..], Select, json!("a"), true),
                (&[0], Activate, json!("b"), true),
                (&[0], Activate, json!("c"), false),
                (&[1], Select, json!("x"), true),
                (&[1], Toggle, json!({"x":true}), true),
                (&[1], Toggle, json!({"x":1}), false),
                (&[2], Submit, json!(null), true),
                (&[2], Submit, json!("x"), false),
                (&[2], Key, json!("esc"), true),
                (&[3], Key, json!("esc"), false),
                (&[2, 0], Change, json!("a"), true),
                (&[2, 0], Change, json!("a\nb"), false),
                (&[2, 0], Change, json!(1), false),
                (&[2, 1], Change, json!("a\nb"), true),
                (&[2, 1], Change, json!("a\u{1b}"), false),
                (&[2, 2], Change, json!(1.5), true),
                (&[2, 2], Change, json!("1"), false),
                (&[2, 3], Toggle, json!(true), true),
                (&[2, 3], Change, json!(true), false),
                (&[2, 4], Change, json!("v"), true),
                (&[2, 4], Change, json!("w"), false),
                (&[2, 4], Change, json!(null), false),
                (&[4], Toggle, json!(true), false),
                (&[5], Activate, json!("a"), false),
                (&[9], Select, json!("a"), false),
            ] {
                let did = may(&floats, id, node, event, &value);
                assert_eq!(did, passes, "{node:?} {event:?} {value}");
            }
        }
        // Not beside the chat, and not under a name of H7's own.
        for (other, kind) in [
            (id, "split"),
            ("usage/more#w3#float", "float"),
            ("/list#w3#float", "float"),
            ("notes#w3#float", "float"),
        ] {
            let floats = with(&[view(other, kind, &["enter"], &tree)]);
            assert_eq!(floats.own(other), None, "{other} {kind}");
            assert!(!key(&floats, other, "enter"), "{other} {kind}");
            assert!(key(&floats, other, "esc"), "{other} {kind}");
        }
    }
}
