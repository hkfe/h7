//! AgentTunnel in the TUI: what `tunnel.activity` tells about sessions this
//! window may not follow (the switcher's badges), the `/inbox` list and the
//! `/tunnel` overlay.

use std::collections::{HashMap, HashSet};

use h7_protocol::tunnel::{
    AcceptPolicy, MessageKind, RecentMessage, StoredEnvelope, TunnelActivity, TunnelStatusKind, Via,
};

use super::glyphs::Glyphs;
use super::popup::{Entry, Lead, LeadStyle};
use super::theme::Tone;
use super::transcript::{display_width, peer_label, sanitize, truncate};

/// The most messages the book keeps per kind; older ones are forgotten.
const KEPT: usize = 1_000;

/// What this window knows of tunnel traffic from `tunnel.activity`.
#[derive(Debug, Default, Clone)]
pub struct TunnelBook {
    /// Inbox messages not read yet, by the id of the session they wait in.
    unread: HashMap<String, HashSet<String>>,
    /// Open asks: message id -> (asking session id, target address).
    asks: HashMap<String, (String, String)>,
}

impl TunnelBook {
    /// Takes one `tunnel.activity`.
    pub fn note(&mut self, activity: &TunnelActivity) {
        if let Some(target) = activity.to.strip_prefix("session:")
            && activity.via == Some(Via::Inbox)
            && activity.status == TunnelStatusKind::Delivered
        {
            let ids = self.unread.entry(target.to_owned()).or_default();
            if ids.len() < KEPT {
                ids.insert(activity.id.clone());
            }
        }
        if matches!(
            activity.status,
            TunnelStatusKind::Read | TunnelStatusKind::Answered
        ) {
            for ids in self.unread.values_mut() {
                ids.remove(&activity.id);
            }
        }
        if activity.kind == MessageKind::Ask
            && let Some(asker) = activity.from.strip_prefix("session:")
        {
            match activity.status {
                TunnelStatusKind::Sent | TunnelStatusKind::Delivered | TunnelStatusKind::Held => {
                    if self.asks.len() < KEPT {
                        self.asks
                            .insert(activity.id.clone(), (asker.to_owned(), activity.to.clone()));
                    }
                }
                TunnelStatusKind::Read => {}
                _ => {
                    self.asks.remove(&activity.id);
                }
            }
        }
    }

    /// Unread inbox messages in session `id`.
    pub fn unread(&self, id: &str) -> usize {
        self.unread.get(id).map_or(0, HashSet::len)
    }

    /// Marks every inbox message of session `id` read (its inbox was shown).
    pub fn read_all(&mut self, id: &str) {
        self.unread.remove(id);
    }

    /// The target session session `id` waits on in an ask, if any.
    pub fn waiting_on(&self, id: &str) -> Option<&str> {
        self.asks
            .values()
            .find(|(asker, _)| asker == id)
            .and_then(|(_, to)| to.strip_prefix("session:"))
    }

    /// The switcher's badges for session `id`: `✉2 →3f2a `, or nothing.
    pub fn badges(&self, id: &str, g: &Glyphs) -> String {
        let mut out = String::new();
        let unread = self.unread(id);
        if unread > 0 {
            let mail = if g.is_ascii() { "@" } else { "\u{2709}" };
            out.push_str(&format!("{mail}{unread} "));
        }
        if let Some(target) = self.waiting_on(id) {
            let short: String = target.chars().take(4).collect();
            out.push_str(&format!("{}{} ", g.arrow, sanitize(&short)));
        }
        out
    }
}

/// `/tell <session|@role> <text>`: the target and the text, if both are there.
pub fn parse_tell(args: &str) -> Option<(&str, &str)> {
    let (to, text) = args.trim().split_once(char::is_whitespace)?;
    let text = text.trim();
    (!to.is_empty() && !text.is_empty()).then_some((to, text))
}

/// What `/tunnel <args>` asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TunnelCommand {
    /// The overlay of recent messages.
    Recent,
    /// `/tunnel accept <policy>`: who may start turns in this session.
    Accept(AcceptPolicy),
}

/// Reads `/tunnel`'s arguments; Err holds the usage line.
pub fn parse_tunnel(args: &str) -> Result<TunnelCommand, &'static str> {
    const USAGE: &str = "usage: /tunnel, or /tunnel accept open|ask|closed";
    let words: Vec<&str> = args.split_whitespace().collect();
    match words.as_slice() {
        [] => Ok(TunnelCommand::Recent),
        ["accept", policy] => match *policy {
            "open" => Ok(TunnelCommand::Accept(AcceptPolicy::Open)),
            "ask" => Ok(TunnelCommand::Accept(AcceptPolicy::Ask)),
            "closed" => Ok(TunnelCommand::Accept(AcceptPolicy::Closed)),
            _ => Err(USAGE),
        },
        _ => Err(USAGE),
    }
}

