//! What this window shows of the plugins' UI: panels, overlays, focus,
//! selection and toasts. Pure state, like `App`: the clock arrives as an argument.

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use h7_protocol::event::NoticeLevel;
use h7_protocol::ui::{
    LiveValue, PanelSpec, Region, Segment, UiEvent, UiEventKind, UiEventParams, UiOp, UiSnapshot,
    Widget, limits, validate_panel,
};

use super::layout::{BOTTOM_DEFAULT_ROWS, Demand, SIDEBAR_DEFAULT};
use super::widgets::{diff_height, filter, natural_rows};

pub const SELECT_EVERY: Duration = Duration::from_millis(100);
pub const MAX_TOASTS: usize = 3;
pub const PAGE: usize = 10;

/// What `UiState::key` did with a key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UiKey {
    /// Not the UI's: the key goes on to the rest of `App::key`.
    Unhandled,
    /// Taken; these events go to the server.
    Handled(Vec<UiEventParams>),
    /// These events go to the server, and the key still goes on to the rest
    /// of `App::key`: Ctrl+C closes an overlay and still interrupts or quits,
    /// so no overlay (not even one its plugin reopens on every close) can
    /// keep a window from interrupting a turn or quitting.
    Passed(Vec<UiEventParams>),
}

/// A bar segment as drawn: its text with the live value filled in, and the
/// priority that decides whether it stays when the row is too narrow.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownSegment {
    pub text: String,
    pub segment: Segment,
    pub priority: i32,
}

/// A toast on screen until `until`.
#[derive(Debug, Clone, PartialEq)]
pub struct ShownToast {
    pub plugin: String,
    pub text: String,
    pub level: NoticeLevel,
    pub until: Instant,
}

#[derive(Debug, Clone, Default)]
pub struct UiState {
    panels: BTreeMap<String, PanelSpec>,
    /// Overlay and inline picker ids in arrival order; the last shown one is
    /// on top, and takes the keys.
    overlays: Vec<String>,
    selected: HashMap<String, usize>,
    query: String,
    /// The top picker's free-text line has the keys; `query` is its text.
    typing: bool,
    focus: Option<String>,
    toasts: Vec<ShownToast>,
    last_select: Option<Instant>,
    pending_select: Option<UiEventParams>,
    /// The panel ops applied since `ui.attach` was asked, while its snapshot is not in. The
    /// server answers before it sends a patch, but the answer reaches the model by another
    /// path than notifications and can come in after patches: they are applied again over it.
    since_attach: Option<Vec<UiOp>>,
    /// The theme preview a plugin asked for last (`UiOp::Theme`), until the runtime takes it:
    /// `Some(None)` ends the preview.
    theme_request: Option<Option<String>>,
}

/// The branch checked out in the repository `dir` is in (`.git` a directory,
/// or a worktree's `gitdir:` file), or the short commit when detached; `None`
/// outside a repository. Two small reads: cheap enough for a live value.
pub fn git_branch(dir: &Path) -> Option<String> {
    let root = dir.ancestors().find(|a| a.join(".git").exists())?;
    let dot_git = root.join(".git");
    let git_dir = if dot_git.is_dir() {
        dot_git
    } else {
        let link = std::fs::read_to_string(&dot_git).ok()?;
        let target = PathBuf::from(link.strip_prefix("gitdir:")?.trim());
        if target.is_absolute() {
            target
        } else {
            root.join(target)
        }
    };
    let head = std::fs::read_to_string(git_dir.join("HEAD")).ok()?;
    let head = head.trim();
    match head.strip_prefix("ref:") {
        Some(reference) => {
            let reference = reference.trim();
            Some(
                reference
                    .strip_prefix("refs/heads/")
                    .unwrap_or(reference)
                    .to_owned(),
            )
        }
        None => Some(head.chars().take(7).collect()).filter(|s: &String| !s.is_empty()),
    }
}

fn shown(panel: &PanelSpec, session: Option<&str>) -> bool {
    panel.session.as_deref().is_none_or(|s| Some(s) == session)
}

fn items_of(widget: &Widget) -> usize {
    match widget {
        Widget::List { items, .. } | Widget::Picker { items, .. } => items.len(),
        Widget::Table { rows, .. } => rows.len(),
        // Its rows: the selection is the top row shown.
        Widget::Diff { text } => diff_height(text),
        _ => 0,
    }
}

impl UiState {
    /// `ui.attach` was asked: panel ops are kept until its snapshot is in.
    pub fn attaching(&mut self) {
        self.since_attach = Some(Vec::new());
    }

