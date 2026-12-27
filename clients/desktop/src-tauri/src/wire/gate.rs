//! What the page may send on an H7 0.6 link. The core does not trust the
//! page: each envelope it writes is read here first, by kind, by the
//! address it goes to on this node, and for calls by the method or remote
//! it names. Only what the app uses passes; the rest is refused with
//! `h7/denied`, as the server would refuse it.
//!
//! The finer rules of the 0.5 gate (asks open a second or more, system
//! dialogs for lasting changes) are not here yet: see the README.

use crate::wire::pb::{self, Target, kind};

/// The handshake's address (sdk/ts/src/wire/handshake.ts HANDSHAKE_ADDR).
pub const HANDSHAKE: &str = "h7://_/_/wire/handshake";

/// The mode the app never sets (the 0.5 gate's rule, kept).
const NO_APPROVALS: &str = "bypasspermissions";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    Refuse(String),
}

fn refuse(why: impl Into<String>) -> Verdict {
    Verdict::Refuse(why.into())
}

/// Where an address is on `node`: `["svc", "threads"]` for
/// `h7://o/n/svc/threads`; none when it is on another node.
fn on_node<'a>(node: &str, to: &'a str) -> Option<Vec<&'a str>> {
    let rest = to.strip_prefix(node)?.strip_prefix('/')?;
    Some(rest.split('/').collect())
}

/// What the page may call, by where it goes.
fn allowed(at: &[&str], target: Target<'_>) -> bool {
    match (at, target) {
        (["gateway", "main"], Target::Method(m)) => {
            matches!(m, "attach" | "grant" | "tree" | "log" | "summary")
        }
        (["gateway", "main"], Target::Remote(r)) => {
            matches!(r, "gateway.answer_prompt" | "gateway.presence")
        }
        (["svc", "threads"], Target::Method(m)) => {
            matches!(m, "create" | "get" | "list" | "transcript")
        }
        (["svc", "commands"], Target::Method(m)) => matches!(m, "list" | "run"),
        (["svc", "backends"], Target::Method(m)) => m == "list",
        (["svc", "catalog"], Target::Method(m)) => m == "select",
        // A thread, or a subagent's thread below it.
        (["thread", _, ..], Target::Method(m)) => matches!(
            m,
            "send" | "steer" | "approve" | "answer_question" | "interrupt" | "remove_context"
        ),
        _ => false,
    }
}

/// Checks one envelope of the page's, after the handshake, on a link to
/// `node` (`h7://<owner>/<node>`).
pub fn check(node: &str, env: &pb::Envelope<'_>) -> Verdict {
    match env.kind {
        // Link control and the ends of streams the page opened.
        kind::ACK | kind::BUSY | kind::CANCEL | kind::STREAM_CLOSE => Verdict::Pass,
        kind::CALL | kind::STREAM_OPEN | kind::STREAM_CHUNK => checked(node, env),
        other => refuse(format!("the app sends no envelope of kind {other}")),
    }
}

fn checked(node: &str, env: &pb::Envelope<'_>) -> Verdict {
    let Some(at) = on_node(node, env.to) else {
        return refuse(format!("{} is not on this node", env.to));
    };
    let target = match pb::target(env.payload) {
        Ok(target) => target,
        Err(pb::Bad(why)) => return refuse(format!("an unreadable call: {why}")),
    };
    // A chunk the page writes is an event on the gateway's attach stream:
    // its presence.
    if env.kind == kind::STREAM_CHUNK {
        return match (at.as_slice(), target) {
            (["gateway", "main"], Target::Remote("presence" | "gateway.presence")) => Verdict::Pass,
            _ => refuse("the app sends no other stream data"),
        };
    }
    if !allowed(&at, target) {
        let what = match target {
            Target::Method(m) | Target::Remote(m) => m,
            Target::None => "nothing",
        };
        return refuse(format!("the app does not call {what} at {}", env.to));
    }
    if at.as_slice() == ["svc", "catalog"] {
        return select(env.payload);
    }
    Verdict::Pass
}

