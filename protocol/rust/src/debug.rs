//! The debug tap: what a client granted `debug` can watch the server do.
//! `debug.tap` starts a stream of `tap` messages, each one [`TapRecord`];
//! a [`TapFilter`] picks which. `h7 debug` prints them, and records them
//! to a file as JSON lines.

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::ClientKind;

/// One thing the server did, as the tap shows it.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TapRecord {
    /// Unix time in microseconds.
    pub ts_us: u64,
    pub kind: TapKind,
    /// The connection it concerns, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conn: Option<u64>,
    /// That connection's declared kind, once it said hello.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub client_kind: Option<ClientKind>,
    /// The thread it concerns, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<String>,
    /// The line's length on the wire, before the body was cut.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes: Option<u64>,
    /// The body may hold what a person typed or what Claude said: never
    /// shared without review.
    #[serde(default)]
    pub sensitive: bool,
    /// The message (for `wire_*`), or what happened. At most 32 KiB as
    /// JSON: long strings are cut, and secrets and image data replaced.
    #[cfg_attr(test, ts(type = "unknown"))]
    pub body: Value,
}

/// What a record is.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TapKind {
    /// A line a client sent.
    WireIn,
    /// A line the server queued for a client.
    WireOut,
    /// A connection came, said hello or went.
    Life,
    /// A line of `server.log`.
    Log,
    /// Records this tapper missed (`body.lost`): it read too slowly.
    Lost,
    /// A line H7 wrote to a `claude` process (`body.pid`, `body.line`).
    ClaudeIn,
    /// A line a `claude` process printed on stdout.
    ClaudeOut,
    /// A line a `claude` process printed on stderr.
    ClaudeErr,
    /// A plugin ran (`body.type` `plugin.event`, `plugin.key`,
    /// `plugin.call`, `plugin.timer`, `plugin.approval`, with `ms`), or
    /// failed (`plugin.error`) or overran its budget (`plugin.overrun`).
    Plugin,
    /// A lock was taken and let go (`body.type` `lock.held`, with `lock`,
    /// `site` (`file:line`), `wait_ns` and `hold_ns`).
    Lock,
    /// A kind this build does not know.
    #[serde(other)]
    Other,
}

impl TapKind {
    /// A line to or from a `claude` process: a tapper gets these only
    /// when its filter names them, as every streamed token is one.
    pub fn is_claude(self) -> bool {
        matches!(
            self,
            TapKind::ClaudeIn | TapKind::ClaudeOut | TapKind::ClaudeErr
        )
    }

    /// A kind a tapper gets only when its filter names it: Claude's lines,
    /// plugin entries and lock holds, which can come many times a second.
    pub fn opt_in(self) -> bool {
        self.is_claude() || matches!(self, TapKind::Plugin | TapKind::Lock)
    }

    pub fn as_str(self) -> &'static str {
        match self {
            TapKind::WireIn => "wire_in",
            TapKind::WireOut => "wire_out",
            TapKind::Life => "life",
            TapKind::Log => "log",
            TapKind::Lost => "lost",
            TapKind::ClaudeIn => "claude_in",
            TapKind::ClaudeOut => "claude_out",
            TapKind::ClaudeErr => "claude_err",
            TapKind::Plugin => "plugin",
            TapKind::Lock => "lock",
            TapKind::Other => "other",
        }
    }
}

/// Which records a tapper gets. An empty list allows everything, but the
/// opt-in kinds (Claude's own lines, `plugin` and `lock`) come only when
/// `kinds` names them. Each list that is not empty must match, except
/// that `conns`, `client_kinds` and `sessions` do not apply to `lock`
/// records (see [`TapFilter::matches`]).
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TapFilter {
    #[serde(default)]
    pub kinds: Vec<TapKind>,
    /// Connection numbers (`hello_ok.conn`).
    #[serde(default)]
    pub conns: Vec<u64>,
    #[serde(default)]
    pub client_kinds: Vec<ClientKind>,
    /// Thread ids.
    #[serde(default)]
    pub sessions: Vec<String>,
    /// Globs over the body's `type` (`session.*`, `*error*`); `*` is any
    /// run of characters.
    #[serde(default)]
    pub types: Vec<String>,
    /// The tapper's own connection too (left out unless set).
    #[serde(default)]
    pub include_self: bool,
}