    /// The theme preview asked for since the last call, if any (`Some(None)`: end it).
    pub fn take_theme_request(&mut self) -> Option<Option<String>> {
        self.theme_request.take()
    }

    pub fn snapshot(&mut self, snapshot: UiSnapshot) {
        let replay = self.since_attach.take().unwrap_or_default();
        let top = self.overlays.last().cloned();
        let query = std::mem::take(&mut self.query);
        let typing = self.typing;
        let toasts = std::mem::take(&mut self.toasts);
        let focus = self.focus.take();
        let selected = std::mem::take(&mut self.selected);
        let theme_request = self.theme_request.take();
        *self = UiState {
            toasts,
            theme_request,
            ..UiState::default()
        };
        for panel in snapshot.panels {
            self.upsert(panel);
        }
        // Patches that came in before the snapshot are newer than it.
        for op in replay {
            match op {
                UiOp::Upsert { panel } => self.upsert(panel),
                UiOp::Remove { id } => self.remove(&id),
                _ => {}
            }
        }
        // What was typed into an overlay still on top stays.
        if top.is_some() && self.overlays.last() == top.as_ref() {
            self.query = query;
            self.typing = typing;
        }
        self.focus = focus.filter(|id| self.panels.contains_key(id));
        self.selected = selected
            .into_iter()
            .filter(|(id, _)| self.panels.contains_key(id))
            .collect();
        self.clamp_selections();
    }

    pub fn patch(&mut self, ops: Vec<UiOp>, now: Instant) -> Vec<String> {
        let mut switches = Vec::new();
        if let Some(log) = &mut self.since_attach {
            log.extend(
                ops.iter()
                    .filter(|op| matches!(op, UiOp::Upsert { .. } | UiOp::Remove { .. }))
                    .cloned(),
            );
        }
        for op in ops {
            match op {
                UiOp::Upsert { panel } => self.upsert(panel),
                UiOp::Remove { id } => self.remove(&id),
                UiOp::Toast { toast } => {
                    self.toasts.push(ShownToast {
                        plugin: toast.plugin,
                        text: toast.text,
                        level: toast.level,
                        until: now
                            + Duration::from_millis(
                                toast
                                    .timeout_ms
                                    .clamp(limits::MIN_TOAST_MS, limits::MAX_TOAST_MS),
                            ),
                    });
                    let excess = self.toasts.len().saturating_sub(MAX_TOASTS);
                    self.toasts.drain(..excess);
                }
                UiOp::SwitchSession { session_id } => switches.push(session_id),
                UiOp::Theme { name } => self.theme_request = Some(name),
                UiOp::Unknown => {}
            }
        }
        self.clamp_selections();
        switches
    }

    fn upsert(&mut self, panel: PanelSpec) {
        // What this window cannot show is hidden, never half-drawn.
        if validate_panel(&panel).is_err() {
            self.remove(&panel.id);
            return;
        }
        if panel.region.closes_on_answer() && !self.overlays.contains(&panel.id) {
            self.overlays.push(panel.id.clone());
            self.query.clear();
            self.typing = false;
            // A prompt with nothing to pick types from the start.
            if let Widget::Picker {
                items,
                text: Some(text),
                ..
            } = &panel.widget
                && items.is_empty()
            {
                self.typing = true;
                self.query = text.initial.clone();
            }
        }
        self.panels.insert(panel.id.clone(), panel);
    }

    fn remove(&mut self, id: &str) {
        self.panels.remove(id);
        self.overlays.retain(|o| o != id);
        self.selected.remove(id);
        if self.focus.as_deref() == Some(id) {
            self.focus = None;
        }
        if self.pending_select.as_ref().is_some_and(|p| p.panel == id) {
            self.pending_select = None;
        }
    }

    fn clamp_selections(&mut self) {
        for (id, index) in &mut self.selected {
            let len = self.panels.get(id).map_or(0, |p| items_of(&p.widget));
            *index = (*index).min(len.saturating_sub(1));
        }
    }

    pub fn visible(&self, region: Region, session: Option<&str>) -> Vec<&PanelSpec> {
        let mut panels: Vec<&PanelSpec> = self
            .panels
            .values()
            .filter(|p| p.region == region && shown(p, session))
            .collect();
        panels.sort_by(|a, b| (a.order, &a.id).cmp(&(b.order, &b.id)));
        panels
    }

