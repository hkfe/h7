//! Notify: OS notifications, through `h7-notify` and the per-plugin rate
//! limit of the v1 `notify` permission (`crate::notify`): at most 6 a
//! minute, one worker thread, and a queue of 32.
//!
//! `Notify:Send` throws only for a wrong argument. A note H7 cannot show
//! now is a value: `false` and `h7/too_many` or `h7/unavailable`. When to
//! notify (quiet hours, previews, one note per thread) is the plugin's
//! policy, not the host's.

use std::sync::Arc;

use h7_lua::error::H7Error;
use h7_lua::{NoteRefused, OsNote, PluginId};

use super::{Caller, TOO_MANY, UNAVAILABLE, bad_argument, error};

/// `Notify:Send{...}`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct NoteSpec {
    pub title: String,
    pub body: String,
    /// A later note with the same tag replaces this one.
    pub tag: Option<String>,
    /// `low`, `normal` (the default) or `critical`.
    pub urgency: Option<String>,
    /// The thread a click opens. No OS action opens one yet: h7-notify
    /// shows notes without actions, so this is checked and kept for then.
    pub session: Option<String>,
}

/// Hands a note to the OS, or says why not.
pub type Show = Arc<dyn Fn(&PluginId, OsNote) -> Result<(), NoteRefused> + Send + Sync>;

/// The Notify host.
#[derive(Clone)]
pub struct NotifyHost {
    show: Show,
}

impl Default for NotifyHost {
    fn default() -> NotifyHost {
        NotifyHost::new(Arc::new(crate::notify::show))
    }
}

impl NotifyHost {
    /// A host that shows notes with `show` (tests pass a fake).
    pub fn new(show: Show) -> NotifyHost {
        NotifyHost { show }
    }

    /// `Notify:Send(note)`: `Ok(None)` once handed to the OS; `Ok(Some(e))`
    /// when it is not shown now, `e` being `h7/too_many` or
    /// `h7/unavailable`.
    pub fn send(&self, caller: &Caller, note: NoteSpec) -> Result<Option<H7Error>, H7Error> {
        if note.title.trim().is_empty() {
            return Err(bad_argument("Notify:Send needs a Title"));
        }
        let urgency = note.urgency.unwrap_or_else(|| "normal".into());
        if h7_notify::Urgency::parse(&urgency).is_none() {
            return Err(bad_argument(format!(
                "Urgency is \"low\", \"normal\" or \"critical\", not {urgency:?}"
            )));
        }
        if note.session.as_deref().is_some_and(|s| s.trim().is_empty()) {
            return Err(bad_argument("Session is a thread, not an empty id"));
        }
        // A project folder's plugin never could notify (v1), and v2 loads
        // none: kept so a folder origin stays refused.
        if caller.folder_view() {
            return Ok(Some(error(
                UNAVAILABLE,
                "a project folder's plugin cannot show notifications",
            )));
        }
        let os_note = OsNote {
            title: note.title,
            body: note.body,
            tag: note.tag.filter(|t| !t.is_empty()),
            urgency,
        };
        Ok(match (self.show)(&caller.id(), os_note) {
            Ok(()) => None,
            Err(NoteRefused::TooMany(why)) => Some(error(TOO_MANY, why)),
            Err(NoteRefused::Unavailable(why)) => Some(error(UNAVAILABLE, why)),
        })
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::sync::Mutex;

    use super::*;
    use crate::services::BAD_ARGUMENT;

    type Shown = Arc<Mutex<Vec<(String, OsNote)>>>;

    /// A host that records what it shows, or refuses with `refuse`.
    fn host(refuse: Option<fn() -> NoteRefused>) -> (NotifyHost, Shown) {
        let shown: Shown = Arc::default();
        let into = Arc::clone(&shown);
        let host = NotifyHost::new(Arc::new(move |id: &PluginId, note: OsNote| {
            if let Some(refuse) = refuse {
                return Err(refuse());
            }
            into.lock().unwrap().push((id.label(), note));
            Ok(())
        }));
        (host, shown)
    }

    fn note(title: &str) -> NoteSpec {
        NoteSpec {
            title: title.into(),
            body: "body".into(),
            ..NoteSpec::default()
        }
    }

    #[test]
    fn send_hands_the_note_to_the_os_as_the_caller() {
        let (host, shown) = host(None);
        let sent = NoteSpec {
            tag: Some("h7-s1".into()),
            urgency: Some("critical".into()),
            session: Some("s1".into()),
            ..note("t1 needs you")
        };
        assert_eq!(
            host.send(&Caller::new("notifications"), sent).unwrap(),
            None
        );
        let shown = shown.lock().unwrap();
        let (by, os) = &shown[0];
        assert!(by.contains("notifications"), "{by}");
        assert_eq!(os.title, "t1 needs you");
        assert_eq!(os.tag.as_deref(), Some("h7-s1"));
        assert_eq!(os.urgency, "critical");
    }

    #[test]
    fn urgency_defaults_to_normal() {
        let (host, shown) = host(None);
        host.send(&Caller::new("p"), note("t")).unwrap();
        assert_eq!(shown.lock().unwrap()[0].1.urgency, "normal");
    }

    #[test]
    fn a_wrong_note_is_thrown() {
        let (host, shown) = host(None);
        let caller = Caller::new("p");
        for bad in [
            note(" "),
            NoteSpec {
                urgency: Some("loud".into()),
                ..note("t")
            },
            NoteSpec {
                session: Some(String::new()),
                ..note("t")
            },
        ] {
            assert_eq!(host.send(&caller, bad).unwrap_err().code, BAD_ARGUMENT);
        }
        assert!(shown.lock().unwrap().is_empty());
    }

    #[test]
    fn a_refused_note_is_a_value() {
        let (busy, _) = host(Some(|| NoteRefused::TooMany("6 a minute".into())));
        let err = busy.send(&Caller::new("p"), note("t")).unwrap().unwrap();
        assert_eq!(err.code, TOO_MANY);
        let (off, _) = host(Some(|| NoteRefused::Unavailable("no worker".into())));
        let err = off.send(&Caller::new("p"), note("t")).unwrap().unwrap();
        assert_eq!(err.code, UNAVAILABLE);
    }

    #[test]
    fn a_folder_plugin_shows_nothing() {
        let (host, shown) = host(None);
        let caller = Caller {
            origin: h7_lua::Origin::Folder("/repo".into()),
            ..Caller::new("p")
        };
        let err = host.send(&caller, note("t")).unwrap().unwrap();
        assert_eq!(err.code, UNAVAILABLE);
        assert!(shown.lock().unwrap().is_empty());
    }
}
