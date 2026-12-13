//! Plugin UI as server state: the panels every UI client shows, kept here
//! so that a window can close and reopen without losing them, and diffed
//! per client so that each gets only what changed.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use h7_protocol::event::NoticeLevel;
use h7_protocol::methods::method;
use h7_protocol::ui::{
    PanelSpec, Toast, UiOp, UiPatchParams, UiSnapshot, Widget, limits, split_panel_id,
    validate_panel,
};
use tokio::sync::{broadcast, oneshot, watch};

use crate::handlers::push;
use crate::state::ClientHandle;

/// Patches to one client are at least this far apart.
pub const UI_FLUSH: Duration = Duration::from_millis(50);
/// A plugin may toast this many times per `TOAST_WINDOW`.
pub const TOASTS_PER_WINDOW: usize = 3;
pub const TOAST_WINDOW: Duration = Duration::from_secs(5);
/// The key of a client's UI forwarder among its session forwarders: never a session id.
pub(crate) const FORWARDER_KEY: &str = "#ui";

#[derive(Debug, Clone, PartialEq, thiserror::Error)]
pub enum UiError {
    #[error("{0}")]
    Invalid(String),
    #[error("no panel {0}")]
    NotFound(String),
    #[error("{0}")]
    Limit(String),
}

/// The panels of every plugin. Cheap to clone; one per server (`ServerState::ui`).
#[derive(Clone)]
pub struct UiHub {
    inner: Arc<Inner>,
}

/// A one-shot op for one client (`Some(id)`) or all.
#[derive(Debug, Clone)]
pub struct Directed {
    pub client: Option<u64>,
    pub op: UiOp,
}

struct Inner {
    state: Mutex<HubState>,
    /// Raised on every change of `panels`. A watch: a forwarder sees the
    /// latest revision, never a backlog.
    rev: watch::Sender<u64>,
    /// One-shot ops (toasts, session switches). Lossy for a slow client.
    directed: broadcast::Sender<Directed>,
}

#[derive(Default)]
struct HubState {
    panels: BTreeMap<String, PanelSpec>,
    toasts: HashMap<String, VecDeque<Instant>>,
    /// The clients that called `ui.attach` and have not gone: only they get overlays.
    attached: HashSet<u64>,
    /// The attached windows with the `ui_text` capability.
    text: HashSet<u64>,
    /// The UI capabilities each attached window listed in its hello (`ui_diff`, ...).
    caps: HashMap<u64, HashSet<String>>,
    /// What each window last said with `ui.focus`: focused, and the session it shows.
    focus: HashMap<u64, (bool, Option<String>)>,
}