    /// The segments of a bar region (header, status line), every plugin's
    /// merged: higher priority (the panel's `order`) first, then by id, each
    /// panel's segments in their order. `live` fills in live values; segments
    /// whose value is empty are left out. Empty: the bar takes no rows.
    pub fn bar(
        &self,
        region: Region,
        session: Option<&str>,
        live: impl Fn(LiveValue) -> Option<String>,
    ) -> Vec<ShownSegment> {
        let mut panels = self.visible(region, session);
        panels.sort_by(|a, b| b.order.cmp(&a.order).then_with(|| a.id.cmp(&b.id)));
        let mut shown = Vec::new();
        for panel in panels {
            let Widget::Bar { segments } = &panel.widget else {
                continue;
            };
            for segment in segments {
                let value = segment.value.and_then(&live);
                let Some(text) = segment.render(value.as_deref()) else {
                    continue;
                };
                if text.is_empty() {
                    continue;
                }
                shown.push(ShownSegment {
                    text,
                    segment: segment.clone(),
                    priority: segment.priority.unwrap_or(panel.order),
                });
            }
        }
        shown
    }

    /// The overlay or inline picker on top, which takes the keys.
    pub fn top_overlay(&self, session: Option<&str>) -> Option<&PanelSpec> {
        self.overlays
            .iter()
            .rev()
            .filter_map(|id| self.panels.get(id))
            .find(|p| shown(p, session))
    }

    fn focusable(&self, session: Option<&str>) -> Vec<String> {
        [Region::Sidebar, Region::Bottom]
            .into_iter()
            .flat_map(|r| self.visible(r, session))
            .filter(|p| {
                matches!(
                    p.widget,
                    Widget::List { .. } | Widget::Table { .. } | Widget::Diff { .. }
                ) && items_of(&p.widget) > 0
            })
            .map(|p| p.id.clone())
            .collect()
    }

    pub fn focus_next(&mut self, session: Option<&str>) {
        let ring = self.focusable(session);
        self.focus = match self
            .focus
            .as_ref()
            .and_then(|f| ring.iter().position(|id| id == f))
        {
            None => ring.first().cloned(),
            Some(i) => ring.get(i + 1).cloned(),
        };
    }

    /// The id of the item under the selection (a picker's among its filtered items).
    fn current_item(&self, id: &str) -> Option<String> {
        let panel = self.panels.get(id)?;
        let index = self.selected(id);
        match &panel.widget {
            Widget::List { items, .. } => items.get(index).map(|i| i.id.clone()),
            Widget::Table { rows, .. } => rows.get(index).map(|r| r.id.clone()),
            Widget::Picker { items, .. } => filter(items, &self.query)
                .get(index)
                .map(|&i| items[i].id.clone()),
            _ => None,
        }
    }

    /// True if picker `id`'s selection is on its free-text row (the one
    /// after its filtered items).
    fn on_text_row(&self, id: &str) -> bool {
        match self.panels.get(id).map(|p| &p.widget) {
            Some(Widget::Picker {
                items,
                text: Some(_),
                ..
            }) => self.selected(id) == filter(items, &self.query).len(),
            _ => false,
        }
    }

    fn count(&self, id: &str) -> usize {
        match self.panels.get(id).map(|p| &p.widget) {
            Some(Widget::Picker { items, text, .. }) => {
                filter(items, &self.query).len() + usize::from(text.is_some())
            }
            Some(widget) => items_of(widget),
            None => 0,
        }
    }

    /// Moves the selection; true if it moved.
    fn step(&mut self, id: &str, code: KeyCode) -> bool {
        let last = self.count(id).saturating_sub(1);
        let current = self.selected(id);
        let next = match code {
            KeyCode::Up => current.saturating_sub(1),
            KeyCode::Down => (current + 1).min(last),
            KeyCode::PageUp => current.saturating_sub(PAGE),
            KeyCode::PageDown => (current + PAGE).min(last),
            KeyCode::Home => 0,
            KeyCode::End => last,
            _ => current,
        };
        self.selected.insert(id.to_owned(), next);
        next != current
    }

    fn event(&self, id: &str, session: Option<&str>, event: UiEvent) -> UiEventParams {
        UiEventParams {
            panel: id.to_owned(),
            session_id: session.map(str::to_owned),
            event,
        }
    }

    fn selection_changed(
        &mut self,
        id: &str,
        session: Option<&str>,
        now: Instant,
    ) -> Vec<UiEventParams> {
        let wants = self
            .panels
            .get(id)
            .is_some_and(|p| p.events.contains(&UiEventKind::Select));
        let Some(item) = self.current_item(id).filter(|_| wants) else {
            return Vec::new();
        };
        let params = self.event(id, session, UiEvent::Select { item });
        if self
            .last_select
            .is_none_or(|t| now.saturating_duration_since(t) >= SELECT_EVERY)
        {
            self.last_select = Some(now);
            self.pending_select = None;
            vec![params]
        } else {
            self.pending_select = Some(params);
            Vec::new()
        }
    }

