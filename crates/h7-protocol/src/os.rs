//! OS actions for plugins on the wire (capability `os`): notifications and the clipboard. The
//! server sends `os.request` (a notification) to the window the user last used; the window does
//! it and answers with the `os.respond` method. A window that cannot read a request (a newer op)
//! answers its id with `unsupported`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum OsOp {
    Notify { title: String, body: String },
    ClipboardGet,
    ClipboardSet { text: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsRequestParams {
    pub id: u64,
    /// The plugin asking; a window may show it.
    pub plugin: String,
    #[serde(flatten)]
    pub op: OsOp,
}

/// Just the id of an `os.request`, for answering one whose op this build does not know.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub struct OsRequestId {
    pub id: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsRespondParams {
    pub id: u64,
    pub result: OsResult,
}

/// What `h7.os.*` returns to the plugin, as is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OsResult {
    pub ok: bool,
    /// The clipboard text, for `clipboard_get`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// One of `reason::*` when `ok` is false.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

impl OsResult {
    pub fn done() -> OsResult {
        OsResult {
            ok: true,
            text: None,
            reason: None,
        }
    }

    pub fn with_text(text: String) -> OsResult {
        OsResult {
            ok: true,
            text: Some(text),
            reason: None,
        }
    }

    pub fn fail(reason: &str) -> OsResult {
        OsResult {
            ok: false,
            text: None,
            reason: Some(reason.to_owned()),
        }
    }
}

/// The `reason` values.
pub mod reason {
    /// This OS, session or terminal cannot do it.
    pub const UNSUPPORTED: &str = "unsupported";
    /// It should have worked and did not.
    pub const FAILED: &str = "failed";
    /// The plugin asked too often.
    pub const RATE_LIMITED: &str = "rate_limited";
    /// No window can do it, and the server will not.
    pub const NO_WINDOW: &str = "no_window";
    /// The window did not answer in time.
    pub const TIMEOUT: &str = "timeout";
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn requests_are_flat_and_tagged_by_op() {
        let request = OsRequestParams {
            id: 7,
            plugin: "notifier".into(),
            op: OsOp::Notify {
                title: "T".into(),
                body: "B".into(),
            },
        };
        assert_eq!(
            serde_json::to_value(&request).unwrap(),
            json!({"id": 7, "plugin": "notifier", "op": "notify", "title": "T", "body": "B"})
        );
        let get: OsRequestParams =
            serde_json::from_value(json!({"id": 1, "plugin": "p", "op": "clipboard_get"})).unwrap();
        assert_eq!(get.op, OsOp::ClipboardGet);
        // A newer server's op: the request does not parse, but its id still does.
        let newer = json!({"id": 9, "plugin": "p", "op": "open_url", "url": "x"});
        assert!(serde_json::from_value::<OsRequestParams>(newer.clone()).is_err());
        assert_eq!(serde_json::from_value::<OsRequestId>(newer).unwrap().id, 9);
    }

    #[test]
    fn results_leave_out_what_they_do_not_have() {
        assert_eq!(
            serde_json::to_value(OsResult::done()).unwrap(),
            json!({"ok": true})
        );
        assert_eq!(
            serde_json::to_value(OsResult::with_text("x".into())).unwrap(),
            json!({"ok": true, "text": "x"})
        );
        assert_eq!(
            serde_json::to_value(OsResult::fail(reason::NO_WINDOW)).unwrap(),
            json!({"ok": false, "reason": "no_window"})
        );
        let back: OsResult = serde_json::from_value(json!({"ok": false})).unwrap();
        assert_eq!(
            back,
            OsResult {
                ok: false,
                text: None,
                reason: None
            }
        );
    }
}
