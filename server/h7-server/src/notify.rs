//! The `notify` permission: OS notifications ([`h7_notify`]) shown for
//! plugins that declare `--! permissions: notify` once the user lets them
//! (H7's own defaults may without asking; a folder's plugins never may).
//!
//! Notes go to one worker thread, started on the first note, so a slow
//! notification service never holds up the plugin thread. Which notifier
//! it uses comes from the environment when it starts
//! ([`h7_notify::from_env`]): tests set `H7_NOTIFY_SINK` and never put a
//! notification on the screen.

use std::collections::{BTreeMap, VecDeque};
use std::sync::mpsc::{Sender, channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use h7_lua::{NotifyAccess, OsNote, PluginId};
use h7_notify::{Note, Urgency};

use crate::log;
use crate::plugins::Grants;

/// At most this many notes per plugin in [`WINDOW`]; more are dropped.
const BURST: usize = 6;
const WINDOW: Duration = Duration::from_secs(60);

/// Notes waiting for the worker; at most this many.
const QUEUED: usize = 32;

struct Queue {
    tx: Mutex<Sender<Note>>,
    waiting: Arc<Mutex<usize>>,
}

/// The worker, started on first use.
fn queue() -> &'static Option<Queue> {
    static QUEUE: OnceLock<Option<Queue>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let (tx, rx) = channel::<Note>();
        let waiting = Arc::new(Mutex::new(0usize));
        let left = Arc::clone(&waiting);
        let spawned = thread::Builder::new()
            .name("h7-notify".into())
            .spawn(move || {
                let notifier = h7_notify::from_env();
                log::write(format!("notifications: {}", notifier.describe()));
                for note in rx {
                    {
                        let mut n = left.lock().unwrap_or_else(|e| e.into_inner());
                        *n = n.saturating_sub(1);
                    }
                    if let Err(e) = notifier.show(&note) {
                        let by = note.plugin.as_deref().unwrap_or("a plugin");
                        log::write(format!("notification from {by} not shown: {e}"));
                    }
                }
            });
        match spawned {
            Ok(_) => Some(Queue {
                tx: Mutex::new(tx),
                waiting,
            }),
            Err(e) => {
                log::write(format!("cannot start the notification thread: {e}"));
                None
            }
        }
    })
}

/// Whether plugin `plugin` may show one more note now: at most [`BURST`]
/// in [`WINDOW`].
fn admit(seen: &Mutex<BTreeMap<String, VecDeque<Instant>>>, plugin: &str, now: Instant) -> bool {
    let mut seen = seen.lock().unwrap_or_else(|e| e.into_inner());
    let times = seen.entry(plugin.to_string()).or_default();
    while times
        .front()
        .is_some_and(|t| now.duration_since(*t) >= WINDOW)
    {
        times.pop_front();
    }
    if times.len() >= BURST {
        return false;
    }
    times.push_back(now);
    true
}

fn note_of(plugin: &PluginId, note: OsNote) -> Note {
    Note {
        title: note.title,
        body: note.body,
        tag: note.tag,
        urgency: Urgency::parse(&note.urgency).unwrap_or_default(),
        plugin: Some(plugin.label()),
    }
    .tidy()
}

/// How the plugins of a runtime show notifications.
pub fn access(grants: &Grants) -> NotifyAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let seen: Arc<Mutex<BTreeMap<String, VecDeque<Instant>>>> = Arc::default();
    NotifyAccess {
        allowed: Arc::new(move |id: &PluginId| a.allowed(id, "notify")),
        allow: Arc::new(move |id: &PluginId| b.allow(id, "notify", "show notifications")),
        show: Arc::new(move |id: &PluginId, note: OsNote| {
            let plugin = id.label();
            if !admit(&seen, &plugin, Instant::now()) {
                log::write(format!(
                    "notification from {plugin} dropped: more than {BURST} a minute"
                ));
                return;
            }
            let Some(queue) = queue() else {
                return;
            };
            {
                let mut n = queue.waiting.lock().unwrap_or_else(|e| e.into_inner());
                if *n >= QUEUED {
                    log::write(format!(
                        "notification from {plugin} dropped: {QUEUED} are waiting"
                    ));
                    return;
                }
                *n += 1;
            }
            let tx = queue.tx.lock().unwrap_or_else(|e| e.into_inner());
            if tx.send(note_of(id, note)).is_err() {
                log::write("the notification thread has stopped");
            }
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plugin_shows_at_most_a_burst_a_minute() {
        let seen = Mutex::default();
        let start = Instant::now();
        for _ in 0..BURST {
            assert!(admit(&seen, "notify", start));
        }
        assert!(!admit(&seen, "notify", start));
        // Another plugin has its own count.
        assert!(admit(&seen, "other", start));
        assert!(admit(&seen, "notify", start + WINDOW));
    }

    #[test]
    fn notes_are_tidied_and_say_who_asked() {
        let id = PluginId {
            name: "notify".into(),
            origin: h7_lua::Origin::Home,
        };
        let note = note_of(
            &id,
            OsNote {
                title: "x".repeat(500),
                body: "b".into(),
                tag: Some("h7-s1".into()),
                urgency: "critical".into(),
            },
        );
        assert_eq!(note.title.chars().count(), h7_notify::MAX_TITLE);
        assert_eq!(note.urgency, Urgency::Critical);
        assert_eq!(note.plugin.as_deref(), Some(id.label().as_str()));
    }
}