/// The word of an accept policy.
pub fn policy_word(policy: AcceptPolicy) -> &'static str {
    match policy {
        AcceptPolicy::Open => "open",
        AcceptPolicy::Ask => "ask",
        AcceptPolicy::Closed => "closed",
    }
}

fn kind_word(kind: MessageKind) -> &'static str {
    match kind {
        MessageKind::Tell => "tell",
        MessageKind::Ask => "ask",
        MessageKind::Reply => "reply",
        MessageKind::System => "system",
        MessageKind::Unknown => "message",
    }
}

fn status_word(status: TunnelStatusKind) -> &'static str {
    match status {
        TunnelStatusKind::Sent => "sent",
        TunnelStatusKind::Delivered => "delivered",
        TunnelStatusKind::Read => "read",
        TunnelStatusKind::Answered => "answered",
        TunnelStatusKind::Held => "held",
        TunnelStatusKind::Refused => "refused",
        TunnelStatusKind::Expired => "expired",
        TunnelStatusKind::Unknown => "?",
    }
}

/// One line of a body: its first, without control characters.
fn first_line(text: &str) -> String {
    sanitize(text.lines().next().unwrap_or(""))
}

/// The `/inbox` list: newest first, unread behind a dot. A row whose
/// sender is a session carries its id as the tag (Enter opens it).
pub fn inbox_entries(messages: &[StoredEnvelope], roles: &HashMap<String, String>) -> Vec<Entry> {
    messages
        .iter()
        .rev()
        .map(|stored| {
            let e = &stored.envelope;
            let mut detail = kind_word(e.kind).to_owned();
            if let Some(subject) = &e.subject {
                detail.push_str(&format!("  re: {}", sanitize(subject)));
            }
            detail.push_str(&format!("  {}", first_line(&e.body)));
            let session = e.from.strip_prefix("session:");
            Entry {
                label: peer_label(&e.from, roles),
                detail,
                tag: session.unwrap_or_default().to_owned(),
                current: false,
                disabled: session.is_none().then(|| "not a session".to_owned()),
                danger: false,
                lead: vec![Lead {
                    text: if stored.read { "  " } else { "\u{25cf} " }.to_owned(),
                    style: LeadStyle::Tone(Tone::Accent),
                }],
                tag_tone: None,
            }
        })
        .collect()
}