impl UiHub {
    pub fn new() -> Self {
        UiHub {
            inner: Arc::new(Inner {
                state: Mutex::new(HubState::default()),
                rev: watch::channel(0).0,
                directed: broadcast::channel(64).0,
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HubState> {
        self.inner
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn changed(&self) {
        self.inner.rev.send_modify(|rev| *rev += 1);
    }

    /// Validates and stores; Ok without a change (and without a patch) when equal to what is stored.
    pub fn upsert(&self, panel: PanelSpec) -> Result<(), UiError> {
        validate_panel(&panel).map_err(UiError::Invalid)?;
        let mut state = self.lock();
        if state.panels.get(&panel.id) == Some(&panel) {
            return Ok(());
        }
        if let Some(client) = panel.client
            && !state.attached.contains(&client)
        {
            return Err(UiError::Invalid(format!(
                "window {client} shows no plugin UI: it has not called ui.attach"
            )));
        }
        if !state.panels.contains_key(&panel.id) {
            match panel.client {
                None => {
                    let held = state
                        .panels
                        .values()
                        .filter(|p| p.plugin == panel.plugin && p.client.is_none())
                        .count();
                    if held >= limits::MAX_PANELS_PER_PLUGIN {
                        return Err(UiError::Limit(format!(
                            "a plugin has at most {} panels",
                            limits::MAX_PANELS_PER_PLUGIN
                        )));
                    }
                }
                Some(client) => {
                    let open = state
                        .panels
                        .values()
                        .filter(|p| p.client == Some(client))
                        .count();
                    if open >= limits::MAX_OVERLAYS_PER_CLIENT {
                        return Err(UiError::Limit(format!(
                            "a window has at most {} overlays open",
                            limits::MAX_OVERLAYS_PER_CLIENT
                        )));
                    }
                }
            }
        }
        state.panels.insert(panel.id.clone(), panel);
        drop(state);
        self.changed();
        Ok(())
    }

    pub fn update_widget(&self, id: &str, widget: Widget) -> Result<(), UiError> {
        let mut panel = self
            .get(id)
            .ok_or_else(|| UiError::NotFound(id.to_owned()))?;
        panel.widget = widget;
        self.upsert(panel)
    }

    pub fn remove(&self, id: &str) -> bool {
        let removed = self.lock().panels.remove(id).is_some();
        if removed {
            self.changed();
        }
        removed
    }

    /// Removes `<plugin>/<local>` and its copies on every window (`<plugin>/<local>@<client>`);
    /// true if any went.
    pub fn remove_everywhere(&self, plugin: &str, local: &str) -> bool {
        let id = format!("{plugin}/{local}");
        let on_window = format!("{id}@");
        let mut state = self.lock();
        let before = state.panels.len();
        state
            .panels
            .retain(|key, _| *key != id && !key.starts_with(&on_window));
        let changed = state.panels.len() != before;
        drop(state);
        if changed {
            self.changed();
        }
        changed
    }

    pub fn remove_plugin(&self, plugin: &str) {
        self.remove_where(|p| p.plugin == plugin);
    }

    /// Every panel and overlay `plugin` shows now, by id.
    pub fn panels_of(&self, plugin: &str) -> Vec<PanelSpec> {
        self.lock()
            .panels
            .values()
            .filter(|p| p.plugin == plugin)
            .cloned()
            .collect()
    }

    /// Puts `plugin`'s panels back as `saved` had them: what is not in it
    /// goes, what differs from it is replaced. For a reload that failed
    /// after the new version had already drawn.
    pub fn restore_plugin(&self, plugin: &str, saved: &[PanelSpec]) {
        self.remove_where(|p| p.plugin == plugin && !saved.iter().any(|s| s.id == p.id));
        for panel in saved {
            if self.get(&panel.id).as_ref() != Some(panel) {
                // It was accepted once; a client that left since is the only refusal.
                let _ = self.upsert(panel.clone());
            }
        }
    }

    /// Removes those of `saved` (what `plugin`'s previous version showed)
    /// that are still exactly as saved and whose local id is not in `keep`:
    /// what the version now running did not draw again.
    pub fn drop_stale(&self, plugin: &str, saved: &[PanelSpec], keep: &[String]) {
        let stale: Vec<&str> = saved
            .iter()
            .filter(|p| p.plugin == plugin)
            .filter(|p| {
                p.client.is_some()
                    || split_panel_id(&p.id)
                        .is_none_or(|(_, local)| !keep.iter().any(|k| k == local))
            })
            .map(|p| p.id.as_str())
            .collect();
        let state = self.lock();
        let gone: Vec<String> = stale
            .into_iter()
            .filter(|id| state.panels.get(*id) == saved.iter().find(|p| p.id == *id))
            .map(str::to_owned)
            .collect();
        drop(state);
        for id in gone {
            self.remove(&id);
        }
    }

    /// Marks `client` as showing plugin UI (it called `ui.attach`).
    pub fn attach(&self, client: u64) {
        self.lock().attached.insert(client);
    }

    /// Marks `client` as a window that takes typed input in a picker (it
    /// has the `ui_text` capability).
    pub fn attach_text(&self, client: u64) {
        self.lock().text.insert(client);
    }

    /// Records the capabilities `client` listed in its hello, for `client_has`.
    pub fn attach_caps(&self, client: u64, caps: impl IntoIterator<Item = String>) {
        self.lock().caps.insert(client, caps.into_iter().collect());
    }

    /// True if `client` is attached and listed `capability` in its hello.
    pub fn client_has(&self, client: u64, capability: &str) -> bool {
        self.lock()
            .caps
            .get(&client)
            .is_some_and(|caps| caps.contains(capability))
    }

    /// What `client` said with `ui.focus`.
    pub fn set_focus(&self, client: u64, focused: bool, session: Option<String>) {
        self.lock().focus.insert(client, (focused, session));
    }

    /// True if a window has the user's focus; with `session`, one that shows that session.
    /// A window that never reported counts as unfocused.
    pub fn focused(&self, session: Option<&str>) -> bool {
        self.lock()
            .focus
            .values()
            .any(|(focused, shown)| *focused && session.is_none_or(|s| shown.as_deref() == Some(s)))
    }

    /// True if `client` takes typed input in a picker.
    pub fn takes_text(&self, client: u64) -> bool {
        self.lock().text.contains(&client)
    }

    /// True if every window showing plugin UI takes typed input.
    pub fn all_take_text(&self) -> bool {
        let inner = self.lock();
        inner.attached.iter().all(|c| inner.text.contains(c))
    }

    /// True while `client` shows plugin UI: from `ui.attach` until it goes.
    pub fn is_attached(&self, client: u64) -> bool {
        self.lock().attached.contains(&client)
    }

    /// Forgets a client that went: its overlays and its attachment.
    pub fn remove_client(&self, client: u64) {
        self.lock().attached.remove(&client);
        self.lock().text.remove(&client);
        self.lock().caps.remove(&client);
        self.lock().focus.remove(&client);
        self.remove_where(|p| p.client == Some(client));
    }

    fn remove_where(&self, gone: impl Fn(&PanelSpec) -> bool) {
        let mut state = self.lock();
        let before = state.panels.len();
        state.panels.retain(|_, p| !gone(p));
        let changed = state.panels.len() != before;
        drop(state);
        if changed {
            self.changed();
        }
    }

    pub fn get(&self, id: &str) -> Option<PanelSpec> {
        self.lock().panels.get(id).cloned()
    }

    /// The panels `client` shows: every non-overlay and its own overlays, by id.
    pub fn visible(&self, client: u64) -> BTreeMap<String, PanelSpec> {
        self.lock()
            .panels
            .iter()
            .filter(|(_, p)| p.client.is_none_or(|c| c == client))
            .map(|(id, p)| (id.clone(), p.clone()))
            .collect()
    }

    pub fn snapshot(&self, client: u64) -> UiSnapshot {
        let rev = *self.inner.rev.borrow();
        UiSnapshot {
            rev,
            panels: self.visible(client).into_values().collect(),
        }
    }

    /// A plugin's toast, to one client or all; false when over the plugin's rate.
    pub fn toast(&self, client: Option<u64>, mut toast: Toast) -> bool {
        {
            let mut state = self.lock();
            let times = state.toasts.entry(toast.plugin.clone()).or_default();
            let now = Instant::now();
            while times
                .front()
                .is_some_and(|t| now.duration_since(*t) >= TOAST_WINDOW)
            {
                times.pop_front();
            }
            if times.len() >= TOASTS_PER_WINDOW {
                tracing::debug!(plugin = %toast.plugin, "toast dropped: over the rate");
                return false;
            }
            times.push_back(now);
        }
        toast.text = toast.text.chars().take(limits::MAX_TOAST_CHARS).collect();
        toast.timeout_ms = toast
            .timeout_ms
            .clamp(limits::MIN_TOAST_MS, limits::MAX_TOAST_MS);
        let _ = self.inner.directed.send(Directed {
            client,
            op: UiOp::Toast { toast },
        });
        true
    }

    /// H7's own toast to every client: never rate-limited.
    pub fn system_toast(&self, text: String, level: NoticeLevel) {
        let toast = Toast {
            plugin: "h7".into(),
            text,
            level,
            timeout_ms: limits::MAX_TOAST_MS / 3,
        };
        let _ = self.inner.directed.send(Directed {
            client: None,
            op: UiOp::Toast { toast },
        });
    }

    pub fn switch_session(&self, client: u64, session_id: String) {
        let _ = self.inner.directed.send(Directed {
            client: Some(client),
            op: UiOp::SwitchSession { session_id },
        });
    }

    /// Shows the theme `name` on `client`'s window (every window without one) until told
    /// otherwise; `None` ends the preview there (`UiOp::Theme`).
    pub fn preview_theme(&self, client: Option<u64>, name: Option<String>) {
        let _ = self.inner.directed.send(Directed {
            client,
            op: UiOp::Theme { name },
        });
    }

    /// The revision watch and the one-shot ops: for the per-client forwarders, and for tests
    /// in other crates that check what a plugin sent.
    pub fn subscribe(&self) -> (watch::Receiver<u64>, broadcast::Receiver<Directed>) {
        (self.inner.rev.subscribe(), self.inner.directed.subscribe())
    }
}

impl Default for UiHub {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn diff(
    sent: &BTreeMap<String, PanelSpec>,
    now: &BTreeMap<String, PanelSpec>,
) -> Vec<UiOp> {
    let removed = sent
        .keys()
        .filter(|id| !now.contains_key(*id))
        .map(|id| UiOp::Remove { id: id.clone() });
    let changed = now
        .iter()
        .filter(|(id, p)| sent.get(*id) != Some(p))
        .map(|(_, p)| UiOp::Upsert { panel: p.clone() });
    removed.chain(changed).collect()
}

/// Pushes `client` what changes in its view of the hub, starting from `sent`
/// (what its `ui.attach` answered). Waits for `go`: the snapshot response goes
/// out first. Patches are at least UI_FLUSH apart; between two, any number of
/// changes become one diff.
pub(crate) async fn forward(
    hub: UiHub,
    client: ClientHandle,
    mut sent: BTreeMap<String, PanelSpec>,
    mut revs: watch::Receiver<u64>,
    mut directed: broadcast::Receiver<Directed>,
    go: oneshot::Receiver<()>,
) {
    if go.await.is_err() {
        return;
    }
    // A change between the snapshot and now is caught by this first diff.
    revs.mark_changed();
    let mut last: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            changed = revs.changed() => {
                if changed.is_err() {
                    return;
                }
                if let Some(last) = last {
                    tokio::time::sleep_until(last + UI_FLUSH).await;
                }
                let rev = *revs.borrow_and_update();
                let now = hub.visible(client.id);
                let ops = diff(&sent, &now);
                if !ops.is_empty() {
                    if !push(&client, method::UI_PATCH, UiPatchParams { rev, ops }).await {
                        return;
                    }
                    sent = now;
                    last = Some(tokio::time::Instant::now());
                }
            }
            message = directed.recv() => match message {
                Ok(Directed { client: to, op }) if to.is_none_or(|to| to == client.id) => {
                    let rev = *revs.borrow();
                    if !push(&client, method::UI_PATCH, UiPatchParams { rev, ops: vec![op] }).await {
                        return;
                    }
                }
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(missed)) => {
                    tracing::debug!(client_id = client.id, missed, "toasts dropped for a slow client");
                }
                Err(broadcast::error::RecvError::Closed) => return,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_protocol::ui::*;

    fn text(plugin: &str, local: &str, body: &str) -> PanelSpec {
        PanelSpec {
            id: panel_id(plugin, local, None),
            plugin: plugin.into(),
            region: Region::Bottom,
            title: String::new(),
            order: 0,
            width: None,
            height: None,
            session: None,
            client: None,
            events: vec![],
            widget: Widget::Text {
                lines: vec![vec![Span::plain(body)]],
            },
        }
    }
    fn overlay(plugin: &str, local: &str, client: u64) -> PanelSpec {
        PanelSpec {
            id: panel_id(plugin, local, Some(client)),
            region: Region::Overlay,
            client: Some(client),
            ..text(plugin, local, "o")
        }
    }

    #[test]
    fn an_equal_upsert_changes_nothing() {
        let hub = UiHub::new();
        let (revs, _) = hub.subscribe();
        hub.upsert(text("p", "a", "one")).unwrap();
        let after_first = *revs.borrow();
        hub.upsert(text("p", "a", "one")).unwrap();
        assert_eq!(*revs.borrow(), after_first);
        hub.upsert(text("p", "a", "two")).unwrap();
        assert_eq!(*revs.borrow(), after_first + 1);
    }

    #[test]
    fn invalid_panels_and_too_many_are_refused() {
        let hub = UiHub::new();
        let mut bad = text("p", "a", "x");
        bad.plugin = "q".into();
        assert!(matches!(hub.upsert(bad), Err(UiError::Invalid(_))));
        for i in 0..limits::MAX_PANELS_PER_PLUGIN {
            hub.upsert(text("p", &format!("p{i}"), "x")).unwrap();
        }
        assert!(matches!(
            hub.upsert(text("p", "extra", "x")),
            Err(UiError::Limit(_))
        ));
        hub.upsert(text("p", "p0", "y")).unwrap();
        hub.upsert(text("q", "a", "x")).unwrap();
        hub.attach(1);
        hub.attach(2);
        for i in 0..limits::MAX_OVERLAYS_PER_CLIENT {
            hub.upsert(overlay("p", &format!("o{i}"), 1)).unwrap();
        }
        assert!(matches!(
            hub.upsert(overlay("q", "o", 1)),
            Err(UiError::Limit(_))
        ));
        hub.upsert(overlay("q", "o", 2)).unwrap();
    }

    #[test]
    fn focus_is_any_focused_window_showing_the_session() {
        let hub = UiHub::new();
        assert!(!hub.focused(None), "no window said anything");
        hub.set_focus(1, false, Some("s1".into()));
        assert!(!hub.focused(None) && !hub.focused(Some("s1")));
        hub.set_focus(2, true, Some("s2".into()));
        assert!(hub.focused(None));
        assert!(hub.focused(Some("s2")));
        assert!(!hub.focused(Some("s1")), "the focused window shows another");
        hub.set_focus(1, true, Some("s1".into()));
        assert!(hub.focused(Some("s1")));
        hub.remove_client(1);
        assert!(
            !hub.focused(Some("s1")),
            "a window that went is not watching"
        );
        hub.set_focus(2, true, None);
        assert!(hub.focused(None) && !hub.focused(Some("s2")));
    }

    #[test]
    fn an_overlay_needs_an_attached_window() {
        let hub = UiHub::new();
        assert!(!hub.is_attached(1));
        assert!(matches!(
            hub.upsert(overlay("p", "pick", 1)),
            Err(UiError::Invalid(m)) if m.contains("ui.attach")
        ));
        hub.attach(1);
        hub.upsert(overlay("p", "pick", 1)).unwrap();
        hub.remove_client(1);
        assert!(!hub.is_attached(1));
        assert!(hub.get("p/pick@1").is_none());
    }

    #[test]
    fn overlays_are_visible_to_their_client_only() {
        let hub = UiHub::new();
        hub.attach(1);
        hub.upsert(text("p", "a", "x")).unwrap();
        hub.upsert(overlay("p", "pick", 1)).unwrap();
        assert_eq!(
            hub.visible(1).keys().collect::<Vec<_>>(),
            ["p/a", "p/pick@1"]
        );
        assert_eq!(hub.visible(2).keys().collect::<Vec<_>>(), ["p/a"]);
        hub.remove_client(1);
        assert_eq!(hub.visible(1).keys().collect::<Vec<_>>(), ["p/a"]);
    }

    #[test]
    fn update_widget_needs_the_panel_and_remove_plugin_takes_all() {
        let hub = UiHub::new();
        assert!(matches!(
            hub.update_widget("p/a", Widget::Text { lines: vec![] }),
            Err(UiError::NotFound(_))
        ));
        hub.upsert(text("p", "a", "x")).unwrap();
        hub.update_widget(
            "p/a",
            Widget::Progress {
                value: Some(0.5),
                label: "half".into(),
            },
        )
        .unwrap();
        assert!(matches!(
            hub.get("p/a").unwrap().widget,
            Widget::Progress { .. }
        ));
        hub.attach(3);
        hub.upsert(overlay("p", "o", 3)).unwrap();
        hub.upsert(text("q", "b", "x")).unwrap();
        hub.remove_plugin("p");
        assert_eq!(hub.visible(3).keys().collect::<Vec<_>>(), ["q/b"]);
    }

    #[test]
    fn remove_everywhere_takes_every_window_s_copy_only() {
        let hub = UiHub::new();
        hub.attach(1);
        hub.attach(2);
        hub.upsert(overlay("p", "pick", 1)).unwrap();
        hub.upsert(overlay("p", "pick", 2)).unwrap();
        hub.upsert(overlay("p", "pick2", 2)).unwrap();
        hub.upsert(text("p", "pick", "x")).unwrap();
        assert!(hub.remove_everywhere("p", "pick"));
        assert_eq!(hub.visible(2).keys().collect::<Vec<_>>(), ["p/pick2@2"]);
        assert!(!hub.remove_everywhere("p", "pick"));
    }

    #[test]
    fn diff_sends_changes_and_removals_only() {
        let a = text("p", "a", "1");
        let b = text("p", "b", "1");
        let b2 = text("p", "b", "2");
        let c = text("p", "c", "1");
        let sent: BTreeMap<_, _> = [(a.id.clone(), a.clone()), (b.id.clone(), b)].into();
        let now: BTreeMap<_, _> = [
            (a.id.clone(), a),
            (b2.id.clone(), b2.clone()),
            (c.id.clone(), c.clone()),
        ]
        .into();
        assert_eq!(
            diff(&sent, &now),
            vec![UiOp::Upsert { panel: b2 }, UiOp::Upsert { panel: c }]
        );
        assert_eq!(diff(&now, &BTreeMap::new()).len(), 3);
        assert!(diff(&now, &now).is_empty());
    }

    #[test]
    fn toasts_are_rate_limited_per_plugin() {
        let hub = UiHub::new();
        let (_, mut directed) = hub.subscribe();
        let toast = |p: &str| Toast {
            plugin: p.into(),
            text: "hi".into(),
            level: NoticeLevel::Info,
            timeout_ms: 1000,
        };
        assert!((0..TOASTS_PER_WINDOW).all(|_| hub.toast(None, toast("p"))));
        assert!(!hub.toast(None, toast("p")));
        assert!(hub.toast(Some(4), toast("q")));
        hub.system_toast("plugin p stopped".into(), NoticeLevel::Warn);
        let mut seen = 0;
        while let Ok(d) = directed.try_recv() {
            seen += 1;
            let _ = d;
        }
        assert_eq!(seen, TOASTS_PER_WINDOW + 2);
    }

    #[test]
    fn toast_text_and_timeout_are_clamped() {
        let hub = UiHub::new();
        let (_, mut directed) = hub.subscribe();
        hub.toast(
            None,
            Toast {
                plugin: "p".into(),
                text: "x".repeat(500),
                level: NoticeLevel::Info,
                timeout_ms: 10,
            },
        );
        let Directed {
            op: UiOp::Toast { toast },
            ..
        } = directed.try_recv().unwrap()
        else {
            panic!()
        };
        assert_eq!(toast.text.chars().count(), limits::MAX_TOAST_CHARS);
        assert_eq!(toast.timeout_ms, limits::MIN_TOAST_MS);
    }
}
