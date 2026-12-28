//! What the page may send on an H7 0.6 link. The core does not trust the
//! page: each envelope it writes is read here first, by kind, by the
//! address it goes to on this node, and for calls by the method or remote
//! it names. Only what the app uses passes; the rest is refused with
//! `h7/denied`, as the server would refuse it.
//!
//! Some calls are read further: `commands.run` passes only the built-in
//! commands the page runs (never `/plugin install`, `update`, `remove` or
//! `reload`), an answer is never a lasting one (an `always:` rule, a
//! plugin's install), and `thread.close` passes only for a thread this
//! window follows. An answer counts only to an ask or prompt the server
//! sent on this link, and not in its first second (`asks.rs`). The system
//! dialogs of the 0.5 gate for lasting changes are not here yet: see the
//! README.

use std::collections::HashSet;
use std::time::Instant;

use crate::wire::asks::Asks;
use crate::wire::pb::{self, Target, kind};

/// The handshake's address (sdk/ts/src/wire/handshake.ts HANDSHAKE_ADDR).
pub const HANDSHAKE: &str = "h7://_/_/wire/handshake";

/// The mode the app never sets (the 0.5 gate's rule, kept).
const NO_APPROVALS: &str = "bypasspermissions";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    /// Refused: the page hears `h7/denied` with this reason.
    Refuse(String),
    /// Answered by the core as the server would: the call fails with this
    /// code and message (a line that names no built-in command).
    Fail(&'static str, String),
}

/// What the gate knows of its link: the threads whose log this window
/// follows (`gateway.log` streams it opened), and what waits for an answer
/// in them and in the tree.
#[derive(Debug, Default)]
pub struct Seen {
    pub threads: HashSet<String>,
    pub asks: Asks,
}

/// The prefix of a lasting answer: allow, and keep the rule
/// (server/threads approve.rs `ALWAYS`).
const ALWAYS: &str = "always:";

/// What a plugin's install prompt is answered with to go ahead, and the
/// start of its id (server/plugins/host consent.rs, service.rs).
const INSTALL: &str = "install";
const INSTALL_PROMPT: &str = "install-";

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
            "send"
                | "steer"
                | "approve"
                | "answer_question"
                | "interrupt"
                | "remove_context"
                | "close"
        ),
        _ => false,
    }
}

/// Checks one envelope of the page's, after the handshake, on a link to
/// `node` (`h7://<owner>/<node>`), at `now`.
pub fn check(node: &str, env: &pb::Envelope<'_>, seen: &Seen, now: Instant) -> Verdict {
    match env.kind {
        // Link control and the ends of streams the page opened.
        kind::ACK | kind::BUSY | kind::CANCEL | kind::STREAM_CLOSE => Verdict::Pass,
        kind::CALL | kind::STREAM_OPEN | kind::STREAM_CHUNK => checked(node, env, seen, now),
        other => refuse(format!("the app sends no envelope of kind {other}")),
    }
}

/// The thread whose log a passed envelope opens (`gateway.log`, thread = 1).
pub fn follows(node: &str, env: &pb::Envelope<'_>) -> Option<String> {
    if env.kind != kind::STREAM_OPEN {
        return None;
    }
    let at = on_node(node, env.to)?;
    match (at.as_slice(), pb::target(env.payload).ok()?) {
        (["gateway", "main"], Target::Method("log")) => {
            let args = pb::args(env.payload).ok()?;
            pb::text_at(args, 1).ok().map(str::to_string)
        }
        _ => None,
    }
}

fn checked(node: &str, env: &pb::Envelope<'_>, seen: &Seen, now: Instant) -> Verdict {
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
    let read = |what: &str, n: u64| match pb::args(env.payload).and_then(|a| pb::text_at(a, n)) {
        Ok(text) => Ok(text),
        Err(pb::Bad(why)) => Err(refuse(format!("an unreadable {what}: {why}"))),
    };
    // Not answered before it came up, nor in its first second.
    let when = |open: Result<(), &str>, verdict: Verdict| match (open, verdict) {
        (Err(why), Verdict::Pass) => refuse(why),
        (_, verdict) => verdict,
    };
    let verdict = match (at.as_slice(), target) {
        (["svc", "catalog"], _) => return select(env.payload),
        (["svc", "commands"], Target::Method("run")) => read("command", 1).map(command),
        (["gateway", "main"], Target::Remote("gateway.answer_prompt")) => {
            match (read("answer", 1), read("answer", 2)) {
                (Ok(prompt), Ok(said)) => Ok(when(
                    seen.asks.prompt_open(prompt, now),
                    answer(prompt, said),
                )),
                (Err(bad), _) | (_, Err(bad)) => Err(bad),
            }
        }
        (["thread", ..], Target::Method("approve")) => {
            match (read("approval", 1), read("approval", 2)) {
                (Ok(request), Ok(said)) => {
                    Ok(when(seen.asks.ask(env.to, request, now), answer("", said)))
                }
                (Err(bad), _) | (_, Err(bad)) => Err(bad),
            }
        }
        (["thread", ..], Target::Method("answer_question")) => read("answer", 1)
            .map(|request| when(seen.asks.ask(env.to, request, now), Verdict::Pass)),
        (["thread", ..], Target::Method("close")) if !seen.threads.contains(env.to) => {
            Ok(refuse("the app closes only a thread this window has open"))
        }
        _ => Ok(Verdict::Pass),
    };
    verdict.unwrap_or_else(|bad| bad)
}

