//! What the page may send on a link. The core does not trust the
//! page: each envelope it writes is read here first, by kind, by the
//! address it goes to on this node, and for calls by the method or remote
//! it names. Only what the app uses passes; the rest is refused with
//! `h7/denied`, as the server would refuse it.
//!
//! Some calls are read further: `commands.run` passes only the built-in
//! commands the page runs (never `/plugin install`, `update`, `remove` or
//! `reload`) and those of plugins (`commands.rs`), and `thread.close` passes only for a whole chat this
//! window follows (rename, pin and fork for any whole chat). A plugin gets
//! only what the user did in its UI (`ui_event.rs`), and a key of its own that the server lists. An answer counts only to an ask or prompt the server sent on
//! this link, and not in its first second (`asks.rs`). What outlives the
//! moment waits for the user's yes in a system dialog (`lasting.rs`): a rule
//! kept beyond the thread, a folder trusted, a plugin installed, an edited
//! input, and the first words to a thread without approvals.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Instant;

use crate::dialogs::Question;
use crate::wire::asks::{Asks, Prompt};
use crate::wire::commands;
use crate::wire::lasting::{self, ALWAYS, Said};
use crate::wire::modes::{MODE, NO_APPROVALS, Risk};
use crate::wire::pb::{self, Target, kind};
use crate::wire::ui_event;

/// The handshake's address (sdk/ts/src/wire/handshake.ts HANDSHAKE_ADDR).
pub const HANDSHAKE: &str = "h7://_/_/wire/handshake";

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    Pass,
    /// Refused: the page hears `h7/denied` with this reason.
    Refuse(String),
    /// Answered by the core as the server would: the call fails with this
    /// code and message (a line that names no built-in command).
    Fail(&'static str, String),
    /// Goes on if the user says yes to this in a system dialog.
    Confirm(Question),
}

/// What the gate knows of its link: the threads whose log this window
/// follows (`gateway.log` streams it opened), and what waits for an answer
/// in them and in the tree.
#[derive(Debug, Default)]
pub struct Seen {
    pub threads: HashSet<String>,
    pub asks: Asks,
    /// What the user said yes to, on every link.
    pub said: Arc<Said>,
}

/// The calls that give a thread's agent words, or let ones that wait go: to
/// a thread without approvals the first wait for the user's yes.
pub const WORDS: [&str; 4] = ["send", "steer", "queue_edit", "queue_send_now"];

/// What a plugin's install prompt is answered with to go ahead, and the
/// start of its id (server/plugins/host consent.rs, service.rs).
const INSTALL: &str = "install";
const INSTALL_PROMPT: &str = "install-";

/// The start of the id of a plugin's question for a consent, and its yes,
/// which the server keeps (first_use.rs, service.rs).
const CONSENT_PROMPT: &str = "consent-";
const CONSENT: &str = "allow";

/// The start of the id of the question which of a folder's settings to take
/// (server/plugins/host host.rs `ask_pack`). Its answer is a JSON list of ids.
const PACK_PROMPT: &str = "pack-";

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
        (["svc", "commands"], Target::Method(m)) => matches!(m, "list" | "run" | "stop"),
        (["svc", "backends"], Target::Method(m)) => m == "list",
        // The chats Claude Code stored itself: to list, read and go on with.
        (["svc", "history"], Target::Method(m)) => matches!(m, "list" | "read" | "open"),
        (["svc", "catalog"], Target::Method(m)) => matches!(m, "select" | "set"),
        // Stored only, never read back.
        (["svc", "secrets"], Target::Method(m)) => m == "set_plugin",
        // The lists the picker shows, and that they changed. Nothing here
        // changes an account.
        (["svc", "accounts"], Target::Method(m)) => matches!(m, "list" | "check" | "subscribe"),
        // What each login's plan has left, and that it changed.
        (["svc", "usage"], Target::Method(m)) => matches!(m, "limits" | "subscribe"),
        // The user has read a notice.
        (["svc", "notices"], Target::Method(m)) => m == "clear",
        // Of a whole chat only, never of a subagent. A name or a pin is
        // changed back as easily, and a fork is a new thread that does
        // nothing before its first message: any chat's, followed or not. A subagent's log is
        // followed too, to be read: nothing closes it.
        (
            ["thread", _],
            Target::Method("swap_backend" | "use_account" | "rename" | "pin" | "fork" | "close"),
        ) => true,
        // Only a whole chat has context chips and a queue.
        (["thread", _], Target::Method("remove_context")) => true,
        (["thread", _], Target::Method(m)) if m.starts_with("queue_") => matches!(
            m,
            "queue_edit" | "queue_move" | "queue_send_now" | "queue_withdraw"
        ),
        // A thread, or a subagent's thread below it.
        (["thread", _, ..], Target::Method(m)) => matches!(
            m,
            "send" | "steer" | "approve" | "answer_question" | "interrupt"
        ),
        // What the user did in a plugin's UI, to that plugin alone. Its
        // other methods (`command`, `invoke`, `exports`) stay closed. Or that
        // a key the server lists for it was pressed.
        (["plugin", name], Target::Method("ui_event" | "key")) => !name.is_empty(),
        _ => false,
    }
}