/// The `/tunnel` overlay's lines, newest first: `who → whom  kind  status
/// re: subject`, each cut to `width` cells.
pub fn recent_lines(
    messages: &[RecentMessage],
    roles: &HashMap<String, String>,
    width: usize,
    g: &Glyphs,
) -> Vec<String> {
    let names: Vec<(String, String)> = messages
        .iter()
        .map(|m| {
            (
                peer_label(&m.envelope.from, roles),
                peer_label(&m.envelope.to, roles),
            )
        })
        .collect();
    let from_width = names
        .iter()
        .map(|(f, _)| display_width(f))
        .max()
        .unwrap_or(0);
    let to_width = names
        .iter()
        .map(|(_, t)| display_width(t))
        .max()
        .unwrap_or(0);
    let pad = |text: &str, cells: usize| {
        let mut text = text.to_owned();
        text.push_str(&" ".repeat(cells.saturating_sub(display_width(&text))));
        text
    };
    messages
        .iter()
        .zip(&names)
        .rev()
        .map(|(m, (from, to))| {
            let mut line = format!(
                "{} {} {}  {:<6} {:<9}",
                pad(from, from_width),
                g.arrow,
                pad(to, to_width),
                kind_word(m.envelope.kind),
                status_word(m.status),
            );
            match &m.envelope.subject {
                Some(subject) => line.push_str(&format!(" re: {}", sanitize(subject))),
                None => line.push_str(&format!(" {}", first_line(&m.envelope.body))),
            }
            truncate(line.trim_end(), width, g)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;
    use crate::tui::glyphs::UNICODE;
    use h7_protocol::tunnel::Envelope;

    fn activity(
        id: &str,
        from: &str,
        to: &str,
        kind: MessageKind,
        via: Option<Via>,
        status: TunnelStatusKind,
    ) -> TunnelActivity {
        TunnelActivity {
            id: id.into(),
            from: from.into(),
            to: to.into(),
            kind,
            subject: None,
            via,
            status,
        }
    }

    fn envelope(
        from: &str,
        to: &str,
        kind: MessageKind,
        subject: Option<&str>,
        body: &str,
    ) -> Envelope {
        Envelope {
            id: "msg_1".into(),
            from: from.into(),
            to: to.into(),
            kind,
            reply_to: None,
            correlation: "msg_1".into(),
            hop: 1,
            subject: subject.map(str::to_owned),
            body: body.into(),
            data: None,
            auto: false,
            sent_at_ms: 0,
        }
    }

    #[test]
    fn the_book_counts_unread_inbox_messages_and_open_asks() {
        let mut book = TunnelBook::default();
        let g = &UNICODE;
        assert_eq!(book.badges("b1", g), "");
        for id in ["m1", "m2"] {
            book.note(&activity(
                id,
                "session:a1",
                "session:b1",
                MessageKind::Tell,
                Some(Via::Inbox),
                TunnelStatusKind::Delivered,
            ));
        }
        // A turn delivery is no inbox message.
        book.note(&activity(
            "m3",
            "session:a1",
            "session:b1",
            MessageKind::Tell,
            Some(Via::Turn),
            TunnelStatusKind::Delivered,
        ));
        assert_eq!(book.unread("b1"), 2);
        book.note(&activity(
            "m1",
            "session:a1",
            "session:b1",
            MessageKind::Tell,
            None,
            TunnelStatusKind::Read,
        ));
        assert_eq!(book.unread("b1"), 1);

        book.note(&activity(
            "q1",
            "session:a1",
            "session:3f2a99",
            MessageKind::Ask,
            Some(Via::Turn),
            TunnelStatusKind::Delivered,
        ));
        assert_eq!(book.waiting_on("a1"), Some("3f2a99"));
        assert_eq!(book.badges("a1", g), "\u{2192}3f2a ");
        assert_eq!(book.badges("b1", g), "\u{2709}1 ");
        book.note(&activity(
            "q1",
            "session:a1",
            "session:3f2a99",
            MessageKind::Ask,
            None,
            TunnelStatusKind::Answered,
        ));
        assert_eq!(book.waiting_on("a1"), None);
        book.read_all("b1");
        assert_eq!(book.unread("b1"), 0);
    }

    #[test]
    fn tell_and_tunnel_arguments_are_read_strictly() {
        assert_eq!(
            parse_tell("@reviewer look at it"),
            Some(("@reviewer", "look at it"))
        );
        assert_eq!(parse_tell("3f2a"), None);
        assert_eq!(parse_tell(""), None);
        assert_eq!(parse_tunnel(""), Ok(TunnelCommand::Recent));
        assert_eq!(
            parse_tunnel("accept ask"),
            Ok(TunnelCommand::Accept(AcceptPolicy::Ask))
        );
        assert!(parse_tunnel("accept maybe").is_err());
        assert!(parse_tunnel("nope").is_err());
    }

    #[test]
    fn inbox_rows_open_their_sender_and_recent_lines_say_who_to_whom() {
        let roles = HashMap::from([("3f2a99".to_owned(), "reviewer".to_owned())]);
        let stored = vec![
            StoredEnvelope {
                envelope: envelope(
                    "session:3f2a99",
                    "session:b1",
                    MessageKind::Ask,
                    Some("verdict"),
                    "approve?\nmore",
                ),
                read: false,
                answered: false,
            },
            StoredEnvelope {
                envelope: envelope("plugin:ci", "session:b1", MessageKind::Tell, None, "green"),
                read: true,
                answered: false,
            },
        ];
        let entries = inbox_entries(&stored, &roles);
        assert_eq!(entries[0].label, "plugin:ci");
        assert!(entries[0].disabled.is_some());
        assert_eq!(entries[1].label, "reviewer\u{b7}3f2a");
        assert_eq!(entries[1].tag, "3f2a99");
        assert_eq!(entries[1].lead[0].text, "\u{25cf} ");
        assert_eq!(entries[0].lead[0].text, "  ");
        assert_eq!(entries[1].detail, "ask  re: verdict  approve?");

        let recent = vec![RecentMessage {
            envelope: envelope("session:3f2a99", "user", MessageKind::Reply, None, "yes"),
            status: TunnelStatusKind::Delivered,
            via: Some(Via::Turn),
        }];
        assert_eq!(
            recent_lines(&recent, &roles, 80, &UNICODE),
            ["reviewer\u{b7}3f2a \u{2192} user  reply  delivered yes"]
        );
    }
}