/// `catalog.select`: never the mode without approvals.
fn select(payload: &[u8]) -> Verdict {
    let values = pb::args(payload).and_then(pb::select_values);
    match values {
        Err(pb::Bad(why)) => refuse(format!("an unreadable select: {why}")),
        Ok(values) if values.iter().any(|v| v.eq_ignore_ascii_case(NO_APPROVALS)) => {
            refuse("the app never sets the mode without approvals")
        }
        Ok(_) => Verdict::Pass,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use crate::wire::pb::{Out, encode, envelope};

    const NODE: &str = "h7://ann/box";
    const ID: [u8; 16] = [1; 16];

    fn call(kind: u64, to: &str, target_field: u64, name: &str, args: &[u8]) -> Verdict {
        let mut payload = Vec::new();
        payload.push(((target_field << 3) | 2) as u8);
        payload.push(name.len() as u8);
        payload.extend_from_slice(name.as_bytes());
        if !args.is_empty() {
            payload.push((2 << 3) | 2);
            payload.push(args.len() as u8);
            payload.extend_from_slice(args);
        }
        let bytes = encode(&Out {
            ver: 1,
            kind,
            id: &ID,
            from: "h7://ann/box/client/desktop",
            to,
            cause: &[],
            payload: &payload,
        });
        check(NODE, &envelope(&bytes).unwrap())
    }

    fn method(to: &str, name: &str) -> Verdict {
        call(kind::CALL, &format!("{NODE}/{to}"), 1, name, &[])
    }

    #[test]
    fn what_the_app_calls_passes() {
        for (to, name) in [
            ("svc/threads", "list"),
            ("svc/threads", "create"),
            ("svc/commands", "run"),
            ("svc/backends", "list"),
            ("thread/7", "send"),
            ("thread/7", "approve"),
            ("thread/7", "answer_question"),
            ("thread/7/thread/9", "interrupt"),
        ] {
            assert_eq!(method(to, name), Verdict::Pass, "{to} {name}");
        }
        let attach = call(
            kind::STREAM_OPEN,
            &format!("{NODE}/gateway/main"),
            1,
            "attach",
            &[],
        );
        assert_eq!(attach, Verdict::Pass);
        let answer = call(
            kind::CALL,
            &format!("{NODE}/gateway/main"),
            3,
            "gateway.answer_prompt",
            &[],
        );
        assert_eq!(answer, Verdict::Pass);
    }

    #[test]
    fn anything_else_is_refused() {
        for (to, name) in [
            ("svc/threads", "delete"),
            ("svc/catalog", "set_plugin_options"),
            ("svc/exec", "run"),
            ("svc/files", "write"),
            ("svc/secrets", "get"),
            ("thread/7", "close"),
            ("thread/7", "swap_backend"),
            ("gateway/main", "nothing"),
        ] {
            assert!(
                matches!(method(to, name), Verdict::Refuse(_)),
                "{to} {name}"
            );
        }
        let elsewhere = call(kind::CALL, "h7://ann/other/svc/threads", 1, "list", &[]);
        assert!(matches!(elsewhere, Verdict::Refuse(_)));
        let reply = call(kind::REPLY, &format!("{NODE}/svc/threads"), 1, "list", &[]);
        assert!(matches!(reply, Verdict::Refuse(_)));
    }

    #[test]
    fn select_never_sets_the_mode_without_approvals() {
        let entry = |v: &str| {
            let mut e = vec![(1 << 3) | 2, 4];
            e.extend_from_slice(b"mode");
            e.push((2 << 3) | 2);
            e.push(v.len() as u8);
            e.extend_from_slice(v.as_bytes());
            let mut req = vec![(4 << 3) | 2, e.len() as u8];
            req.extend_from_slice(&e);
            req
        };
        let to = format!("{NODE}/svc/catalog");
        assert_eq!(
            call(kind::CALL, &to, 1, "select", &entry("plan")),
            Verdict::Pass
        );
        let bypass = call(kind::CALL, &to, 1, "select", &entry("bypassPermissions"));
        assert!(matches!(bypass, Verdict::Refuse(_)));
    }

    #[test]
    fn link_control_passes() {
        for k in [kind::ACK, kind::BUSY, kind::CANCEL, kind::STREAM_CLOSE] {
            assert_eq!(call(k, "h7://x/y/z/w", 1, "", &[]), Verdict::Pass);
        }
    }
}