/// `commands.run`: the built-in commands the page runs, and no change to
/// the plugins. A line that names no built-in is answered as the server
/// answers it, so the page sends it to the thread.
fn command(line: &str) -> Verdict {
    let line = line.trim();
    let line = line.strip_prefix('/').unwrap_or(line);
    let words: Vec<String> = line
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .collect();
    let words: Vec<&str> = words.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["help" | "quit" | "version"] | ["log", ..] => Verdict::Pass,
        ["plugin" | "plugins"] | ["plugin" | "plugins", "list" | "log", ..] => Verdict::Pass,
        ["help" | "quit" | "version" | "plugin" | "plugins", ..] => {
            refuse(format!("the app does not run /{line}"))
        }
        [name, ..] => Verdict::Fail(
            "h7/command_unknown",
            format!("/{name} is not a built-in command"),
        ),
        [] => refuse("an empty command"),
    }
}

/// An answer to an ask: never a lasting one. `prompt` is the prompt's
/// address, when the answer goes to one.
fn answer(prompt: &str, said: &str) -> Verdict {
    let said = said.trim();
    let id = prompt.rsplit('/').next().unwrap_or_default();
    if said
        .get(..ALWAYS.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(ALWAYS))
    {
        return refuse("the app does not keep a rule from an answer yet");
    }
    if said.eq_ignore_ascii_case(INSTALL) || (id.starts_with(INSTALL_PROMPT) && said != "cancel") {
        return refuse("the app does not say yes to a plugin's install");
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

    use std::time::Duration;

    use super::*;
    use crate::wire::asks::tests::{hear, log, tree};
    use crate::wire::pb::{Out, encode, envelope};

    const NODE: &str = "h7://ann/box";
    const ID: [u8; 16] = [1; 16];

    fn call(kind: u64, to: &str, target_field: u64, name: &str, args: &[u8]) -> Verdict {
        call_seen(kind, to, target_field, name, args, &Seen::default())
    }

    fn call_seen(
        kind: u64,
        to: &str,
        target_field: u64,
        name: &str,
        args: &[u8],
        seen: &Seen,
    ) -> Verdict {
        call_at(kind, to, target_field, name, args, seen, Instant::now())
    }

    fn call_at(
        kind: u64,
        to: &str,
        target_field: u64,
        name: &str,
        args: &[u8],
        seen: &Seen,
        now: Instant,
    ) -> Verdict {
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
        check(NODE, &envelope(&bytes).unwrap(), seen, now)
    }

    fn method(to: &str, name: &str) -> Verdict {
        call(kind::CALL, &format!("{NODE}/{to}"), 1, name, &[])
    }

    #[test]
    fn what_the_app_calls_passes() {
        for (to, name) in [
            ("svc/threads", "list"),
            ("svc/threads", "create"),
            ("svc/backends", "list"),
            ("thread/7", "send"),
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
    }

    #[test]
    fn anything_else_is_refused() {
        for (to, name) in [
            ("svc/threads", "delete"),
            ("svc/catalog", "set_plugin_options"),
            ("svc/exec", "run"),
            ("svc/files", "write"),
            ("svc/secrets", "get"),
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

    /// A request of string fields, by number.
    fn strings(fields: &[(u64, &str)]) -> Vec<u8> {
        let mut out = Vec::new();
        for (n, v) in fields {
            crate::wire::pb::put_bytes(&mut out, *n, v.as_bytes());
        }
        out
    }

    fn run(line: &str) -> Verdict {
        let to = format!("{NODE}/svc/commands");
        call(kind::CALL, &to, 1, "run", &strings(&[(1, line)]))
    }

    #[test]
    fn only_the_built_in_commands_the_app_runs_pass() {
        for line in [
            "/help",
            "/version",
            "/log 20 warn",
            "/plugin",
            "/plugin list",
            "/PLUGINS log notes",
        ] {
            assert_eq!(run(line), Verdict::Pass, "{line}");
        }
        for line in [
            "/plugin install x",
            "/plugin  Install x 1.0",
            "/plugins update",
            "/plugin remove x",
            "/plugin reload x",
            "/help me",
        ] {
            assert!(matches!(run(line), Verdict::Refuse(_)), "{line}");
        }
        // Not a built-in: answered as the server would, so the page sends
        // it to the thread.
        assert!(matches!(
            run("/review the diff"),
            Verdict::Fail("h7/command_unknown", _)
        ));
    }

    /// What the gate has heard two seconds ago: ask r1 of thread/7, its
    /// prompt and a plugin's install prompt.
    fn heard() -> Seen {
        let mut seen = Seen::default();
        let then = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        let thread = format!("{NODE}/thread/7");
        let opened = log(&thread, &[("thread.approval_needed", "r1")], false);
        hear(&mut seen.asks, &opened, then);
        for prompt in ["thread/7/prompt/p1", "svc/plugins/prompt/install-17-1"] {
            let prompt = tree(1, &format!("{NODE}/{prompt}"), "Prompt");
            hear(&mut seen.asks, &prompt, then);
        }
        seen
    }

    #[test]
    fn no_answer_is_a_lasting_one() {
        let to = format!("{NODE}/gateway/main");
        let seen = heard();
        let answer = |prompt: &str, said: &str| {
            call_seen(
                kind::CALL,
                &to,
                3,
                "gateway.answer_prompt",
                &strings(&[(1, prompt), (2, said)]),
                &seen,
            )
        };
        let ask = format!("{NODE}/thread/7/prompt/p1");
        assert_eq!(answer(&ask, "allow"), Verdict::Pass);
        assert_eq!(answer(&ask, "deny"), Verdict::Pass);
        assert!(matches!(answer(&ask, "always:session"), Verdict::Refuse(_)));
        assert!(matches!(answer(&ask, " ALWAYS:global"), Verdict::Refuse(_)));
        let install = format!("{NODE}/svc/plugins/prompt/install-17-1");
        assert!(matches!(answer(&install, "install"), Verdict::Refuse(_)));
        assert!(matches!(answer(&install, "yes"), Verdict::Refuse(_)));
        assert_eq!(answer(&install, "cancel"), Verdict::Pass);
        let approve = |decision: &str| {
            let to = format!("{NODE}/thread/7");
            call_seen(
                kind::CALL,
                &to,
                1,
                "approve",
                &strings(&[(1, "r1"), (2, decision)]),
                &seen,
            )
        };
        assert_eq!(approve("allow"), Verdict::Pass);
        assert!(matches!(approve("always:folder"), Verdict::Refuse(_)));
    }

    #[test]
    fn a_thread_is_closed_only_when_this_window_follows_it() {
        let thread = format!("{NODE}/thread/7");
        let log = strings(&[(1, &thread)]);
        let bytes = crate::wire::pb::encode(&Out {
            ver: 1,
            kind: kind::STREAM_OPEN,
            id: &ID,
            from: "h7://ann/box/client/desktop",
            to: &format!("{NODE}/gateway/main"),
            cause: &[],
            payload: &[&[0x0a, 3][..], b"log", &[0x12, log.len() as u8], &log[..]].concat(),
        });
        let open = envelope(&bytes).unwrap();
        assert_eq!(
            check(NODE, &open, &Seen::default(), Instant::now()),
            Verdict::Pass
        );
        assert_eq!(follows(NODE, &open), Some(thread.clone()));
        assert!(matches!(method("thread/7", "close"), Verdict::Refuse(_)));
        let mut seen = Seen::default();
        seen.threads.insert(thread.clone());
        let close = call_seen(kind::CALL, &thread, 1, "close", &[], &seen);
        assert_eq!(close, Verdict::Pass);
        let other = call_seen(
            kind::CALL,
            &format!("{NODE}/thread/8"),
            1,
            "close",
            &[],
            &seen,
        );
        assert!(matches!(other, Verdict::Refuse(_)));
    }

    #[test]
    fn an_answer_counts_only_to_what_came_up_a_second_ago_or_more() {
        let (mut seen, t0) = (Seen::default(), Instant::now());
        let thread = format!("{NODE}/thread/7");
        let asks = [("thread.approval_needed", "r1"), ("thread.question", "q1")];
        hear(&mut seen.asks, &log(&thread, &asks, false), t0);
        let prompt = format!("{thread}/prompt/p1");
        hear(&mut seen.asks, &tree(1, &prompt, "Prompt"), t0);
        let gateway = format!("{NODE}/gateway/main");
        let answers = [
            (&thread, 1, "approve", strings(&[(1, "r1"), (2, "allow")])),
            (&thread, 1, "answer_question", strings(&[(1, "q1")])),
            (
                &gateway,
                3,
                "gateway.answer_prompt",
                strings(&[(1, prompt.as_str()), (2, "deny")]),
            ),
        ];
        let soon = t0 + Duration::from_millis(999);
        let later = t0 + Duration::from_secs(1);
        for (to, field, name, args) in &answers {
            let at = |now| call_at(kind::CALL, to, *field, name, args, &seen, now);
            assert!(
                matches!(at(soon), Verdict::Refuse(why) if why.contains("less than a second")),
                "{name}"
            );
            assert_eq!(at(later), Verdict::Pass, "{name}");
        }
        // Nothing heard of waits for these.
        let unheard = [
            (&thread, 1, "approve", strings(&[(1, "r9"), (2, "allow")])),
            (&thread, 1, "answer_question", strings(&[(1, "q9")])),
            (
                &gateway,
                3,
                "gateway.answer_prompt",
                strings(&[(1, "h7://ann/box/thread/7/prompt/p9"), (2, "deny")]),
            ),
        ];
        for (to, field, name, args) in &unheard {
            let verdict = call_at(kind::CALL, to, *field, name, args, &seen, later);
            assert!(
                matches!(verdict, Verdict::Refuse(why) if why.contains("nothing waits")),
                "{name}"
            );
        }
    }
}