impl TapFilter {
    /// Whether this filter names any of Claude's own lines.
    pub fn wants_claude(&self) -> bool {
        self.kinds.iter().any(|k| k.is_claude())
    }

    /// Whether this filter names `kind`.
    pub fn wants(&self, kind: TapKind) -> bool {
        self.kinds.contains(&kind)
    }

    /// Whether `record` passes, for the tapper on connection `me`. A
    /// `lost` record always passes: the tapper must know it missed some.
    /// A `lock` record is about the whole server, not a connection or a
    /// thread, so the connection, client kind and thread filters do not
    /// apply to it: `--kind wire,lock --conn 3` is conn 3's lines and
    /// every lock hold.
    pub fn matches(&self, record: &TapRecord, me: Option<u64>) -> bool {
        if record.kind == TapKind::Lost {
            return true;
        }
        if !self.include_self && me.is_some() && record.conn == me {
            return false;
        }
        if (!self.kinds.is_empty() || record.kind.opt_in()) && !self.kinds.contains(&record.kind) {
            return false;
        }
        if record.kind == TapKind::Lock {
            return self.types_match(record);
        }
        if !self.conns.is_empty() && !record.conn.is_some_and(|c| self.conns.contains(&c)) {
            return false;
        }
        if !self.client_kinds.is_empty()
            && !(record.client_kind).is_some_and(|k| self.client_kinds.contains(&k))
        {
            return false;
        }
        if !self.sessions.is_empty()
            && !(record.session.as_ref()).is_some_and(|s| self.sessions.contains(s))
        {
            return false;
        }
        self.types_match(record)
    }

    /// Whether the body's `type` matches a `types` glob, if there are any.
    fn types_match(&self, record: &TapRecord) -> bool {
        if self.types.is_empty() {
            return true;
        }
        let kind = record
            .body
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("");
        self.types.iter().any(|glob| glob_matches(glob, kind))
    }
}