    pub fn key(&mut self, key: &KeyEvent, session: Option<&str>, now: Instant) -> UiKey {
        if key.kind == KeyEventKind::Release {
            return UiKey::Unhandled;
        }
        let ctrl = key.modifiers.contains(KeyModifiers::CONTROL);
        if let Some(id) = self.top_overlay(session).map(|p| p.id.clone()) {
            let picker = matches!(
                self.panels.get(&id).map(|p| &p.widget),
                Some(Widget::Picker { .. })
            );
            let events = match key.code {
                KeyCode::Esc => self.close(&id, session, UiEvent::Cancel),
                KeyCode::Char('c') if ctrl => {
                    return UiKey::Passed(self.close(&id, session, UiEvent::Cancel));
                }
                KeyCode::Enter if self.typing => {
                    let text = Some(self.query.clone());
                    self.close(&id, session, UiEvent::Submit { item: None, text })
                }
                KeyCode::Enter if picker && self.on_text_row(&id) => {
                    // The free-text row: the picker becomes an input line,
                    // starting from the query or the plugin's initial text.
                    self.typing = true;
                    if self.query.is_empty()
                        && let Some(Widget::Picker {
                            text: Some(text), ..
                        }) = self.panels.get(&id).map(|p| &p.widget)
                    {
                        self.query = text.initial.clone();
                    }
                    Vec::new()
                }
                KeyCode::Enter => {
                    let item = self.current_item(&id);
                    self.close(&id, session, UiEvent::Submit { item, text: None })
                }
                KeyCode::Backspace if self.typing => {
                    self.query.pop();
                    Vec::new()
                }
                KeyCode::Char(c) if self.typing && !ctrl => {
                    self.query.push(c);
                    Vec::new()
                }
                // Typing: the list is gone, nothing to move through.
                _ if self.typing => Vec::new(),
                KeyCode::Up
                | KeyCode::Down
                | KeyCode::PageUp
                | KeyCode::PageDown
                | KeyCode::Home
                | KeyCode::End => {
                    if self.step(&id, key.code) {
                        self.selection_changed(&id, session, now)
                    } else {
                        Vec::new()
                    }
                }
                KeyCode::Backspace if picker => {
                    self.query.pop();
                    self.selected.insert(id, 0);
                    Vec::new()
                }
                KeyCode::Char(c) if picker && !ctrl => {
                    self.query.push(c);
                    self.selected.insert(id, 0);
                    Vec::new()
                }
                // Modal: nothing else gets past an overlay.
                _ => Vec::new(),
            };
            return UiKey::Handled(events);
        }
        let Some(id) = self.focus.clone() else {
            return UiKey::Unhandled;
        };
        if !self.focusable(session).contains(&id) {
            self.focus = None;
            return UiKey::Unhandled;
        }
        match key.code {
            KeyCode::Up
            | KeyCode::Down
            | KeyCode::PageUp
            | KeyCode::PageDown
            | KeyCode::Home
            | KeyCode::End => {
                let events = if self.step(&id, key.code) {
                    self.selection_changed(&id, session, now)
                } else {
                    Vec::new()
                };
                UiKey::Handled(events)
            }
            KeyCode::Enter => {
                let wants = self
                    .panels
                    .get(&id)
                    .is_some_and(|p| p.events.contains(&UiEventKind::Submit));
                let item = self.current_item(&id);
                UiKey::Handled(if wants && item.is_some() {
                    vec![self.event(&id, session, UiEvent::Submit { item, text: None })]
                } else {
                    Vec::new()
                })
            }
            KeyCode::Esc => {
                self.focus = None;
                UiKey::Handled(Vec::new())
            }
            KeyCode::F(2) => {
                self.focus_next(session);
                UiKey::Handled(Vec::new())
            }
            _ => {
                self.focus = None;
                UiKey::Unhandled
            }
        }
    }

    /// Overlays report submit and cancel always: the server drops the overlay on either.
    fn close(&mut self, id: &str, session: Option<&str>, event: UiEvent) -> Vec<UiEventParams> {
        let params = self.event(id, session, event);
        self.remove(id);
        self.query.clear();
        self.typing = false;
        vec![params]
    }

    pub fn paste(&mut self, text: &str, session: Option<&str>) -> bool {
        let Some(id) = self
            .top_overlay(session)
            .filter(|p| matches!(p.widget, Widget::Picker { .. }))
            .map(|p| p.id.clone())
        else {
            return false;
        };
        self.query.push_str(&text.replace(['\n', '\r'], " "));
        if !self.typing {
            self.selected.insert(id, 0);
        }
        true
    }