/// A press of a key of `plugin`'s: an action the server lists for it, on
/// no thread or one this window follows. Who asks (caller = 3) and for which
/// command (request = 4) is the gateway's to say.
fn key(plugin: &str, payload: &[u8], seen: &Seen) -> Verdict {
    let read = || {
        let args = pb::args(payload)?;
        let (action, thread) = (pb::text_at(args, 1)?, pb::text_at(args, 2)?);
        let more = !pb::bytes_at(args, 3)?.is_empty() || !pb::bytes_at(args, 4)?.is_empty();
        Ok((action, thread, more))
    };
    match read() {
        Err(pb::Bad(why)) => refuse(format!("an unreadable plugin key: {why}")),
        Ok((_, _, true)) => refuse("a plugin key says only its action and its thread"),
        Ok((action, _, _)) if !seen.asks.actions().has(plugin, action) => {
            refuse("the server lists no such key of this plugin")
        }
        Ok((_, thread, _)) if !thread.is_empty() && !seen.threads.contains(thread) => {
            refuse("a plugin key names only a thread this window has open")
        }
        Ok(_) => Verdict::Pass,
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
    // its presence, and what became of a view a plugin asked it to show
    // (intents): that it was closed, or cannot be shown.
    if env.kind == kind::STREAM_CHUNK {
        return match (at.as_slice(), target) {
            (
                ["gateway", "main"],
                Target::Remote(
                    "presence" | "gateway.presence" | "intents.closed" | "intents.decline"
                    // What the page could not read: a line in a log, at the server's rate.
                    | "report" | "diagnostics.report",
                ),
            ) => Verdict::Pass,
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
    let named = |thread: &str| {
        let (title, folder) = seen.asks.named(thread);
        lasting::thread_named(title, folder)
    };
    let verdict = match (at.as_slice(), target) {
        // id = 1, value = 2.
        (["svc", "catalog"], Target::Method("set")) => {
            match (read("setting", 1), read("setting", 2)) {
                (Ok(id), Ok(value)) => Ok(confirm(seen.asks.settings().set(id, value))),
                (Err(bad), _) | (_, Err(bad)) => Err(bad),
            }
        }
        // plugin = 1, key = 2, value = 3, which nothing here repeats.
        (["svc", "secrets"], _) => {
            match (read("secret", 1), read("secret", 2), read("secret", 3)) {
                (Ok(plugin), Ok(key), Ok(value)) => Ok(Verdict::Confirm(
                    (seen.asks.settings()).secret(plugin, key, value.is_empty()),
                )),
                (Err(bad), ..) | (_, Err(bad), _) | (.., Err(bad)) => Err(bad),
            }
        }
        (["svc", "catalog"], _) => return select(env.payload, &seen.asks),
        (["svc", "commands"], Target::Method("run")) => {
            read("command", 1).map(|line| commands::check(line, seen.asks.commands()))
        }
        (["svc", "commands"], Target::Method("stop")) => Ok(stop(env.payload, &seen.asks)),
        (["plugin", _], _) if env.kind != kind::CALL => Ok(refuse("a plugin event is one call")),
        (["plugin", name], Target::Method("key")) => Ok(key(name, env.payload, seen)),
        (["plugin", _], _) => Ok(match pb::args(env.payload) {
            Err(pb::Bad(why)) => refuse(format!("an unreadable plugin event: {why}")),
            Ok(args) => {
                ui_event::check(args, &seen.threads).map_or_else(refuse, |()| Verdict::Pass)
            }
        }),
        (["gateway", "main"], Target::Remote("gateway.answer_prompt")) => {
            match (read("answer", 1), read("answer", 2)) {
                // Not answered before it came up, nor in its first second.
                (Ok(prompt), Ok(said)) => Ok(match seen.asks.prompt_open(prompt, now) {
                    Err(why) => refuse(why),
                    Ok(open) => {
                        let thread = prompt.rsplit_once("/prompt/").map(|(t, _)| t);
                        let named = named(thread.unwrap_or(prompt));
                        answer(prompt, open, said, &named)
                    }
                }),
                (Err(bad), _) | (_, Err(bad)) => Err(bad),
            }
        }
        (["thread", ..], Target::Method("approve")) => {
            match (
                read("approval", 1),
                read("approval", 2),
                read("approval", 3),
            ) {
                (Ok(request), Ok(decision), Ok(edit)) => {
                    Ok(match seen.asks.ask(env.to, request, now) {
                        Err(why) => refuse(why),
                        Ok(_) if lasting_word(decision) => {
                            refuse("a rule is kept by the answer to the ask's prompt")
                        }
                        Ok(asked) if !edit.is_empty() => confirm(lasting::edited(
                            &asked.tool,
                            &asked.input,
                            edit,
                            &named(env.to),
                        )),
                        Ok(_) => Verdict::Pass,
                    })
                }
                (Err(bad), ..) | (_, Err(bad), _) | (.., Err(bad)) => Err(bad),
            }
        }
        (["thread", ..], Target::Method("answer_question")) => {
            read("answer", 1).map(|request| match seen.asks.ask(env.to, request, now) {
                Err(why) => refuse(why),
                Ok(_) => Verdict::Pass,
            })
        }
        // The queue shows only on a thread this window has open.
        (["thread", _], Target::Method(m))
            if m.starts_with("queue_") && !seen.threads.contains(env.to) =>
        {
            Ok(refuse(
                "the app changes the queue only of a thread this window has open",
            ))
        }
        (["thread", _], Target::Method("remove_context")) if !seen.threads.contains(env.to) => Ok(
            refuse("the app takes context only off a thread this window has open"),
        ),
        (["thread", ..], Target::Method(m))
            if WORDS.contains(&m)
                && seen.asks.without_approvals(env.to)
                && !seen.said.may_write(env.to) =>
        {
            Ok(Verdict::Confirm(lasting::no_approvals(
                env.to,
                &named(env.to),
            )))
        }
        // backend = 1; always asked, also for the agent it runs on.
        (["thread", _], Target::Method("swap_backend")) => read("agent", 1).map(|to| {
            let from = seen.asks.backend(env.to);
            Verdict::Confirm(lasting::agent(env.to, from, to, &named(env.to)))
        }),
        (["thread", _], Target::Method("use_account")) => Ok(match pb::args(env.payload) {
            Err(pb::Bad(why)) => refuse(format!("an unreadable account: {why}")),
            Ok(args) => {
                let from = seen.asks.login(env.to);
                (seen.asks.accounts()).check(args, env.to, from, &named(env.to))
            }
        }),
        (["thread", _, _, ..], Target::Method("close")) => {
            Ok(refuse("the app closes only a whole chat, never a subagent"))
        }
        (["thread", _], Target::Method("close")) if !seen.threads.contains(env.to) => {
            Ok(refuse("the app closes only a thread this window has open"))
        }
        _ => Ok(Verdict::Pass),
    };
    verdict.unwrap_or_else(|bad| bad)
}

/// `commands.stop` (if_idle = 1): never on the page's word alone.
fn stop(payload: &[u8], asks: &Asks) -> Verdict {
    let if_idle = match pb::args(payload).and_then(|args| pb::uint_at(args, 1)) {
        Ok(if_idle) => if_idle != 0,
        Err(pb::Bad(why)) => return refuse(format!("an unreadable stop: {why}")),
    };
    // One without a title by its folder: its address says nothing.
    let named = |thread| match asks.named(thread) {
        (title, _) if title != thread => title,
        (_, "") => "a chat without a name",
        (_, folder) => folder,
    };
    let working: Vec<_> = (asks.working().into_iter())
        .map(|thread| (thread, named(thread)))
        .collect();
    Verdict::Confirm(lasting::stop(&working, if_idle))
}

/// An answer `said` to the prompt at `prompt`: one of its choices, or any
/// words where the server gave none. What lasts waits for the user's yes in
/// a system dialog, typed or chosen. `named` is the thread the prompt is of.
fn answer(prompt: &str, open: &Prompt, said: &str, named: &str) -> Verdict {
    let question = open.question.as_str();
    let id = prompt.rsplit('/').next().unwrap_or_default();
    if id.starts_with(PACK_PROMPT) && prompt.contains("/svc/plugins/prompt/") {
        return pack(prompt, open, said);
    }
    match &open.choices {
        None => return refuse("the server has not said how this is answered"),
        Some(choices) if !choices.is_empty() && !choices.iter().any(|c| c == said) => {
            return refuse("this is answered with one of its choices");
        }
        Some(_) => {}
    }
    if lasting_word(said) {
        if !said.starts_with(ALWAYS) {
            return refuse("an answer that keeps a rule is written as the server offers it");
        }
        return confirm(lasting::always(prompt, question, said, named));
    }
    if said.eq_ignore_ascii_case(INSTALL) {
        if said != INSTALL || !id.starts_with(INSTALL_PROMPT) {
            return refuse("only a plugin's install prompt is answered install");
        }
        return Verdict::Confirm(lasting::install(prompt, question));
    }
    if id.starts_with(INSTALL_PROMPT) && said != "cancel" {
        return refuse("a plugin's install is answered install or cancel");
    }
    if id.starts_with(CONSENT_PROMPT) && said.trim().eq_ignore_ascii_case(CONSENT) {
        return Verdict::Confirm(lasting::consent(prompt, question));
    }
    match lasting::trust(prompt, question, said) {
        Some(asked) => Verdict::Confirm(asked),
        None => Verdict::Pass,
    }
}

/// The settings of a folder taken, `said` being the JSON list of their ids:
/// only ones the server offers, and with any the user is asked, as they hold
/// from then on. An empty list takes none.
fn pack(prompt: &str, open: &Prompt, said: &str) -> Verdict {
    let Some(offered) = &open.choices else {
        return refuse("the server has not said how this is answered");
    };
    let Ok(ids) = serde_json::from_str::<Vec<String>>(said) else {
        return refuse("a folder's settings are answered with a list");
    };
    if ids.iter().any(|id| !offered.contains(id)) {
        return refuse("this is answered with some of its choices");
    }
    if ids.is_empty() {
        return Verdict::Pass;
    }
    let taken: Vec<String> = (ids.iter())
        .map(|id| match open.words.get(id) {
            Some(words) => format!("{id}: {words}"),
            None => id.clone(),
        })
        .collect();
    Verdict::Confirm(lasting::pack(prompt, &open.question, &taken))
}

/// Whether `said` keeps a rule, written in any case.
fn lasting_word(said: &str) -> bool {
    let said = said.trim_start();
    said.get(..ALWAYS.len())
        .is_some_and(|start| start.eq_ignore_ascii_case(ALWAYS))
}

/// A rule's question, as a verdict.
fn confirm(asked: Result<Option<Question>, String>) -> Verdict {
    match asked {
        Ok(Some(question)) => Verdict::Confirm(question),
        Ok(None) => Verdict::Pass,
        Err(why) => refuse(why),
    }
}

/// `catalog.select`: never the mode without approvals; a mode that asks
/// less, or another coding agent, only after the user's yes.
fn select(payload: &[u8], asks: &Asks) -> Verdict {
    /// What a select gives: its options' values, its mode, its thread
    /// (thread = 1), its provider (provider = 2, empty for none), whether
    /// it names an account (account = 5), and whether the server is to
    /// refuse it if it changes the login (keep_login = 7).
    struct Pick<'a> {
        values: Vec<&'a str>,
        mode: Option<&'a str>,
        thread: &'a str,
        provider: &'a str,
        account: bool,
        keeps: bool,
    }
    fn read(request: &[u8]) -> Result<Pick<'_>, pb::Bad> {
        Ok(Pick {
            values: pb::select_values(request)?,
            mode: pb::select_option(request, MODE)?,
            thread: pb::text_at(request, 1)?,
            provider: pb::text_at(request, 2)?,
            // Also an empty one: it names the main login.
            account: pb::fields(request)?.iter().any(|(field, _)| *field == 5),
            keeps: pb::uint_at(request, 7)? != 0,
        })
    }
    let pick = match pb::args(payload).and_then(read) {
        Err(pb::Bad(why)) => return refuse(format!("an unreadable select: {why}")),
        Ok(pick) => pick,
    };
    let Pick {
        values,
        mode,
        thread,
        provider,
        account,
        keeps,
    } = pick;
    if account {
        // Only `use_account` says in its dialog which one, and whose text
        // goes there.
        return refuse("the app changes a chat's account only with /account");
    }
    if values.iter().any(|v| v.eq_ignore_ascii_case(NO_APPROVALS))
        || mode.is_some_and(|mode| asks.modes().bypass(mode))
    {
        return refuse("the app never sets the mode without approvals");
    }
    let named = || {
        let (title, folder) = asks.named(thread);
        lasting::thread_named(title, folder)
    };
    let looser = mode.and_then(|mode| match asks.modes().risk(mode) {
        Risk::Normal => None,
        Risk::Asks(label) => Some(lasting::mode(thread, mode, label, &named())),
        // Refused above.
        Risk::Bypass => None,
    });
    let from = asks.backend(thread);
    // An agent named may be a move, to the account used there last. Which one
    // the thread is on is not read here: the page says what this window
    // follows, and the news of a move may be on its way. With none named, or
    // with the promise asked for, the server refuses to change the login.
    if provider.is_empty() || keeps {
        return looser.map_or(Verdict::Pass, Verdict::Confirm);
    }
    if looser.is_some() {
        return refuse("the agent and the mode are changed one at a time");
    }
    Verdict::Confirm(lasting::agent(thread, from, provider, &named()))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::time::Duration;

    use super::*;
    use crate::wire::asks::tests::{
        choices, details, entry, hear, log, tree, tree_text, tree_value,
    };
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
            ("svc/history", "list"),
            ("svc/history", "read"),
            ("svc/history", "open"),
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
            ("svc/history", "scan"),
            ("svc/history", "usage"),
            ("svc/catalog", "set_plugin_options"),
            ("svc/exec", "run"),
            ("svc/files", "write"),
            ("svc/secrets", "get"),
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
    fn the_attach_stream_takes_presence_and_what_became_of_a_view() {
        let gateway = "h7://ann/box/gateway/main";
        for remote in [
            "gateway.presence",
            "intents.closed",
            "intents.decline",
            "diagnostics.report",
        ] {
            let sent = call(kind::STREAM_CHUNK, gateway, 3, remote, &[]);
            assert_eq!(sent, Verdict::Pass, "{remote}");
        }
        // Not what only the server says, nor apart from the stream.
        for (kind, to, field, name) in [
            (kind::STREAM_CHUNK, gateway, 3, "intents.open"),
            (kind::STREAM_CHUNK, gateway, 3, "gateway.deliver"),
            (kind::STREAM_CHUNK, gateway, 1, "intents.closed"),
            (kind::CALL, gateway, 3, "intents.closed"),
            (kind::CALL, "h7://ann/box/svc/intents", 1, "closed"),
        ] {
            let sent = call(kind, to, field, name, &[]);
            assert!(matches!(sent, Verdict::Refuse(_)), "{to} {name}");
        }
    }

    #[test]
    fn a_plugin_s_key_runs_only_as_the_server_lists_it() {
        let to = "h7://ann/box/plugin/demo";
        let jump = strings(&[(1, "jump")]);
        let refused = |to: &str, args: &[u8], seen: &Seen| {
            let verdict = call_seen(kind::CALL, to, 1, "key", args, seen);
            assert!(matches!(verdict, Verdict::Refuse(_)), "{to}: {args:?}");
        };
        let mut seen = Seen::default();
        refused(to, &jump, &seen);
        let list = commands::tests::listed_actions(&[
            ("demo.jump", "plugin:demo"),
            ("actions.quit", "builtin"),
            ("other.steal", "plugin:demo"),
        ]);
        let heard = tree_value(&format!("{NODE}/catalog/main"), "Catalog", 3, &list);
        hear(&mut seen.asks, &heard, Instant::now());
        let pass = call_seen(kind::CALL, to, 1, "key", &jump, &seen);
        assert_eq!(pass, Verdict::Pass);
        // No other action, plugin or node, and not as a stream.
        refused(to, &strings(&[(1, "steal")]), &seen);
        refused(to, &strings(&[(1, "")]), &seen);
        refused("h7://ann/box/plugin/other", &jump, &seen);
        refused("h7://ann/other/plugin/demo", &jump, &seen);
        let stream = call_seen(kind::STREAM_OPEN, to, 1, "key", &jump, &seen);
        assert!(matches!(stream, Verdict::Refuse(_)));
        // Only a thread this window follows, and no word on who asks.
        let on = strings(&[(1, "jump"), (2, "h7://ann/box/thread/1")]);
        refused(to, &on, &seen);
        seen.threads.insert("h7://ann/box/thread/1".into());
        let followed = call_seen(kind::CALL, to, 1, "key", &on, &seen);
        assert_eq!(followed, Verdict::Pass);
        refused(to, &strings(&[(1, "jump"), (3, "x")]), &seen);
        refused(to, &strings(&[(1, "jump"), (4, "r1")]), &seen);
    }

    #[test]
    fn a_plugin_gets_only_what_was_done_in_its_ui() {
        let press = strings(&[(1, "main"), (2, "0"), (3, "press")]);
        let to = "h7://ann/box/plugin/demo";
        assert_eq!(call(kind::CALL, to, 1, "ui_event", &press), Verdict::Pass);
        let refused = |kind: u64, to: &str, target: u64, name: &str, args: &[u8]| {
            let verdict = call(kind, to, target, name, args);
            assert!(matches!(verdict, Verdict::Refuse(_)), "{name} at {to}");
        };
        for name in ["command", "invoke", "exports", "reload", "ui_events"] {
            refused(kind::CALL, to, 1, name, &press);
        }
        // Neither another node, nor another's address, nor what is below a plugin.
        for to in [
            "h7://ann/other/plugin/demo",
            "h7://eve/box/plugin/demo",
            "h7://ann/box/plugin/",
            "h7://ann/box/plugin/demo/ui/main",
            "h7://ann/box/svc/plugins",
            "h7://ann/box/thread/1",
        ] {
            refused(kind::CALL, to, 1, "ui_event", &press);
        }
        // Not as a remote, nor as a stream, nor what is no input.
        refused(kind::CALL, to, 3, "ui_event", &press);
        refused(kind::STREAM_OPEN, to, 1, "ui_event", &press);
        refused(kind::STREAM_CHUNK, to, 1, "ui_event", &press);
        refused(kind::CALL, to, 1, "ui_event", &[]);
        let key = strings(&[(1, "main"), (3, "key")]);
        refused(kind::CALL, to, 1, "ui_event", &key);
        // The thread it names is one this window follows.
        let on = strings(&[(1, "main"), (3, "press"), (5, "h7://ann/box/thread/1")]);
        refused(kind::CALL, to, 1, "ui_event", &on);
        let mut seen = Seen::default();
        seen.threads.insert("h7://ann/box/thread/1".into());
        let followed = call_seen(kind::CALL, to, 1, "ui_event", &on, &seen);
        assert_eq!(followed, Verdict::Pass);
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
        // A mode that asks less waits for the user's yes.
        for mode in ["acceptEdits", "auto"] {
            let looser = call(kind::CALL, &to, 1, "select", &entry(mode));
            assert!(matches!(looser, Verdict::Confirm(_)), "{mode}");
        }
    }

    #[test]
    fn a_mode_is_asked_about_or_refused_as_its_agent_s_server_entry_says() {
        let thread = format!("{NODE}/thread/7");
        let to = format!("{NODE}/svc/catalog");
        let (mut seen, now) = (Seen::default(), Instant::now());
        let set = |seen: &Seen, mode: &str| {
            let mut args = strings(&[(1, &thread)]);
            crate::wire::pb::put_bytes(&mut args, 4, &strings(&[(1, "mode"), (2, mode)]));
            call_seen(kind::CALL, &to, 1, "select", &args, seen)
        };
        assert!(matches!(set(&seen, "yolo"), Verdict::Confirm(_)));
        let model = format!("{NODE}/catalog/main/provider/gemini/model/pro");
        let modes = [
            ("autoEdit", "Auto edit", 2),
            ("yolo", "YOLO", 3),
            ("ask", "Ask", 1),
        ];
        let listed = crate::wire::modes::tests::options(&modes);
        hear(
            &mut seen.asks,
            &tree_value(&model, "Model", 3, &listed),
            now,
        );
        assert!(matches!(set(&seen, "yolo"), Verdict::Refuse(_)));
        assert_eq!(set(&seen, "ask"), Verdict::Pass);
        let Verdict::Confirm(asked) = set(&seen, "autoEdit") else {
            panic!("not asked");
        };
        assert_eq!(asked.title, "Change the mode to Auto edit?");
        // A thread in such a mode is one without approvals: the first words ask.
        hear(
            &mut seen.asks,
            &tree_text(&thread, "Thread", 18, "yolo"),
            now,
        );
        assert!(seen.asks.without_approvals(&thread));
        hear(
            &mut seen.asks,
            &tree_text(&thread, "Thread", 18, "ask"),
            now,
        );
        assert!(!seen.asks.without_approvals(&thread));
    }

    /// The gate reads arguments by their number: as the schema has them.
    #[test]
    fn the_numbers_read_here_are_the_schema_s() {
        let policy = include_str!("../../../../../server/services/schema/gen/gate_policy.json");
        let policy: serde_json::Value = serde_json::from_str(policy).unwrap();
        for (method, arg, n) in [
            ("catalog.select", "thread", 1),
            ("catalog.select", "provider", 2),
            ("catalog.select", "options", 4),
            ("catalog.select", "account", 5),
            ("catalog.select", "keep_login", 7),
            ("catalog.set", "id", 1),
            ("catalog.set", "value", 2),
            ("commands.run", "line", 1),
            ("commands.stop", "if_idle", 1),
            ("thread.swap_backend", "backend", 1),
        ] {
            let read = &policy["methods"][method]["args"][arg]["n"];
            assert_eq!(read, &serde_json::json!(n), "{method} {arg}");
        }
    }

    #[test]
    fn another_agent_waits_for_the_user_s_yes() {
        let thread = format!("{NODE}/thread/7");
        let to = format!("{NODE}/svc/catalog");
        let (mut seen, now) = (Seen::default(), Instant::now());
        let pick = |seen: &Seen, provider: &str| {
            let args = strings(&[(1, &thread), (2, provider), (3, "m")]);
            call_seen(kind::CALL, &to, 1, "select", &args, seen)
        };
        let asked =
            |seen: &Seen, provider: &str| matches!(pick(seen, provider), Verdict::Confirm(_));
        // Asked whatever this window heard of its agent: the page chooses
        // what it follows, and the news of a move may be on its way.
        assert!(asked(&seen, "claude"));
        let made = [(2, "claude"), (4, "/w")];
        hear(
            &mut seen.asks,
            &entry(&thread, "thread.created", &made),
            now,
        );
        assert!(asked(&seen, "claude"));
        let Verdict::Confirm(question) = pick(&seen, "codex") else {
            panic!("not asked");
        };
        assert_eq!(question.title, "Go on with Codex in this chat?");
        assert!(question.text.contains("/w") && question.text.contains("Claude Code no longer"));
        // Not when the server keeps the login: none named, or asked to.
        assert_eq!(pick(&seen, ""), Verdict::Pass);
        for (keep, passes) in [(1, true), (0, false)] {
            let mut args = strings(&[(1, &thread), (2, "claude"), (3, "m")]);
            args.extend([7 << 3, keep]);
            let got = call_seen(kind::CALL, &to, 1, "select", &args, &seen);
            assert_eq!(got == Verdict::Pass, passes);
        }
        // The last one counts, as for the server.
        let mut args = strings(&[(1, &thread), (2, "claude")]);
        args.extend([7 << 3, 1, 7 << 3, 0]);
        assert!(matches!(
            call_seen(kind::CALL, &to, 1, "select", &args, &seen),
            Verdict::Confirm(_)
        ));
        // Its log names the login, for the dialog of an account.
        let to_work = strings(&[(1, "claude"), (3, "k7fm2q9x")]);
        let to_work = std::str::from_utf8(&to_work).unwrap();
        hear(
            &mut seen.asks,
            &entry(&thread, "thread.route_changed", &[(1, to_work)]),
            now,
        );
        assert_eq!(seen.asks.login(&thread), "claude.k7fm2q9x");
        // No pick names an account past the dialog of `use_account`: not
        // another one, not the one it is on, with a model or without.
        for account in ["uni0uni0", "k7fm2q9x"] {
            for model in ["", "opus"] {
                let named = [
                    (1, thread.as_str()),
                    (2, "claude"),
                    (3, model),
                    (5, account),
                ];
                let args = strings(&named);
                assert!(matches!(
                    call_seen(kind::CALL, &to, 1, "select", &args, &seen),
                    Verdict::Refuse(_)
                ));
            }
        }
        // Nor an empty name, which means the main login, or a wrong type.
        for field in [&[5 << 3 | 2, 0][..], &[5 << 3, 1]] {
            let mut args = strings(&[(1, thread.as_str()), (2, "claude")]);
            args.extend(field);
            assert!(matches!(
                call_seen(kind::CALL, &to, 1, "select", &args, &seen),
                Verdict::Refuse(_)
            ));
        }
        // Not with a looser mode in the same call.
        let mut args = strings(&[(1, &thread), (2, "codex")]);
        let mode = strings(&[(1, "mode"), (2, "auto")]);
        crate::wire::pb::put_bytes(&mut args, 4, &mode);
        assert!(matches!(
            call_seen(kind::CALL, &to, 1, "select", &args, &seen),
            Verdict::Refuse(_)
        ));
    }

    #[test]
    fn the_server_is_stopped_only_after_the_user_s_yes_to_the_chats_that_stop() {
        let to = format!("{NODE}/svc/commands");
        let stop =
            |seen: &Seen, args: &[u8]| match call_seen(kind::CALL, &to, 1, "stop", args, seen) {
                Verdict::Confirm(asked) => asked.text,
                other => panic!("{other:?}"),
            };
        let (mut seen, now) = (Seen::default(), Instant::now());
        // Also while nothing works.
        assert!(stop(&seen, &[8, 1]).contains("only if no chat is working"));
        for (id, title, status) in [
            ("7", "Fix it", "running"),
            ("8", "Ask", "waiting"),
            ("9", "Rest", "idle"),
            ("10", "", "running"),
        ] {
            let thread = format!("{NODE}/thread/{id}");
            hear(&mut seen.asks, &tree_text(&thread, "Thread", 1, title), now);
            hear(
                &mut seen.asks,
                &tree_text(&thread, "Thread", 2, status),
                now,
            );
        }
        let said = stop(&seen, &[]);
        assert!(said.contains("│ Fix it") && said.contains("│ Ask") && !said.contains("Rest"));
        assert!(said.contains("│ a chat without a name"));
        hear(
            &mut seen.asks,
            &tree_text(&format!("{NODE}/thread/7"), "Thread", 2, "idle"),
            now,
        );
        hear(
            &mut seen.asks,
            &tree(2, &format!("{NODE}/thread/8"), "Thread"),
            now,
        );
        hear(
            &mut seen.asks,
            &tree(2, &format!("{NODE}/thread/10"), "Thread"),
            now,
        );
        assert!(!stop(&seen, &[]).contains('│'));
        assert!(matches!(
            method("svc/commands", "update_ready"),
            Verdict::Refuse(_)
        ));
        assert!(matches!(method("thread/7", "stop"), Verdict::Refuse(_)));
    }

    #[test]
    fn a_setting_is_asked_about_unless_the_server_lists_it_as_a_harmless_one() {
        use crate::wire::settings::tests::{listed, option};
        let set = |seen: &Seen, id: &str, value: &str| {
            let args = strings(&[(1, id), (2, value)]);
            call_seen(
                kind::CALL,
                &format!("{NODE}/svc/catalog"),
                1,
                "set",
                &args,
                seen,
            )
        };
        let mut seen = Seen::default();
        assert!(matches!(
            set(&seen, "motion.reduced", "true"),
            Verdict::Confirm(_)
        ));
        let of = |source: &str| {
            let named = ["motion.reduced", "Reduced motion", "", "false", source];
            let list = listed(&[option(named, 2, &[], [false; 2])]);
            tree_value(&format!("{NODE}/catalog/main"), "Catalog", 2, &list)
        };
        hear(&mut seen.asks, &of("builtin"), Instant::now());
        assert!(matches!(
            set(&seen, "motion.reduced", "true"),
            Verdict::Pass
        ));
        assert!(matches!(set(&seen, "other", "true"), Verdict::Confirm(_)));
        assert!(matches!(
            set(&seen, "other", "bypassPermissions"),
            Verdict::Refuse(_)
        ));
        // The list as it is now counts.
        hear(&mut seen.asks, &of("plugin:x"), Instant::now());
        assert!(matches!(
            set(&seen, "motion.reduced", "true"),
            Verdict::Confirm(_)
        ));
        for name in ["set_plugin_options", "set_plugin_commands", "sets"] {
            assert!(
                matches!(method("svc/catalog", name), Verdict::Refuse(_)),
                "{name}"
            );
        }
        assert!(matches!(
            method("svc/config", "save_plugin_settings"),
            Verdict::Refuse(_)
        ));
    }

    #[test]
    fn a_secret_is_stored_after_a_yes_that_does_not_show_it_and_never_read() {
        let args = strings(&[(1, "chat"), (2, "token"), (3, "s3cret")]);
        let to = format!("{NODE}/svc/secrets");
        match call(kind::CALL, &to, 1, "set_plugin", &args) {
            Verdict::Confirm(asked) => {
                assert!(asked.text.contains("token"));
                assert!(!format!("{asked:?}").contains("s3cret"));
            }
            other => panic!("{other:?}"),
        }
        for name in ["names", "names_in", "redact", "set", "remove", "get"] {
            assert!(
                matches!(method("svc/secrets", name), Verdict::Refuse(_)),
                "{name}"
            );
        }
    }

    #[test]
    fn a_direct_swap_is_asked_about_and_never_a_subagent_s() {
        let swap = |to: &str| {
            let args = strings(&[(1, "codex")]);
            let to = format!("{NODE}/{to}");
            call_seen(kind::CALL, &to, 1, "swap_backend", &args, &Seen::default())
        };
        assert!(matches!(swap("thread/7"), Verdict::Confirm(q) if q.title.contains("Codex")));
        assert!(matches!(swap("thread/7/agent/a1"), Verdict::Refuse(_)));
    }

    #[test]
    fn a_chat_goes_to_another_account_only_after_the_user_s_yes() {
        use crate::wire::accounts::tests::{WORK, args, listed};
        let list = listed(&[
            ("claude", "claude", "Main", false),
            (WORK, "claude", "Work", false),
        ]);
        let hears = |from: &str| {
            let mut seen = Seen::default();
            let id = [7; 16];
            let reply = pb::encode(&pb::Out {
                ver: 1,
                kind: kind::REPLY,
                id: &id,
                from,
                to: "h7://ann/box/client/desktop",
                cause: &id,
                payload: &list,
            });
            hear(&mut seen.asks, &reply, Instant::now());
            seen
        };
        let seen = hears(&format!("{NODE}/svc/accounts"));
        let ask = |to: &str, seen: &Seen| {
            let to = format!("{NODE}/{to}");
            call_seen(kind::CALL, &to, 1, "use_account", &args(WORK, &[]), seen)
        };
        assert!(matches!(ask("thread/7", &seen), Verdict::Confirm(q) if q.title.contains("Work")));
        assert!(matches!(
            ask("thread/7/agent/a1", &seen),
            Verdict::Refuse(_)
        ));
        // A list from anywhere else is none.
        let other = hears(&format!("{NODE}/plugin/evil"));
        assert!(matches!(ask("thread/7", &other), Verdict::Refuse(_)));
        for name in ["list", "check", "subscribe"] {
            assert_eq!(method("svc/accounts", name), Verdict::Pass, "{name}");
        }
        for name in ["limits", "subscribe"] {
            assert_eq!(method("svc/usage", name), Verdict::Pass, "{name}");
        }
        assert!(matches!(method("svc/usage", "days"), Verdict::Refuse(_)));
        for name in ["agree", "set_default"] {
            assert!(
                matches!(method("svc/accounts", name), Verdict::Refuse(_)),
                "{name}"
            );
        }
    }

    #[test]
    fn a_chat_is_renamed_pinned_and_forked_unfollowed_but_never_a_subagent() {
        for name in ["rename", "pin", "fork"] {
            assert_eq!(method("thread/7", name), Verdict::Pass, "{name}");
            for to in [
                "thread/7/agent/a1",
                "thread/7/thread/9",
                "svc/threads",
                "thread",
            ] {
                let verdict = method(to, name);
                assert!(matches!(verdict, Verdict::Refuse(_)), "{to} {name}");
            }
            let elsewhere = call(kind::CALL, "h7://ann/other/thread/7", 1, name, &[]);
            assert!(matches!(elsewhere, Verdict::Refuse(_)), "{name}");
        }
    }

    #[test]
    fn a_fork_without_approvals_asks_before_its_first_words() {
        let fork = format!("{NODE}/thread/8");
        let mut seen = Seen::default();
        // As the server makes one: in the mode of the thread it came from.
        let made = [
            (4, "/w"),
            (7, "h7://ann/box/thread/7"),
            (10, "bypassPermissions"),
        ];
        hear(
            &mut seen.asks,
            &entry(&fork, "thread.created", &made),
            Instant::now(),
        );
        let send = call_seen(kind::CALL, &fork, 1, "send", &[], &seen);
        assert!(matches!(send, Verdict::Confirm(_)));
    }

    #[test]
    fn the_queue_is_changed_only_of_a_whole_thread_this_window_follows() {
        let mut seen = Seen::default();
        let thread = format!("{NODE}/thread/7");
        let calls = [
            "queue_edit",
            "queue_move",
            "queue_send_now",
            "queue_withdraw",
        ];
        let at = |to: &str, name: &str, seen: &Seen| {
            call_seen(kind::CALL, to, 1, name, &strings(&[(1, "q1")]), seen)
        };
        let refused = |verdict: Verdict| matches!(verdict, Verdict::Refuse(_));
        for name in calls {
            assert!(refused(at(&thread, name, &seen)), "{name} not followed");
        }
        // Even followed, no subagent has a queue.
        let agent = format!("{thread}/agent/a1");
        seen.threads.extend([thread.clone(), agent.clone()]);
        for name in calls {
            assert_eq!(at(&thread, name, &seen), Verdict::Pass, "{name}");
            for to in [
                agent.as_str(),
                "h7://ann/box/thread/8",
                "h7://ann/other/thread/7",
                "h7://ann/box/svc/threads",
            ] {
                assert!(refused(at(to, name, &seen)), "{name} {to}");
            }
        }
        assert!(refused(at(&thread, "queue_clear", &seen)));
    }

    #[test]
    fn queued_words_to_a_thread_without_approvals_wait_for_a_yes() {
        let mut seen = Seen::default();
        let thread = format!("{NODE}/thread/7");
        seen.threads.insert(thread.clone());
        let created = [(4, "/w"), (10, "bypassPermissions")];
        hear(
            &mut seen.asks,
            &entry(&thread, "thread.created", &created),
            Instant::now(),
        );
        let at = |name: &str, seen: &Seen| call_seen(kind::CALL, &thread, 1, name, &[], seen);
        for name in ["queue_edit", "queue_send_now"] {
            assert!(matches!(at(name, &seen), Verdict::Confirm(_)), "{name}");
        }
        for name in ["queue_move", "queue_withdraw"] {
            assert_eq!(at(name, &seen), Verdict::Pass, "{name}");
        }
        seen.said.allow_writes(&thread);
        assert_eq!(at("queue_edit", &seen), Verdict::Pass);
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
    fn a_plugin_s_command_runs_once_the_tree_lists_it() {
        assert_eq!(run("/version"), Verdict::Pass);
        assert!(matches!(run("/plugin install x"), Verdict::Refuse(_)));
        assert!(matches!(run("/usage"), Verdict::Fail(..)));
        let mut seen = Seen::default();
        let list = commands::tests::listed(&[("usage", "plugin:usage")]);
        let heard = tree_value(&format!("{NODE}/catalog/main"), "Catalog", 1, &list);
        hear(&mut seen.asks, &heard, Instant::now());
        let to = format!("{NODE}/svc/commands");
        let usage = call_seen(kind::CALL, &to, 1, "run", &strings(&[(1, "/usage")]), &seen);
        assert_eq!(usage, Verdict::Pass);
    }

    /// What the gate has heard two seconds ago: ask r1 of thread/7, its
    /// prompt and a plugin's install prompt.
    fn heard() -> Seen {
        let mut seen = Seen::default();
        let then = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        let thread = format!("{NODE}/thread/7");
        let opened = log(&thread, &[("thread.approval_needed", "r1")], false);
        hear(&mut seen.asks, &opened, then);
        let always = ["always:session", "always:folder", "always:global"];
        for (prompt, offered) in [
            (
                "thread/7/prompt/p1",
                &[&["allow", "deny"], &always[..]].concat()[..],
            ),
            ("svc/plugins/prompt/install-17-1", &["install", "cancel"]),
            ("svc/plugins/prompt/consent-17-2", &["allow", "deny"]),
            ("svc/plugins/prompt/pack-17-3", &["demo/a", "demo/b"]),
        ] {
            let prompt = format!("{NODE}/{prompt}");
            hear(&mut seen.asks, &choices(&prompt, offered), then);
        }
        seen
    }

    #[test]
    fn a_lasting_answer_waits_for_the_user_s_yes() {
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
        let asked = |verdict: Verdict| matches!(verdict, Verdict::Confirm(_));
        let refused = |verdict: Verdict| matches!(verdict, Verdict::Refuse(_));
        let ask = format!("{NODE}/thread/7/prompt/p1");
        assert_eq!(answer(&ask, "allow"), Verdict::Pass);
        assert_eq!(answer(&ask, "deny"), Verdict::Pass);
        // For the thread as the page says; beyond it, asked.
        assert_eq!(answer(&ask, "always:session"), Verdict::Pass);
        assert!(asked(answer(&ask, "always:folder")));
        assert!(asked(answer(&ask, "always:global")));
        assert!(refused(answer(&ask, " ALWAYS:global")));
        assert!(refused(answer(&ask, "always:anywhere")));
        let install = format!("{NODE}/svc/plugins/prompt/install-17-1");
        assert!(asked(answer(&install, "install")));
        assert!(refused(answer(&install, "yes")));
        assert_eq!(answer(&install, "cancel"), Verdict::Pass);
        assert!(refused(answer(&ask, "install")));
        // Leave a plugin gets for good.
        let consent = format!("{NODE}/svc/plugins/prompt/consent-17-2");
        assert!(asked(answer(&consent, "allow")));
        assert_eq!(answer(&consent, "deny"), Verdict::Pass);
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
        assert!(refused(approve("always:folder")));
    }

    #[test]
    fn a_folder_s_settings_are_taken_only_from_those_offered_and_with_the_user_s_yes() {
        let to = format!("{NODE}/gateway/main");
        let mut seen = heard();
        let pack = format!("{NODE}/svc/plugins/prompt/pack-17-3");
        let then = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        let listed = [("demo/a", "a = 1", "was 0"), ("demo/c", "c = 2", "refused")];
        hear(&mut seen.asks, &details(&pack, &listed), then);
        let answer = |prompt: &str, said: &str| {
            let args = strings(&[(1, prompt), (2, said)]);
            let name = "gateway.answer_prompt";
            call_seen(kind::CALL, &to, 3, name, &args, &seen)
        };
        assert_eq!(answer(&pack, "[]"), Verdict::Pass);
        let Verdict::Confirm(asked) = answer(&pack, r#"["demo/a","demo/b"]"#) else {
            panic!("not asked");
        };
        // In the server's words where it gave some.
        assert!(
            asked.text.contains("demo/a: a = 1  was 0"),
            "{}",
            asked.text
        );
        assert!(asked.text.contains("demo/b"), "{}", asked.text);
        for said in [
            "",
            "demo/a",
            r#""demo/a""#,
            r#"["demo/c"]"#,
            r#"["demo/a","x"]"#,
            "[1]",
        ] {
            assert!(matches!(answer(&pack, said), Verdict::Refuse(_)), "{said}");
        }
        // No other question takes a list.
        let ask = format!("{NODE}/thread/7/prompt/p1");
        assert!(matches!(answer(&ask, r#"["allow"]"#), Verdict::Refuse(_)));
    }

    #[test]
    fn typed_words_answer_only_a_prompt_without_choices_and_never_pass_for_what_lasts() {
        let gateway = format!("{NODE}/gateway/main");
        let then = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        let mut seen = heard();
        let answer = |prompt: &str, said: &str, seen: &Seen| {
            let args = strings(&[(1, prompt), (2, said)]);
            let to = &gateway;
            call_seen(kind::CALL, to, 3, "gateway.answer_prompt", &args, seen)
        };
        let asked = |verdict: Verdict| matches!(verdict, Verdict::Confirm(_));
        let refused = |verdict: Verdict| matches!(verdict, Verdict::Refuse(_));
        // Words for a prompt that has choices, near one of them or not.
        for (prompt, words) in [
            ("thread/7/prompt/p1", ["Allow", "allow ", "yes", ""]),
            (
                "svc/plugins/prompt/install-17-1",
                ["Install", "install ", "yes", ""],
            ),
            (
                "svc/plugins/prompt/consent-17-2",
                ["Allow", " allow", "yes", ""],
            ),
        ] {
            for said in words {
                let verdict = answer(&format!("{NODE}/{prompt}"), said, &seen);
                assert!(refused(verdict), "{prompt} {said:?}");
            }
        }
        // One whose choices were not heard takes nothing.
        let free = format!("{NODE}/svc/notes/prompt/p1");
        hear(&mut seen.asks, &tree(1, &free, "Prompt"), then);
        assert!(refused(answer(&free, "a name", &seen)));
        // One that has none takes words, but what lasts goes the same way.
        hear(&mut seen.asks, &choices(&free, &[]), then);
        assert_eq!(answer(&free, "a name\nand more", &seen), Verdict::Pass);
        assert_eq!(answer(&free, "allow", &seen), Verdict::Pass);
        for said in ["always:folder", "always:global"] {
            assert!(asked(answer(&free, said, &seen)), "{said}");
        }
        for said in [
            " always:global",
            "ALWAYS:folder",
            "always:x",
            "install",
            "INSTALL",
        ] {
            assert!(refused(answer(&free, said, &seen)), "{said}");
        }
        hear(
            &mut seen.asks,
            &tree_text(&free, "Prompt", 1, "Trust /w? Its settings run hooks"),
            then,
        );
        assert!(asked(answer(&free, "Trust this folder", &seen)));
        // Nor a plugin's questions, should they ever come without choices.
        for (id, said) in [("install-1", "install"), ("consent-1", " Allow ")] {
            let prompt = format!("{NODE}/svc/plugins/prompt/{id}");
            hear(&mut seen.asks, &choices(&prompt, &[]), then);
            assert!(asked(answer(&prompt, said, &seen)), "{id}");
        }
        assert!(refused(answer(
            &format!("{NODE}/svc/plugins/prompt/install-1"),
            "yes",
            &seen
        )));
    }

    #[test]
    fn a_notice_is_cleared_and_nothing_else_is_asked_of_the_notices() {
        assert_eq!(method("svc/notices", "clear"), Verdict::Pass);
        for (to, name) in [
            ("svc/notices", "raise"),
            ("svc/notices", "list"),
            ("svc/notices/notice/n1", "clear"),
            ("thread/7", "clear"),
            ("svc/activity", "clear"),
        ] {
            assert!(
                matches!(method(to, name), Verdict::Refuse(_)),
                "{to} {name}"
            );
        }
        let elsewhere = call(kind::CALL, "h7://ann/other/svc/notices", 1, "clear", &[]);
        assert!(matches!(elsewhere, Verdict::Refuse(_)));
    }

    #[test]
    fn context_is_taken_only_off_a_whole_thread_this_window_follows() {
        let mut seen = Seen::default();
        let thread = format!("{NODE}/thread/7");
        let agent = format!("{thread}/agent/a1");
        let remove = |to: &str, seen: &Seen| {
            let args = strings(&[(1, "3")]);
            call_seen(kind::CALL, to, 1, "remove_context", &args, seen)
        };
        assert!(matches!(remove(&thread, &seen), Verdict::Refuse(_)));
        seen.threads.extend([thread.clone(), agent.clone()]);
        assert_eq!(remove(&thread, &seen), Verdict::Pass);
        for to in [&agent, "h7://ann/box/thread/8", "h7://ann/other/thread/7"] {
            assert!(matches!(remove(to, &seen), Verdict::Refuse(_)), "{to}");
        }
    }

    #[test]
    fn an_edited_input_and_the_first_words_without_approvals_wait_for_a_yes() {
        let mut seen = Seen::default();
        let then = Instant::now().checked_sub(Duration::from_secs(2)).unwrap();
        let thread = format!("{NODE}/thread/7");
        let input = r#"{"command":"ls"}"#;
        let ask = [(1, "r1"), (2, "Bash"), (3, input)];
        hear(
            &mut seen.asks,
            &entry(&thread, "thread.approval_needed", &ask),
            then,
        );
        let approve = |seen: &Seen, edited: &str| {
            let args = strings(&[(1, "r1"), (2, "allow"), (3, edited)]);
            call_seen(kind::CALL, &thread, 1, "approve", &args, seen)
        };
        assert_eq!(approve(&seen, ""), Verdict::Pass);
        assert_eq!(approve(&seen, input), Verdict::Pass);
        let Verdict::Confirm(asked) = approve(&seen, r#"{"command":"rm -rf /"}"#) else {
            panic!("not asked")
        };
        assert!(asked.text.contains("rm -rf /"));
        let send = |seen: &Seen| call_seen(kind::CALL, &thread, 1, "send", &[], seen);
        assert_eq!(send(&seen), Verdict::Pass);
        let created = [(4, "/w"), (10, "bypassPermissions")];
        hear(
            &mut seen.asks,
            &entry(&thread, "thread.created", &created),
            then,
        );
        assert!(matches!(send(&seen), Verdict::Confirm(_)));
        seen.said.allow_writes(&thread);
        assert_eq!(send(&seen), Verdict::Pass);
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
        // A subagent's log is followed to be read: nothing closes it from here.
        let agent = format!("{thread}/agent/a1");
        seen.threads.insert(agent.clone());
        let close = call_seen(kind::CALL, &agent, 1, "close", &[], &seen);
        assert!(matches!(close, Verdict::Refuse(_)));
        let other = call_seen(
            kind::CALL,
            &format!("{NODE}/thread/8"),
            1,
            "close",
            &[],
            &seen,
        );
        assert!(matches!(other, Verdict::Refuse(_)));
        // Not a subagent, followed or not.
        let agent = format!("{thread}/agent/a1");
        seen.threads.insert(agent.clone());
        let sub = call_seen(kind::CALL, &agent, 1, "close", &[], &seen);
        assert!(matches!(sub, Verdict::Refuse(_)));
    }

    #[test]
    fn an_answer_counts_only_to_what_came_up_a_second_ago_or_more() {
        let (mut seen, t0) = (Seen::default(), Instant::now());
        let thread = format!("{NODE}/thread/7");
        let asks = [("thread.approval_needed", "r1"), ("thread.question", "q1")];
        hear(&mut seen.asks, &log(&thread, &asks, false), t0);
        let prompt = format!("{thread}/prompt/p1");
        hear(&mut seen.asks, &choices(&prompt, &["allow", "deny"]), t0);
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

    #[test]
    fn a_subagents_ask_is_answered_on_its_thread_only() {
        let t0 = Instant::now();
        let thread = format!("{NODE}/thread/7");
        let mut seen = Seen::default();
        let asks = [("thread.approval_needed", "r1")];
        hear(
            &mut seen.asks,
            &log(&format!("{thread}/agent/a1/agent/b2"), &asks, false),
            t0,
        );
        let args = strings(&[(1, "r1"), (2, "allow")]);
        let at =
            |to: &str, seen: &Seen, now| call_at(kind::CALL, to, 1, "approve", &args, seen, now);
        let later = t0 + Duration::from_secs(1);
        assert!(matches!(
            at(&thread, &seen, t0),
            Verdict::Refuse(why) if why.contains("less than a second")
        ));
        assert_eq!(at(&thread, &seen, later), Verdict::Pass);
        // One in a workflow asks there too.
        let within = format!("{thread}/workflow/w1/agent/a1");
        let asks = [("thread.approval_needed", "r2")];
        hear(&mut seen.asks, &log(&within, &asks, false), t0);
        let args = strings(&[(1, "r2"), (2, "allow")]);
        let answer = call_at(kind::CALL, &thread, 1, "approve", &args, &seen, later);
        assert_eq!(answer, Verdict::Pass);
        // Another thread, one whose id only starts the same, and a subagent beside it.
        for other in ["thread/8", "thread/77", "thread/7/agent/a2"] {
            let verdict = at(&format!("{NODE}/{other}"), &seen, later);
            assert!(
                matches!(verdict, Verdict::Refuse(why) if why.contains("nothing waits")),
                "{other}"
            );
        }
        // Answered in some window: its log says so.
        hear(
            &mut seen.asks,
            &log(
                &format!("{thread}/agent/a1/agent/b2"),
                &[("thread.approval", "r1")],
                false,
            ),
            later,
        );
        assert!(matches!(
            at(&thread, &seen, later),
            Verdict::Refuse(why) if why.contains("nothing waits")
        ));
    }
}