/// `*` matches any run of characters (none too); everything else matches
/// itself.
pub fn glob_matches(glob: &str, text: &str) -> bool {
    let parts: Vec<&str> = glob.split('*').collect();
    if parts.len() == 1 {
        return glob == text;
    }
    let (first, last) = (parts[0], parts[parts.len() - 1]);
    if !text.starts_with(first) || text.len() < first.len() + last.len() {
        return false;
    }
    let mut rest = &text[first.len()..];
    for middle in &parts[1..parts.len() - 1] {
        match rest.find(middle) {
            Some(at) => rest = &rest[at + middle.len()..],
            None => return false,
        }
    }
    rest.ends_with(last)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use serde_json::json;

    use super::*;

    fn record(kind: TapKind, conn: Option<u64>, body: Value) -> TapRecord {
        TapRecord {
            ts_us: 1,
            kind,
            conn,
            client_kind: conn.map(|_| ClientKind::Tui),
            session: body["session_id"].as_str().map(String::from),
            bytes: None,
            sensitive: false,
            body,
        }
    }

    #[test]
    fn globs() {
        assert!(glob_matches("session.*", "session.open"));
        assert!(glob_matches("*error*", "error"));
        assert!(glob_matches("*error*", "an_error_here"));
        assert!(glob_matches("*", ""));
        assert!(glob_matches("ok", "ok"));
        assert!(!glob_matches("ok", "okay"));
        assert!(!glob_matches("session.*", "sessions.list"));
        assert!(glob_matches("a*b*c", "abc"));
        assert!(!glob_matches("a*b*c", "acb"));
        assert!(!glob_matches("ab*ba", "aba"));
    }

    #[test]
    fn every_list_that_is_set_must_match() {
        let open = record(
            TapKind::WireIn,
            Some(3),
            json!({"type":"session.open","session_id":"s1-2"}),
        );
        assert!(TapFilter::default().matches(&open, Some(9)));
        let filter = TapFilter {
            kinds: vec![TapKind::WireIn],
            conns: vec![3],
            client_kinds: vec![ClientKind::Tui],
            sessions: vec!["s1-2".into()],
            types: vec!["session.*".into()],
            include_self: false,
        };
        assert!(filter.matches(&open, Some(9)));
        let other = TapFilter {
            sessions: vec!["s9-9".into()],
            ..filter.clone()
        };
        assert!(!other.matches(&open, Some(9)));
        let out = TapFilter {
            kinds: vec![TapKind::WireOut],
            ..filter.clone()
        };
        assert!(!out.matches(&open, Some(9)));
        let debug = TapFilter {
            client_kinds: vec![ClientKind::Debug],
            ..filter
        };
        assert!(!debug.matches(&open, Some(9)));
    }

    #[test]
    fn the_tapper_is_left_out_unless_asked_and_lost_always_passes() {
        let mine = record(TapKind::WireIn, Some(9), json!({"type":"sessions.list"}));
        assert!(!TapFilter::default().matches(&mine, Some(9)));
        let me_too = TapFilter {
            include_self: true,
            ..TapFilter::default()
        };
        assert!(me_too.matches(&mine, Some(9)));
        let lost = record(TapKind::Lost, None, json!({"lost": 3}));
        let narrow = TapFilter {
            conns: vec![1],
            ..TapFilter::default()
        };
        assert!(narrow.matches(&lost, Some(9)));
    }

    #[test]
    fn claude_lines_pass_only_a_filter_that_names_them() {
        let out = record(TapKind::ClaudeOut, None, json!({"type":"result"}));
        assert!(!TapFilter::default().matches(&out, None));
        assert!(!TapFilter::default().wants_claude());
        let named = TapFilter {
            kinds: vec![TapKind::ClaudeOut],
            ..TapFilter::default()
        };
        assert!(named.wants_claude());
        let plugin = record(TapKind::Plugin, None, json!({"type":"plugin.event"}));
        assert!(!TapFilter::default().matches(&plugin, None));
        assert!(!named.wants(TapKind::Plugin));
        assert!(named.matches(&out, None));
        let wire = TapFilter {
            kinds: vec![TapKind::WireIn],
            ..TapFilter::default()
        };
        assert!(!wire.matches(&out, None));
    }

    #[test]
    fn lock_records_pass_only_a_filter_that_names_them() {
        let held = record(TapKind::Lock, None, json!({"type":"lock.held"}));
        assert!(TapKind::Lock.opt_in());
        assert!(!TapFilter::default().matches(&held, None));
        let named = TapFilter {
            kinds: vec![TapKind::Lock],
            ..TapFilter::default()
        };
        assert!(named.wants(TapKind::Lock));
        assert!(named.matches(&held, None));
        assert_eq!(serde_json::to_value(TapKind::Lock).unwrap(), "lock");
        assert_eq!(TapKind::Lock.as_str(), "lock");
    }

    #[test]
    fn lock_records_ignore_the_connection_client_and_thread_filters() {
        let held = record(TapKind::Lock, None, json!({"type":"lock.held"}));
        let narrowed = TapFilter {
            kinds: vec![TapKind::Lock, TapKind::WireIn],
            conns: vec![3],
            client_kinds: vec![ClientKind::Tui],
            sessions: vec!["s1-1".into()],
            ..TapFilter::default()
        };
        assert!(narrowed.matches(&held, None));
        // The other kinds are still narrowed.
        let other = record(TapKind::WireIn, Some(4), json!({"type":"x"}));
        assert!(!narrowed.matches(&other, None));
        // A type glob still applies.
        let typed = TapFilter {
            types: vec!["plugin.*".into()],
            ..narrowed
        };
        assert!(!typed.matches(&held, None));
    }

    #[test]
    fn a_record_round_trips_and_an_unknown_kind_is_other() {
        let r = record(TapKind::Life, Some(1), json!({"event":"hello"}));
        let text = serde_json::to_string(&r).unwrap();
        assert_eq!(serde_json::from_str::<TapRecord>(&text).unwrap(), r);
        let newer: TapRecord =
            serde_json::from_value(json!({"ts_us":5,"kind":"teleport","body":{}})).unwrap();
        assert_eq!(newer.kind, TapKind::Other);
        assert!(!newer.sensitive);
    }
}