    pub fn tick(&mut self, now: Instant) -> Vec<UiEventParams> {
        self.toasts.retain(|t| t.until > now);
        match (&self.pending_select, self.last_select) {
            (Some(_), Some(last)) if now.saturating_duration_since(last) >= SELECT_EVERY => {
                self.last_select = Some(now);
                self.pending_select.take().into_iter().collect()
            }
            _ => Vec::new(),
        }
    }

    pub fn demand(&self, session: Option<&str>) -> Demand {
        Demand {
            sidebar: self
                .visible(Region::Sidebar, session)
                .iter()
                .map(|p| (p.id.clone(), p.width.unwrap_or(SIDEBAR_DEFAULT)))
                .collect(),
            bottom: self
                .visible(Region::Bottom, session)
                .iter()
                .map(|p| {
                    (
                        p.id.clone(),
                        natural_rows(&p.widget)
                            .max(1)
                            .min(p.height.unwrap_or(BOTTOM_DEFAULT_ROWS))
                            // The rule that carries the title.
                            + 1,
                    )
                })
                .collect(),
        }
    }

    pub fn panel(&self, id: &str) -> Option<&PanelSpec> {
        self.panels.get(id)
    }
    pub fn selected(&self, id: &str) -> usize {
        self.selected.get(id).copied().unwrap_or(0)
    }
    pub fn focus(&self) -> Option<&str> {
        self.focus.as_deref()
    }
    pub fn query(&self) -> &str {
        &self.query
    }
    /// True while the top picker's free-text line has the keys.
    pub fn typing(&self) -> bool {
        self.typing
    }
    pub fn toasts(&self) -> &[ShownToast] {
        &self.toasts
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use h7_protocol::ui::*;

    fn key(code: KeyCode) -> KeyEvent {
        KeyEvent::new(code, KeyModifiers::NONE)
    }
    fn list(local: &str, region: Region, n: usize, events: Vec<UiEventKind>) -> PanelSpec {
        let client = (region == Region::Overlay).then_some(1);
        PanelSpec {
            id: panel_id("p", local, client),
            plugin: "p".into(),
            region,
            title: String::new(),
            order: 0,
            width: None,
            height: None,
            session: None,
            client,
            events,
            widget: Widget::List {
                items: (0..n)
                    .map(|i| ListItem {
                        id: format!("i{i}"),
                        text: vec![Span::plain(format!("item {i}"))],
                        hint: vec![],
                    })
                    .collect(),
                empty: String::new(),
            },
        }
    }
    fn picker(n: usize) -> PanelSpec {
        let mut p = list("pick", Region::Overlay, n, vec![UiEventKind::Submit]);
        if let Widget::List { items, .. } = p.widget.clone() {
            p.widget = Widget::Picker {
                placeholder: String::new(),
                items,
                text: None,
            };
        }
        p
    }
    fn with(panels: Vec<PanelSpec>) -> UiState {
        let mut ui = UiState::default();
        ui.snapshot(UiSnapshot { rev: 1, panels });
        ui
    }

    #[test]
    fn invalid_panels_are_hidden() {
        let mut bad = list("a", Region::Sidebar, 1, vec![]);
        bad.widget = Widget::Unknown;
        let ui = with(vec![bad, list("b", Region::Sidebar, 1, vec![])]);
        assert_eq!(ui.visible(Region::Sidebar, None).len(), 1);
    }

    #[test]
    fn session_panels_show_with_their_session_only() {
        let mut p = list("a", Region::Bottom, 1, vec![]);
        p.session = Some("s1".into());
        let ui = with(vec![p]);
        assert_eq!(ui.visible(Region::Bottom, Some("s1")).len(), 1);
        assert!(ui.visible(Region::Bottom, Some("s2")).is_empty());
        assert!(ui.visible(Region::Bottom, None).is_empty());
    }

    #[test]
    fn an_overlay_takes_every_key_and_closes_on_enter() {
        let now = Instant::now();
        let mut ui = with(vec![picker(5)]);
        assert_eq!(
            ui.key(&key(KeyCode::Char('y')), Some("s"), now),
            UiKey::Handled(vec![])
        );
        assert_eq!(ui.query(), "y");
        ui.key(&key(KeyCode::Backspace), Some("s"), now);
        ui.key(&key(KeyCode::Char('3')), Some("s"), now);
        let UiKey::Handled(events) = ui.key(&key(KeyCode::Enter), Some("s"), now) else {
            panic!()
        };
        assert_eq!(
            events,
            vec![UiEventParams {
                panel: "p/pick@1".into(),
                session_id: Some("s".into()),
                event: UiEvent::Submit {
                    item: Some("i3".into()),
                    text: None,
                }
            }]
        );
        assert!(ui.top_overlay(Some("s")).is_none());
        assert_eq!(ui.query(), "");
    }

    fn diff(local: &str, region: Region, changes: usize) -> PanelSpec {
        let mut p = list(
            local,
            region,
            0,
            vec![UiEventKind::Submit, UiEventKind::Select],
        );
        let mut text = format!("@@ -1,{changes} +1,{changes} @@\n");
        for i in 0..changes {
            text.push_str(&format!("-a{i}\n+b{i}\n"));
        }
        p.widget = Widget::Diff { text };
        p
    }

    #[test]
    fn a_diff_overlay_scrolls_with_the_arrows_and_closes_without_an_item() {
        let now = Instant::now();
        let mut ui = with(vec![diff("d", Region::Overlay, 20)]);
        assert_eq!(
            ui.key(&key(KeyCode::Down), None, now),
            UiKey::Handled(vec![]),
            "scrolling sends no select: a diff has no items"
        );
        ui.key(&key(KeyCode::PageDown), None, now);
        assert_eq!(ui.selected("p/d@1"), 11);
        ui.key(&key(KeyCode::End), None, now);
        assert_eq!(ui.selected("p/d@1"), 39, "40 rows: 20 removed, 20 added");
        let UiKey::Handled(events) = ui.key(&key(KeyCode::Enter), None, now) else {
            panic!()
        };
        assert_eq!(
            events[0].event,
            UiEvent::Submit {
                item: None,
                text: None
            }
        );
        assert!(ui.top_overlay(None).is_none());
    }

    #[test]
    fn a_diff_panel_takes_the_focus_to_scroll() {
        let now = Instant::now();
        let mut ui = with(vec![diff("d", Region::Bottom, 3)]);
        ui.focus_next(None);
        assert_eq!(ui.focus(), Some("p/d"));
        ui.key(&key(KeyCode::Down), None, now);
        assert_eq!(ui.selected("p/d"), 1);
        assert_eq!(
            ui.key(&key(KeyCode::Enter), None, now),
            UiKey::Handled(vec![])
        );
    }

    fn with_text(mut p: PanelSpec, initial: &str) -> PanelSpec {
        if let Widget::Picker { text, .. } = &mut p.widget {
            *text = Some(Box::new(PickText {
                initial: initial.into(),
                ..PickText::default()
            }));
        }
        p
    }

    fn typed(ui: &mut UiState, text: &str, now: Instant) {
        for c in text.chars() {
            ui.key(&key(KeyCode::Char(c)), None, now);
        }
    }

    fn submitted(ui: &mut UiState, now: Instant) -> UiEvent {
        let UiKey::Handled(mut events) = ui.key(&key(KeyCode::Enter), None, now) else {
            panic!()
        };
        assert_eq!(events.len(), 1, "{events:?}");
        events.remove(0).event
    }

    /// The row after the items turns the picker into an input line, which
    /// starts from the query typed so far and sends what is typed.
    #[test]
    fn the_text_row_of_a_picker_takes_typed_input() {
        let now = Instant::now();
        let mut ui = with(vec![with_text(picker(2), "")]);
        assert_eq!(ui.count("p/pick@1"), 3);
        ui.key(&key(KeyCode::End), None, now);
        assert!(!ui.typing());
        typed(&mut ui, "x", now);
        // Typing filters: nothing matches, the text row is all there is.
        assert_eq!(ui.count("p/pick@1"), 1);
        assert_eq!(
            ui.key(&key(KeyCode::Enter), None, now),
            UiKey::Handled(vec![])
        );
        assert!(ui.typing());
        typed(&mut ui, "yz", now);
        ui.key(&key(KeyCode::Down), None, now);
        assert_eq!(
            submitted(&mut ui, now),
            UiEvent::Submit {
                item: None,
                text: Some("xyz".into())
            }
        );
        assert!(!ui.typing());
        assert!(ui.top_overlay(None).is_none());
    }

    #[test]
    fn a_prompt_types_from_the_start_with_its_initial_text() {
        let now = Instant::now();
        let mut ui = with(vec![with_text(picker(0), "draft")]);
        assert!(ui.typing());
        assert_eq!(ui.query(), "draft");
        ui.key(&key(KeyCode::Backspace), None, now);
        typed(&mut ui, "t 2", now);
        assert_eq!(
            submitted(&mut ui, now),
            UiEvent::Submit {
                item: None,
                text: Some("draft 2".into())
            }
        );
        // Esc cancels a prompt as any picker.
        let mut ui = with(vec![with_text(picker(0), "")]);
        let UiKey::Handled(events) = ui.key(&key(KeyCode::Esc), None, now) else {
            panic!()
        };
        assert_eq!(events[0].event, UiEvent::Cancel);
    }

    #[test]
    fn esc_and_ctrl_c_cancel_an_overlay() {
        let now = Instant::now();
        let mut ui = with(vec![picker(2)]);
        let UiKey::Handled(events) = ui.key(&key(KeyCode::Esc), None, now) else {
            panic!()
        };
        assert_eq!(events[0].event, UiEvent::Cancel);
        let mut ui = with(vec![picker(2)]);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let UiKey::Passed(events) = ui.key(&ctrl_c, None, now) else {
            panic!()
        };
        assert_eq!(events[0].event, UiEvent::Cancel);
    }

    #[test]
    fn f2_cycles_focus_and_other_keys_return_it() {
        let now = Instant::now();
        let mut ui = with(vec![
            list("a", Region::Sidebar, 3, vec![UiEventKind::Submit]),
            list("b", Region::Bottom, 3, vec![]),
            list("empty", Region::Sidebar, 0, vec![]),
        ]);
        assert_eq!(
            ui.key(&key(KeyCode::Down), None, now),
            UiKey::Unhandled,
            "no focus yet"
        );
        ui.focus_next(None);
        assert_eq!(ui.focus(), Some("p/a"));
        ui.focus_next(None);
        assert_eq!(ui.focus(), Some("p/b"), "an empty list is skipped");
        ui.focus_next(None);
        assert_eq!(ui.focus(), None);
        ui.focus_next(None);
        assert_eq!(
            ui.key(&key(KeyCode::Down), None, now),
            UiKey::Handled(vec![])
        );
        assert_eq!(ui.selected("p/a"), 1);
        let UiKey::Handled(events) = ui.key(&key(KeyCode::Enter), None, now) else {
            panic!()
        };
        assert_eq!(
            events[0].event,
            UiEvent::Submit {
                item: Some("i1".into()),
                text: None,
            }
        );
        assert_eq!(
            ui.key(&key(KeyCode::Char('x')), None, now),
            UiKey::Unhandled
        );
        assert_eq!(ui.focus(), None);
    }

    #[test]
    fn select_is_sent_at_most_every_100_ms_latest_wins() {
        let t0 = Instant::now();
        let mut ui = with(vec![list(
            "a",
            Region::Sidebar,
            10,
            vec![UiEventKind::Select],
        )]);
        ui.focus_next(None);
        let UiKey::Handled(first) = ui.key(&key(KeyCode::Down), None, t0) else {
            panic!()
        };
        assert_eq!(first[0].event, UiEvent::Select { item: "i1".into() });
        assert_eq!(
            ui.key(&key(KeyCode::Down), None, t0 + Duration::from_millis(10)),
            UiKey::Handled(vec![])
        );
        assert_eq!(
            ui.key(&key(KeyCode::Down), None, t0 + Duration::from_millis(20)),
            UiKey::Handled(vec![])
        );
        assert!(ui.tick(t0 + Duration::from_millis(50)).is_empty());
        let held = ui.tick(t0 + Duration::from_millis(120));
        assert_eq!(held[0].event, UiEvent::Select { item: "i3".into() });
        assert!(ui.tick(t0 + Duration::from_millis(300)).is_empty());
    }

    #[test]
    fn patches_upsert_remove_toast_and_switch() {
        let now = Instant::now();
        let mut ui = UiState::default();
        let switched = ui.patch(
            vec![
                UiOp::Upsert {
                    panel: list("a", Region::Sidebar, 2, vec![]),
                },
                UiOp::Toast {
                    toast: Toast {
                        plugin: "p".into(),
                        text: "hi".into(),
                        level: NoticeLevel::Info,
                        timeout_ms: 1000,
                    },
                },
                UiOp::SwitchSession {
                    session_id: "s9".into(),
                },
                UiOp::Unknown,
            ],
            now,
        );
        assert_eq!(switched, vec!["s9".to_owned()]);
        assert_eq!(ui.toasts().len(), 1);
        ui.focus_next(None);
        ui.patch(vec![UiOp::Remove { id: "p/a".into() }], now);
        assert!(ui.visible(Region::Sidebar, None).is_empty());
        assert_eq!(ui.focus(), None);
        ui.tick(now + Duration::from_millis(1001));
        assert!(ui.toasts().is_empty());
    }

    #[test]
    fn a_theme_preview_is_kept_for_the_runtime_latest_wins() {
        let now = Instant::now();
        let mut ui = UiState::default();
        assert_eq!(ui.take_theme_request(), None);
        let theme = |name: Option<&str>| UiOp::Theme {
            name: name.map(str::to_owned),
        };
        ui.patch(vec![theme(Some("dusk")), theme(Some("paper"))], now);
        ui.attaching();
        ui.snapshot(UiSnapshot {
            rev: 2,
            panels: vec![],
        });
        assert_eq!(
            ui.take_theme_request(),
            Some(Some("paper".into())),
            "a snapshot keeps it"
        );
        assert_eq!(ui.take_theme_request(), None, "taken once");
        ui.patch(vec![theme(None)], now);
        assert_eq!(ui.take_theme_request(), Some(None), "the preview ends");
    }

    #[test]
    fn at_most_three_toasts_newest_kept() {
        let now = Instant::now();
        let mut ui = UiState::default();
        for i in 0..5 {
            ui.patch(
                vec![UiOp::Toast {
                    toast: Toast {
                        plugin: "p".into(),
                        text: format!("t{i}"),
                        level: NoticeLevel::Info,
                        timeout_ms: 4000,
                    },
                }],
                now,
            );
        }
        assert_eq!(
            ui.toasts()
                .iter()
                .map(|t| t.text.as_str())
                .collect::<Vec<_>>(),
            ["t2", "t3", "t4"]
        );
    }

    #[test]
    fn a_shrinking_list_keeps_the_selection_inside() {
        let now = Instant::now();
        let mut ui = with(vec![list("a", Region::Sidebar, 10, vec![])]);
        ui.focus_next(None);
        ui.key(&key(KeyCode::End), None, now);
        assert_eq!(ui.selected("p/a"), 9);
        ui.patch(
            vec![UiOp::Upsert {
                panel: list("a", Region::Sidebar, 3, vec![]),
            }],
            now,
        );
        assert_eq!(ui.selected("p/a"), 2);
    }

    #[test]
    fn demand_follows_the_regions() {
        let mut side = list("a", Region::Sidebar, 3, vec![]);
        side.width = Some(28);
        let mut bottom = list("b", Region::Bottom, 20, vec![]);
        bottom.height = Some(4);
        let ui = with(vec![side, bottom, list("c", Region::Bottom, 2, vec![])]);
        let d = ui.demand(None);
        assert_eq!(d.sidebar, vec![("p/a".to_owned(), 28)]);
        assert_eq!(d.bottom, vec![("p/b".to_owned(), 5), ("p/c".to_owned(), 3)]);
    }

    #[test]
    fn the_git_branch_is_read_from_head_up_the_tree() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(git_branch(dir.path()), None, "no repository");
        let repo = dir.path().join("repo");
        std::fs::create_dir_all(repo.join(".git")).unwrap();
        std::fs::create_dir_all(repo.join("src/deep")).unwrap();
        std::fs::write(repo.join(".git/HEAD"), "ref: refs/heads/feature/x\n").unwrap();
        assert_eq!(
            git_branch(&repo.join("src/deep")).as_deref(),
            Some("feature/x")
        );
        std::fs::write(repo.join(".git/HEAD"), "0123456789abcdef\n").unwrap();
        assert_eq!(git_branch(&repo).as_deref(), Some("0123456"), "detached");
        // A worktree: `.git` is a file naming the real git directory.
        let tree = dir.path().join("tree");
        let real = dir.path().join("real-git");
        std::fs::create_dir_all(&tree).unwrap();
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("HEAD"), "ref: refs/heads/look\n").unwrap();
        std::fs::write(tree.join(".git"), format!("gitdir: {}\n", real.display())).unwrap();
        assert_eq!(git_branch(&tree).as_deref(), Some("look"));
    }

    #[test]
    fn an_inline_picker_is_on_the_stack_with_the_overlays() {
        let mut ui = UiState::default();
        let mut inline = list("pick", Region::Overlay, 2, vec![UiEventKind::Submit]);
        inline.region = Region::Inline;
        inline.client = None;
        inline.id = "p/pick".into();
        inline.widget = Widget::Picker {
            placeholder: String::new(),
            items: vec![],
            text: None,
        };
        ui.snapshot(UiSnapshot {
            rev: 1,
            panels: vec![inline],
        });
        assert_eq!(ui.top_overlay(None).map(|p| p.region), Some(Region::Inline));
        let now = Instant::now();
        let UiKey::Handled(events) = ui.key(&key(KeyCode::Esc), None, now) else {
            panic!("not taken")
        };
        assert_eq!(events.len(), 1);
        assert!(ui.top_overlay(None).is_none(), "closed at once");
        // Bars are no panel to focus, and show nothing of their own.
        assert!(ui.bar(Region::Header, None, |_| None).is_empty());
    }
}
