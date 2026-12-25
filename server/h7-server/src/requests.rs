//! What each request does. Every request gets exactly one reply, sent
//! through the connection.

use std::cell::Cell;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use h7_core::queue::QueueError;
use h7_core::{Approval, Image, Scope as CoreScope, Sent, Session};
use h7_lua::{Check, Level, ScriptCommand, Ui, UiPiece, keymap, next_ui_id};
use h7_protocol::caps;
use h7_protocol::{
    ApproveScope, Attachment, BackendsListResult, Chat, ChatsListResult, ClientMessage, Command,
    CommandRunResult, CommandsListResult, Decision, ErrorCode, MAX_IMAGE_BYTES, MAX_IMAGES,
    QueueGetResult, QueueOp, Scope, ServerMessage, SessionsListResult, Source, UiItem, UiKeyResult,
    UiLoadResult,
};
use serde_json::json;

use crate::commands;
use crate::conn::Conn;
use crate::events;
use crate::hub::{Failure, Hub, Target};
use crate::log;
use crate::pkg;
use crate::plugins;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    /// The client asked the server to stop; the reply is queued.
    Stop,
}

pub fn handle(hub: &std::sync::Arc<Hub>, conn: &Conn, message: ClientMessage) -> Flow {
    // Chaos tests: a request that panics (`H7_CHAOS=request.panic=1`).
    let _ = h7_core::testkit::fault("request.panic");
    let id = message.id();
    let result = match message {
        // The connection answers `hello` itself; nothing gets here.
        ClientMessage::Hello { .. } => Ok(json!({})),
        ClientMessage::ChatsList { cwd, scope, .. } => Ok(json!(chats(hub, cwd, scope))),
        ClientMessage::SessionOpen {
            session_id,
            chat_id,
            cwd,
            env,
            full,
            ..
        } => {
            let target = Target {
                session_id,
                chat_id,
                cwd: PathBuf::from(cwd),
                // Only the variables the server allows: never what else
                // the window sent. Pinned only for a new thread (see
                // `Hub::resolve`).
                env: env.map(h7_core::ThreadEnv::allowed),
            };
            if let Err((code, message)) = hub.attach(conn, target, id, full) {
                conn.error(Some(id), code, message);
            }
            return Flow::Continue;
        }
        ClientMessage::SessionDetach { session_id, .. } => hub
            .detach(&session_id, conn.id)
            .map(|_| json!({}))
            .ok_or_else(|| no_session(&session_id)),
        ClientMessage::SessionClose { session_id, .. } => hub
            .close(&session_id)
            .then(|| json!({}))
            .ok_or_else(|| no_session(&session_id)),
        ClientMessage::SessionSend {
            session_id,
            text,
            attachments,
            send_id,
            steer,
            ..
        } => match images(attachments.unwrap_or_default()) {
            // A `sessions.list` right after lists the message if it was
            // queued, and a queued one is kept before the reply, so a
            // crash after it does not lose it. One sent at once is
            // Claude's: nothing to keep first. A window that never showed
            // the chips does not send them. One with a `send_id` is sent
            // at most once (see [`Hub::send`]).
            Ok(images) => match claude_text(hub, conn, &session_id, text) {
                Ok(text) => {
                    let chips = conn.has(caps::CHIPS);
                    kept(hub, &session_id, || {
                        let queued = Cell::new(false);
                        let sent = match &send_id {
                            Some(send_id) => send_once(hub, &session_id, send_id, |s, id| {
                                sending(hub, conn, s, || {
                                    let before = s.snapshot().queue_next;
                                    let sent = s.deliver(&text, &images, Some(id), chips, steer);
                                    queued.set(s.snapshot().queue_next != before);
                                    sent
                                })
                            }),
                            None => with_session(hub, &session_id, |s| {
                                sending(hub, conn, s, || {
                                    let before = s.snapshot().queue_next;
                                    let sent = match (steer, chips) {
                                        (true, _) => s.steer_as(&text, &images, chips),
                                        (false, true) => s.send_with(&text, &images),
                                        (false, false) => s.send_without_chips(&text, &images),
                                    };
                                    queued.set(s.snapshot().queue_next != before);
                                    sent
                                })
                            }),
                        };
                        (sent, queued.get())
                    })
                }
                Err(failure) => Err(failure),
            },
            Err(failure) => Err(failure),
        },
        ClientMessage::SessionChipRemove {
            session_id, chip, ..
        } => chip_remove(hub, conn, &session_id, chip),
        ClientMessage::SessionApprove {
            session_id,
            request_id,
            decision,
            input,
            reason,
            scope,
            ..
        } => {
            let approval = match (decision, input) {
                (Decision::Always, _) => {
                    use h7_core::gate::RuleScope;
                    let scope = match scope {
                        // A window from before scopes: "this session".
                        None => None,
                        Some(ApproveScope::Session) => Some(RuleScope::Session),
                        Some(ApproveScope::Folder) => Some(RuleScope::Folder),
                        Some(ApproveScope::Global) => Some(RuleScope::Global),
                    };
                    return reply(
                        conn,
                        id,
                        with_session(hub, &session_id, |s| match scope {
                            Some(scope) => s.approve_always_in(&request_id, scope),
                            None => s.approve_always_unscoped(&request_id),
                        }),
                    );
                }
                (Decision::Allow, None) => Approval::Allow,
                // Its input was cut to send: editing would hand Claude the
                // cut text. Allowed as it is, Claude gets the whole input.
                (Decision::Allow, Some(_)) if hub.is_cut(&session_id, &request_id) => {
                    return reply(
                        conn,
                        id,
                        Err((
                            ErrorCode::BadRequest,
                            "this input was too large to show whole, so it cannot be edited: \
                             allow it as it is or deny it"
                                .into(),
                        )),
                    );
                }
                (Decision::Allow, Some(input)) => Approval::AllowEdited(input),
                (Decision::Deny, _) => {
                    Approval::Deny(reason.unwrap_or_else(|| "The user denied this.".into()))
                }
            };
            with_session(hub, &session_id, |s| s.approve(&request_id, approval))
        }
        ClientMessage::SessionAnswer {
            session_id,
            request_id,
            answers,
            ..
        } => {
            // A question too large to show at all could only be skipped:
            // Claude hears it was not answered, not an answer to a question
            // it never asked. One cut to fit is answered with Claude's own
            // question texts (see `Session::answer`).
            if hub.is_cut(&session_id, &request_id) && answers.contains_key(events::TOO_LARGE) {
                let why = "The question was too large to show, so the user could not answer it.";
                with_session(hub, &session_id, |s| {
                    s.approve(&request_id, Approval::Deny(why.into()))
                })
            } else {
                with_session(hub, &session_id, |s| s.answer(&request_id, answers))
            }
        }
        ClientMessage::SessionInterrupt { session_id, .. } => {
            // v2 plugins' TurnEnded says the user stopped it.
            let sessions = &hub.plugins_v2.core().sessions;
            sessions.interrupted(&session_id, || {
                with_session(hub, &session_id, |s| s.interrupt())
            })
        }
        ClientMessage::SessionQueue {
            session_id,
            item,
            rev,
            op,
            ..
        } => {
            let changes = !matches!(op, QueueOp::Get);
            kept(hub, &session_id, || {
                (queue_change(hub, &session_id, &item, rev, op), changes)
            })
        }
        ClientMessage::SessionSetModel {
            session_id, model, ..
        } => settled(hub, with_session(hub, &session_id, |s| s.set_model(&model))),
        ClientMessage::SessionSetMode {
            session_id, mode, ..
        } => settled(hub, with_session(hub, &session_id, |s| s.set_mode(&mode))),
        ClientMessage::SessionAgent {
            session_id,
            agent_id,
            ..
        } => {
            let whole = !conn.has(h7_protocol::caps::OUTPUT_DELTA);
            return match agent(hub, id, &session_id, &agent_id, whole) {
                Ok(lines) => {
                    for line in lines {
                        conn.send_line(line.into());
                    }
                    Flow::Continue
                }
                Err(failure) => reply(conn, id, Err(failure)),
            };
        }
        ClientMessage::SessionsList { .. } => {
            let mut sessions: Vec<_> = (hub.infos().into_iter())
                .map(|info| conn.record(info))
                .collect();
            crate::hub::fit_queues(&mut sessions);
            Ok(json!(SessionsListResult { sessions }))
        }
        ClientMessage::CommandsList {
            session_id, cwd, ..
        } => command_list(hub, conn, session_id, cwd),
        ClientMessage::CommandRun {
            session_id,
            cwd,
            name,
            args,
            ..
        } => run_command(hub, conn, session_id, cwd, name, args),
        // The install and update prompt, drawn by core (plugins_v2::asker).
        ClientMessage::UiReply { ui_id, value, .. }
            if crate::plugins_v2::asker::answer(&ui_id, value) =>
        {
            Ok(json!({}))
        }
        ClientMessage::UiReply { ui_id, value, .. } => {
            match hub.plugins.reply(ui_id.clone(), value) {
                Some(shown) => {
                    plugins_ran(hub);
                    hub.deliver(Some(conn), shown);
                    Ok(json!({}))
                }
                None => Err((ErrorCode::NotFound, format!("no pick-list {ui_id}"))),
            }
        }
        ClientMessage::UiFormReply {
            ui_id,
            rev,
            op,
            values,
            ..
        } => form_reply(hub, conn, ui_id, rev, op, values),
        ClientMessage::UiLoad { cwd, .. } => {
            // At start, the palette, motion, keys and working words the
            // eager v2 plugins set as they load (on the blocking pool); a
            // window loaded before gets them when they come.
            hub.plugins_v2.wait_loaded(LOAD_WAIT);
            hub.plugins_v2.wait_ready();
            hub.loaded(conn.id, PathBuf::from(h7_core::folder_key(Path::new(&cwd))));
            hub.ui_loaded(conn.id);
            let pieces = with_v2_load(hub, hub.plugins.load(PathBuf::from(cwd)))
                .into_iter()
                // What the client did not ask for is left out.
                .filter(|ui| conn.wants(&ui.piece))
                .map(|ui| UiItem {
                    ui_id: ui.ui_id,
                    piece: ui.piece,
                })
                .collect();
            Ok(json!(UiLoadResult { pieces }))
        }
        ClientMessage::UiKey {
            session_id,
            cwd,
            key,
            view,
            columns,
            rows,
            row,
            ..
        } => {
            // Each key says the window's size: Window.Size reads it.
            conn.set_size(columns, rows);
            let size = h7_lua::Size { columns, rows };
            let key = plugins::Key {
                window: conn.id,
                cwd: PathBuf::from(cwd),
                key,
                view,
                row,
                size,
                session: None,
            };
            ui_key(hub, conn, session_id, key)
        }
        ClientMessage::BackendsList { .. } => Ok(json!(backends(hub))),
        ClientMessage::ViewEvent { .. }
        | ClientMessage::ViewResync { .. }
        | ClientMessage::ViewSize { .. }
            if !conn.has(caps::VIEW) =>
        {
            Err((ErrorCode::BadRequest, "needs the view capability".into()))
        }
        // The id is cut in an error, so it fits a line however long the
        // request was.
        ClientMessage::ViewEvent {
            view,
            node,
            event,
            value,
            rev,
            ..
        } => match hub
            .surfaces
            .event_with(conn.id, &view, &node, event, value, rev)
        {
            Ok(result) => Ok(json!(result)),
            Err(why) => Err(view_failure(&view, why)),
        },
        // The `ok`, then the fresh mount.
        ClientMessage::ViewResync { view, .. } => {
            match hub
                .surfaces
                .resync(conn.id, &view, || conn.ok(id, json!({})))
            {
                Ok(()) => return Flow::Continue,
                Err(why) => Err(view_failure(&view, why)),
            }
        }
        // A window is its connection: its id is `hello_ok.conn`.
        ClientMessage::ViewSize { window, .. } if window != conn.id => {
            Err((ErrorCode::NotFound, format!("no window {window}")))
        }
        // Window.Size reads it; nothing is laid out by size yet.
        ClientMessage::ViewSize { columns, rows, .. } => {
            conn.set_size(columns, rows);
            Ok(json!({}))
        }
        ClientMessage::SessionSeen { .. } if !conn.has(caps::APPROVALS_SEEN) => Err((
            ErrorCode::BadRequest,
            "needs the approvals.seen capability".into(),
        )),
        ClientMessage::SessionSeen {
            session_id,
            request_id,
            ..
        } => match hub.session(&session_id) {
            None => Err(no_session(&session_id)),
            // An approval answered meanwhile is not an error: the window
            // drew it, and the answer crossed this on the wire.
            Some(_) => {
                (hub.plugins_v2.core().approvals).shown_in(&session_id, &request_id);
                Ok(json!({}))
            }
        },
        ClientMessage::WindowState { .. } if !conn.has(caps::WINDOW_STATE) => Err((
            ErrorCode::BadRequest,
            "needs the window.state capability".into(),
        )),
        // A window is its connection, as for `view.size`.
        ClientMessage::WindowState { window, .. } if window != conn.id => {
            Err((ErrorCode::NotFound, format!("no window {window}")))
        }
        ClientMessage::WindowState {
            focused, idle_ms, ..
        } => {
            hub.window_state(conn, focused, idle_ms);
            Ok(json!({}))
        }
        ClientMessage::ClipboardReply { .. } if !conn.has(caps::CLIPBOARD) => Err((
            ErrorCode::BadRequest,
            "needs the clipboard capability".into(),
        )),
        ClientMessage::ClipboardReply { req, ok, text, .. } => {
            let reply = crate::services::clipboard::Reply { ok, text };
            if crate::services::clipboard::answer(conn.id, req, reply) {
                Ok(json!({}))
            } else {
                Err((ErrorCode::NotFound, format!("no clipboard request {req}")))
            }
        }
        // The connection answers these itself (it holds the tap).
        ClientMessage::DebugTap { .. }
        | ClientMessage::DebugUntap { .. }
        | ClientMessage::DebugState { .. } => Err((
            ErrorCode::BadRequest,
            "not here: the connection answers it".into(),
        )),
        ClientMessage::ServerUpdateReady { version, .. } => update_ready(hub, conn, version),
        ClientMessage::ServerStop { .. } => {
            // Every window hears it is on purpose: none starts a new server.
            hub.stopping();
            conn.ok(id, json!({}));
            return Flow::Stop;
        }
    };
    reply(conn, id, result)
}

/// A failed `view.event` or `view.resync` as its error.
fn view_failure(view: &str, why: crate::surfaces::ViewError) -> Failure {
    use crate::surfaces::ViewError;
    match why {
        ViewError::NoView => (ErrorCode::NotFound, format!("no view {}", cut_id(view))),
        ViewError::NoNode => (
            ErrorCode::NotFound,
            format!("no such node in view {}", cut_id(view)),
        ),
    }
}

/// The longest version `server.update_ready` takes.
const MAX_VERSION: usize = 64;

/// `server.update_ready`: `h7 update` waits for every thread to be idle.
fn update_ready(hub: &Hub, conn: &Conn, version: String) -> Result<serde_json::Value, Failure> {
    let fits = !version.is_empty()
        && version.len() <= MAX_VERSION
        && !version.chars().any(char::is_control);
    if !fits {
        return Err((
            ErrorCode::BadRequest,
            format!("a version is 1 to {MAX_VERSION} characters on one line"),
        ));
    }
    hub.update_ready(conn.id, version);
    Ok(json!({}))
}

fn reply(conn: &Conn, id: u64, result: Result<serde_json::Value, Failure>) -> Flow {
    match result {
        Ok(value) => conn.ok(id, value),
        Err((code, message)) => conn.error(Some(id), code, message),
    }
    Flow::Continue
}

/// The backends `config.toml` names (see [`Hub::backends`]).
fn backends(hub: &Hub) -> BackendsListResult {
    BackendsListResult {
        backends: hub.backends(),
    }
}

fn chats(hub: &Hub, cwd: String, scope: Scope) -> ChatsListResult {
    // Without a trailing separator or `..`: a thread kept as `C:\repo\`
    // or `x/../repo` before folders were tidied would look under another
    // project key. A folder that cannot be resolved is looked up as given.
    let given = Path::new(&cwd);
    let cwd = plugins::tidy(given).unwrap_or_else(|_| given.components().collect());
    let scope = match scope {
        Scope::Here => CoreScope::Here(cwd),
        Scope::All => CoreScope::All(cwd),
    };
    let listed = hub.chats(&scope);
    let chats = listed.into_iter().map(|(c, e)| chat(c, e)).collect();
    ChatsListResult { chats }
}

/// A chat for the protocol.
pub(crate) fn chat(c: h7_core::ChatSummary, extra: h7_core::ChatExtras) -> Chat {
    Chat {
        updated_at: c
            .modified
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
        cwd: c
            .cwd
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default(),
        id: c.id,
        title: c.title,
        pinned: extra.pinned,
        name: extra.name,
    }
}

/// `result`, once what it changed is in the thread list (see
/// [`Hub::settle`]).
fn settled(
    hub: &Hub,
    result: Result<serde_json::Value, Failure>,
) -> Result<serde_json::Value, Failure> {
    hub.settle();
    result
}

/// [`settled`] for a change to thread `session_id`'s queue (`run`, true
/// with its result if it changed it), kept for the next server before
/// the reply (see [`Hub::keep_queue`], which also keeps it before any
/// window hears of it). So a queue change a window was told of survives
/// a crash: a message withdrawn does not come back, an id or rev told is
/// not given again. A write that fails is tried once more; if that fails
/// too, the change stands (it was made) and is answered, logged as not
/// kept.
fn kept(
    hub: &Hub,
    session_id: &str,
    run: impl FnOnce() -> (Result<serde_json::Value, Failure>, bool),
) -> Result<serde_json::Value, Failure> {
    let (result, changed) = run();
    if changed && let Some(session) = hub.session(session_id) {
        hub.keep_queue(session_id, &session.snapshot(), 2);
    }
    hub.settle();
    result
}

/// After plugin code ran for a request: what it changed is kept (a
/// message it queued with `ctx.session:send()`, say) and in the thread
/// list before the reply, as for a window's own change (see [`kept`]).
fn plugins_ran(hub: &Hub) {
    // Not kept (logged): the news thread tries again.
    let _ = hub.save();
    hub.settle();
}

/// The user removes a context chip (`chips`): its plugin hears it was
/// dismissed. `not_found` once it is gone (sent, or removed elsewhere).
fn chip_remove(
    hub: &Hub,
    conn: &Conn,
    session_id: &str,
    chip: u64,
) -> Result<serde_json::Value, Failure> {
    if !conn.has(caps::CHIPS) {
        return Err((
            ErrorCode::BadRequest,
            "session.chip_remove needs the chips capability".into(),
        ));
    }
    let session = hub
        .session(session_id)
        .ok_or_else(|| no_session(session_id))?;
    match session.dismiss_chip(chip) {
        true => Ok(json!({})),
        false => Err((ErrorCode::NotFound, format!("no chip {chip}"))),
    }
}

fn with_session(
    hub: &Hub,
    session_id: &str,
    run: impl FnOnce(&Session) -> io::Result<()>,
) -> Result<serde_json::Value, Failure> {
    let session = hub
        .session(session_id)
        .ok_or_else(|| no_session(session_id))?;
    run(&session).map(|()| json!({})).map_err(|e| {
        let backend = session.backend_id();
        log::write(format!("session {session_id} ({backend}): {e}"));
        session_failure(&backend, &e)
    })
}

/// The error code a session's failure is told with.
fn code_of(e: &io::Error) -> ErrorCode {
    // The server is stopping and keeps the queue: as for a queue change.
    let held = (e.get_ref()).is_some_and(|e| matches!(e.downcast_ref(), Some(QueueError::Held)));
    match e.kind() {
        _ if held => ErrorCode::Unavailable,
        // A request or approval that is not (or no longer) open.
        io::ErrorKind::NotFound => ErrorCode::NotFound,
        // A disabled backend, or a folder it may not run in yet.
        io::ErrorKind::PermissionDenied => ErrorCode::Forbidden,
        // Something this backend cannot do, or a value it does not take.
        io::ErrorKind::Unsupported | io::ErrorKind::InvalidInput => ErrorCode::BadRequest,
        // The queue is full.
        io::ErrorKind::QuotaExceeded => ErrorCode::Busy,
        // Too large to queue (see `h7_core::queue::MAX_ITEM`).
        io::ErrorKind::FileTooLarge => ErrorCode::TooLarge,
        _ => ErrorCode::ClaudeFailed,
    }
}

/// The longest `send_id` taken.
const MAX_SEND_ID: usize = 128;

/// `session.send` with a `send_id`, sent with `send`: at most once (see
/// [`Hub::send`]).
fn send_once(
    hub: &Hub,
    session_id: &str,
    send_id: &str,
    send: impl FnOnce(&Session, &str) -> io::Result<Sent>,
) -> Result<serde_json::Value, Failure> {
    if send_id.is_empty() || send_id.len() > MAX_SEND_ID {
        return Err((
            ErrorCode::BadRequest,
            format!("a send_id is 1 to {MAX_SEND_ID} bytes"),
        ));
    }
    match hub.send(session_id, send_id, send) {
        None => Err(no_session(session_id)),
        Some(Ok(result)) => Ok(json!(result)),
        Some(Err(e)) => {
            let backend = (hub.session(session_id)).map(|s| s.backend_id().to_string());
            let backend = backend.as_deref().unwrap_or(h7_core::backends::DEFAULT);
            log::write(format!("session {session_id} ({backend}): {e}"));
            Err(session_failure(backend, &e))
        }
    }
}

// A queued message's `get` reply fits in a line: the core refuses to
// queue, or edit into, a message past `MAX_ITEM`.
const _: () = assert!(h7_core::queue::MAX_ITEM + 64 * 1024 <= h7_protocol::framing::MAX_LINE);

/// Changes or reads a queued message. A change made against an old rev
/// is a `bad_request`: the window looks again and retries. A window that
/// saw only the start of one (`cut`) reads it whole with `get` before it
/// edits it. A withdrawn message sent with a `send_id` has its receipt say
/// so (`withdrawn`): kept before the reply (see [`kept`]).
fn queue_change(
    hub: &Hub,
    session_id: &str,
    item: &str,
    rev: u64,
    op: QueueOp,
) -> Result<serde_json::Value, Failure> {
    let session = hub
        .session(session_id)
        .ok_or_else(|| no_session(session_id))?;
    let done = match op {
        QueueOp::Edit { text } => session.edit_queued(item, rev, &text).map(|()| json!({})),
        QueueOp::Withdraw => session.withdraw_queued(item, rev).map(|()| json!({})),
        QueueOp::Move { to } => (session.move_queued(item, rev, to as usize)).map(|()| json!({})),
        QueueOp::SendNow => session.send_queued_now(item, rev).map(|()| json!({})),
        QueueOp::Get => session.queued(item, rev).map(|whole| {
            json!(QueueGetResult {
                rev: whole.rev,
                text: whole.text.clone(),
                attachments: (whole.images.iter())
                    .map(|image| Attachment::Image {
                        media_type: image.media_type.clone(),
                        data: image.data.clone(),
                    })
                    .collect(),
            })
        }),
    };
    // What became of the receipts of the messages it changed.
    hub.keep_receipts(session_id);
    done.map_err(|e| {
        let code = match &e {
            QueueError::Gone(_) => ErrorCode::NotFound,
            QueueError::Changed(_) => ErrorCode::BadRequest,
            QueueError::TooLarge(_) => ErrorCode::TooLarge,
            QueueError::Held => ErrorCode::Unavailable,
            // It waits first in line again.
            QueueError::Unsent(_) => {
                log::write(format!("session {session_id}: {e}"));
                ErrorCode::ClaudeFailed
            }
        };
        (code, e.to_string())
    })
}

/// What a session's error is sent as. Wire codes stay the ones clients
/// know: `claude_failed` is "the agent CLI failed", whichever backend it
/// is, so a non-Claude backend names itself in the message.
fn session_failure(backend: &str, e: &io::Error) -> Failure {
    let code = code_of(e);
    let message = match backend {
        h7_core::backends::DEFAULT => e.to_string(),
        other => format!("{other}: {e}"),
    };
    (code, message)
}

/// Sends to `session` with `send` once its backend is enabled. A backend
/// that may not run in the thread's folder yet has the window that sent
/// it asked whether to trust the folder.
fn sending<T>(
    hub: &Hub,
    conn: &Conn,
    session: &Session,
    send: impl FnOnce() -> io::Result<T>,
) -> io::Result<T> {
    let enabled = hub.core.check_backend_enabled(session);
    if let Some(warning) = hub.core.backend_config_warning() {
        log::write(warning);
    }
    enabled?;
    let sent = send();
    if matches!(&sent, Err(e) if e.kind() == io::ErrorKind::PermissionDenied) {
        ask_agent_trust(hub, conn, session);
    }
    sent.map_err(not_started)
}

/// A send's error, where its CLI could not be found: that is a failure to
/// start it, not a request for something missing (the session was there).
fn not_started(e: io::Error) -> io::Error {
    match e.kind() {
        io::ErrorKind::NotFound => io::Error::other(e.to_string()),
        _ => e,
    }
}

/// Asks the window that sent a message whether to trust the thread's
/// folder, if its agent could not start for want of that: H7 asks by itself
/// only about a folder with scripts or Claude settings.
fn ask_agent_trust(hub: &Hub, conn: &Conn, session: &Session) {
    let cwd = session.status().cwd;
    let id = session.backend_id();
    if id == h7_core::backends::DEFAULT || hub.core.folder_trusted(&cwd) {
        return;
    }
    let listed = hub.core.resolved_backends().registry.list();
    let agent = (listed.into_iter().find(|b| b.id == id)).map_or_else(|| id, |b| b.name);
    if let Some(ui) = hub
        .plugins
        .ask_agent_trust(cwd, agent, plugins::TrustFor::Message)
    {
        let shown = plugins::Shown {
            ui: vec![ui],
            ..plugins::Shown::default()
        };
        hub.deliver(Some(conn), shown);
    }
}

/// H7's and Claude's commands; with a session, those of its folder and its
/// CLI.
fn command_list(
    hub: &Hub,
    conn: &Conn,
    session_id: Option<String>,
    cwd: String,
) -> Result<serde_json::Value, Failure> {
    let (cli, cwd) = match &session_id {
        Some(id) => {
            let session = hub.session(id).ok_or_else(|| no_session(id))?;
            (session.slash_commands(), session.status().cwd)
        }
        None => (Vec::new(), PathBuf::from(cwd)),
    };
    let found = hub.core.commands(&cwd);
    let claude_names = conn.has(caps::COMMANDS_CLAUDE);
    // With no answer in time, the folder's last list will do. With none
    // either, a `claude:` list would neither name nor mark the Claude
    // commands their scripts shadow: picked, such a row would run the
    // script. `busy`, so the client keeps the list it has. An older client
    // gets H7's `/plugin` alone, as before.
    let scripts = match hub.plugins.commands_or_last(cwd) {
        Some(scripts) => with_v2(hub, scripts),
        None if claude_names => {
            return Err((
                ErrorCode::Busy,
                "the plugins did not list their commands in time".to_string(),
            ));
        }
        None => Vec::new(),
    };
    let h7 = h7_commands(scripts);
    let commands = commands::list(h7, &found, &cli, claude_names);
    Ok(json!(CommandsListResult { commands }))
}

/// A message `/claude:name ...` (in any case) as Claude gets it, `/name ...`, for a
/// client with `commands.claude`; any other as it is. `busy` when there
/// is no command list yet and the plugins do not give one soon: without it
/// a built-in's name (`/claude:help`) would be sent on.
fn claude_text(hub: &Hub, conn: &Conn, session_id: &str, text: String) -> Result<String, Failure> {
    if !conn.has(caps::COMMANDS_CLAUDE) || !commands::is_claude_text(&text) {
        return Ok(text);
    }
    let session = hub
        .session(session_id)
        .ok_or_else(|| no_session(session_id))?;
    let cwd = session.status().cwd;
    let found = hub.core.commands(&cwd);
    // The last list will do: this runs in the control lane, where waiting
    // on a slow script would hold back interrupts and approvals.
    let scripts = hub.plugins.commands_soon(cwd).ok_or_else(|| {
        (
            ErrorCode::Busy,
            "the plugins did not list their commands in time; send it again".to_string(),
        )
    })?;
    let scripts = with_v2(hub, scripts);
    let h7 = h7_commands(scripts);
    match commands::to_claude(&text, &h7, &found, &session.slash_commands()) {
        Ok(sent) => Ok(sent.unwrap_or(text)),
        Err(message) => Err((ErrorCode::BadRequest, message)),
    }
}

/// The v1 scripts' commands with the v2 plugins': a v2 command takes the
/// place of a script's of the same name.
fn with_v2(hub: &Hub, mut scripts: Vec<ScriptCommand>) -> Vec<ScriptCommand> {
    let v2 = hub.plugins_v2.commands();
    scripts.retain(|c| c.builtin || !v2.iter().any(|v| v.name == c.name));
    scripts.extend(v2);
    scripts
}

/// H7's built-ins, `/plugin` among them, then scripts' commands.
fn h7_commands(scripts: Vec<ScriptCommand>) -> Vec<Command> {
    let mut h7: Vec<Command> = scripts
        .into_iter()
        .map(|c| Command {
            name: c.name,
            description: c.description,
            source: if c.builtin {
                Source::H7
            } else {
                Source::Script
            },
            detail: (!c.builtin).then_some(c.script),
            runs: true,
            sends: None,
        })
        .collect();
    // `/plugin` is H7's own, handled here rather than by a script.
    let at = h7.iter().take_while(|c| c.source == Source::H7).count();
    h7.insert(
        at,
        Command {
            name: PLUGIN.into(),
            description: "Plugins: /plugin search|info|install|update|remove|list|reset-defaults"
                .into(),
            source: Source::H7,
            detail: None,
            runs: true,
            sends: None,
        },
    );
    h7.insert(
        at + 1,
        Command {
            name: INFO.into(),
            description: "This thread: its folder, chat and environment".into(),
            source: Source::H7,
            detail: None,
            runs: true,
            sends: None,
        },
    );
    h7
}

/// Runs a built-in or script command, in the session's folder if there is
/// one; what it shows goes to the client before the reply.
fn run_command(
    hub: &Arc<Hub>,
    conn: &Conn,
    session_id: Option<String>,
    cwd: String,
    name: String,
    args: String,
) -> Result<serde_json::Value, Failure> {
    let session = match session_id {
        Some(id) => {
            let session = hub.session(&id).ok_or_else(|| no_session(&id))?;
            Some((id, session))
        }
        None => None,
    };
    let cwd = match &session {
        Some((_, session)) => session.status().cwd,
        None => PathBuf::from(cwd),
    };
    let args = args.trim().to_string();
    if name == INFO {
        let (session_id, lines) = match session {
            Some((id, session)) => {
                let lines = info_lines(&id, &session.status(), session.env_lines());
                (Some(id), lines)
            }
            None => (None, vec!["/info: no thread yet".to_string()]),
        };
        for text in lines {
            tell(hub, conn, session_id.clone(), text, Level::Info);
        }
        return Ok(json!(CommandRunResult { handled: true }));
    }
    // Tests change a thread's agent with it: never in a normal build.
    #[cfg(feature = "testkit")]
    if name == "testkit-swap" {
        let (id, _) = session.ok_or_else(|| no_session("given"))?;
        hub.swap_backend(&id, &args)?;
        return Ok(json!(CommandRunResult { handled: true }));
    }
    if name == PLUGIN {
        plugin_command(hub, conn, session.map(|(id, _)| id), args);
        return Ok(json!(CommandRunResult { handled: true }));
    }
    let thread = session.as_ref().map(|(id, _)| id.as_str());
    if let Some(ran) = hub.plugins_v2.run_command_in(&name, &args, conn.id, thread) {
        let handled = v2_answered(conn, ran, || format!("/{name}"))?;
        return Ok(json!(CommandRunResult { handled }));
    }
    // What it shows goes to `conn` from the plugins' thread (see
    // `Plugins::run`); `answered` has nothing left to send then.
    let call = hub
        .plugins
        .run(cwd, name.clone(), args, session, conn.clone());
    plugins_ran(hub);
    let handled = answered(hub, conn, call, || format!("/{name}"))?;
    Ok(json!(CommandRunResult { handled }))
}

/// Whether a script took a command or key, after what it showed went to
/// the client. One the plugins did not answer in time is `busy`, never
/// "not handled": a client would send a command it does not handle to
/// Claude as typed.
fn answered(
    hub: &Hub,
    conn: &Conn,
    call: plugins::Call<plugins::Shown>,
    what: impl FnOnce() -> String,
) -> Result<bool, Failure> {
    match call {
        plugins::Call::Done(shown) => {
            hub.deliver(Some(conn), shown);
            Ok(true)
        }
        plugins::Call::NotFound => Ok(false),
        plugins::Call::TimedOut => Err((
            ErrorCode::Busy,
            format!(
                "{} got no answer from the plugins in time; it may still finish",
                what()
            ),
        )),
    }
}

/// Whether a v2 plugin took a command or key, as [`answered`] says it
/// for v1. One that failed (did not load, is off, or its `Run` threw) was
/// taken: the window gets a short notice, and nothing goes to Claude. The
/// error's own text and trace are only in `server.log` (spec 7.4).
fn v2_answered(
    conn: &Conn,
    ran: crate::plugins_v2::Ran,
    what: impl FnOnce() -> String,
) -> Result<bool, Failure> {
    use crate::plugins_v2::Ran;
    match ran {
        Ran::Done => Ok(true),
        Ran::Unhandled => Ok(false),
        Ran::Failed(why) => {
            conn.send(ServerMessage::Ui {
                ui_id: next_ui_id(),
                session_id: None,
                piece: UiPiece::Notice {
                    text: format!("{} failed: {why} (details in server.log)", what()),
                    level: Level::Warn,
                },
            });
            Ok(true)
        }
        Ran::Late => Err((
            ErrorCode::Busy,
            format!(
                "{} got no answer from its plugin in time; it may still finish",
                what()
            ),
        )),
    }
}

/// The built-in `/plugin` command.
const PLUGIN: &str = "plugin";

/// The built-in `/info` command: the thread, its folder and environment.
const INFO: &str = "info";

/// What `/info` shows about thread `id`: then its environment, `env`.
fn info_lines(id: &str, status: &h7_core::Status, env: Vec<String>) -> Vec<String> {
    let chat = status.session_id.as_deref().unwrap_or("none yet");
    let head = [
        format!("thread {id} · chat {chat}"),
        format!("folder: {}", status.cwd.display()),
    ];
    head.into_iter().chain(env).collect()
}

/// The plugin `/plugin info` is about: the first name after `info`, past
/// the options (`--registry` and `--ref` take a value).
fn info_name(words: &[String]) -> Option<&str> {
    let mut rest = words.iter();
    let mut command = None;
    while let Some(word) = rest.next() {
        match word.as_str() {
            // As Python's argparse reads them: a long option may be cut
            // short (`--reg`), and `--registry=x` holds its value.
            w if w.len() > 3
                && !w.contains('=')
                && ("--registry".starts_with(w) || "--ref".starts_with(w)) =>
            {
                rest.next();
            }
            w if w.starts_with('-') => {}
            w if command.is_none() => command = Some(w),
            w => return (command == Some("info")).then_some(w),
        }
    }
    None
}

/// A plugin's health as notices under a `health:` line, each at its
/// check's level.
fn health_notices(checks: Vec<Check>) -> impl Iterator<Item = Ui> {
    let head = (!checks.is_empty()).then(|| (String::from("  health:"), None));
    let lines = checks
        .into_iter()
        .map(|c| (format!("    {}", c.line()), c.level));
    head.into_iter().chain(lines).map(|(text, level)| Ui {
        ui_id: next_ui_id(),
        piece: UiPiece::Notice {
            text,
            level: level.unwrap_or(Level::Info),
        },
        script: String::new(),
    })
}

/// Runs `/plugin <args>` with the install handler, off the connection's
/// thread (it may fetch from the network); its output comes back as
/// notices. An install or remove changes `<home>/scripts`, and the scripts
/// reload as for any change there.
fn plugin_command(hub: &Arc<Hub>, conn: &Conn, session_id: Option<String>, args: String) {
    let hub = Arc::clone(hub);
    let conn = conn.clone();
    if let Some(name) = settings_name(&args) {
        return settings(&hub, &conn, session_id, name);
    }
    std::thread::spawn(move || {
        let words = pkg::split(&args).unwrap_or_default();
        let mut out = pkg::run(hub.core.h7_home(), &args);
        // A plugin that shows a Discord activity: how the connection is.
        if let [info, name] = &words[..]
            && info == "info"
            && let Some(line) =
                crate::presence::info_line(hub.core.h7_home(), name, || hub.presence.describe())
        {
            out.lines.push(line);
        }
        // How the plugin is, as H7 sees it and as it says.
        let health = match info_name(&words) {
            Some(name) => match hub.plugins.health(name.to_string()) {
                plugins::Call::Done(checks) => checks,
                plugins::Call::NotFound => Vec::new(),
                plugins::Call::TimedOut => {
                    vec![Check::at(Level::Warn, "the plugins did not answer in time")]
                }
            },
            None => Vec::new(),
        };
        let marked = out.lines.iter().any(|l| l.starts_with("error"));
        let ui = out
            .lines
            .into_iter()
            .map(|text| {
                let error = text.starts_with("error") || (out.failed && !marked);
                let level = if error { Level::Error } else { Level::Info };
                Ui {
                    ui_id: next_ui_id(),
                    piece: UiPiece::Notice { text, level },
                    script: String::new(),
                }
            })
            .chain(health_notices(health))
            .collect();
        let shown = plugins::Shown {
            session_id,
            ui,
            ..plugins::Shown::default()
        };
        hub.deliver(Some(&conn), shown);
    });
}

/// The plugin `/plugin settings <name>` is about.
fn settings_name(args: &str) -> Option<String> {
    let words = pkg::split(args).ok()?;
    match &words[..] {
        [settings, name] if settings == "settings" => Some(name.clone()),
        _ => None,
    }
}

/// A notice for `conn` about no thread in particular.
fn tell(hub: &Hub, conn: &Conn, session_id: Option<String>, text: String, level: Level) {
    let ui = vec![Ui {
        ui_id: next_ui_id(),
        piece: UiPiece::Notice { text, level },
        script: String::new(),
    }];
    let shown = plugins::Shown {
        session_id,
        ui,
        ..plugins::Shown::default()
    };
    hub.deliver(Some(conn), shown);
}

/// `/plugin settings <name>`: the plugin's settings form, built by H7 from
/// its manifest. A window that cannot draw a form is told where the
/// settings are instead.
fn settings(hub: &Arc<Hub>, conn: &Conn, session_id: Option<String>, name: String) {
    let form = UiPiece::Form {
        key: String::new(),
        title: String::new(),
        fields: Vec::new(),
        note: None,
        rev: String::new(),
    };
    if !conn.wants(&form) {
        let text =
            format!("settings need a newer H7 window; or edit [plugins.{name}] in config.toml");
        return tell(hub, conn, session_id, text, Level::Warn);
    }
    match hub.plugins.settings_form(name.clone()) {
        plugins::Call::Done(Ok(ui)) => {
            // To this window alone: a form is no thread's.
            let shown = plugins::Shown {
                ui: vec![ui],
                ..plugins::Shown::default()
            };
            hub.deliver(Some(conn), shown);
        }
        plugins::Call::Done(Err(why)) => tell(hub, conn, session_id, why, Level::Warn),
        plugins::Call::NotFound => tell(
            hub,
            conn,
            session_id,
            format!("no plugin {name}"),
            Level::Warn,
        ),
        plugins::Call::TimedOut => tell(
            hub,
            conn,
            session_id,
            "the plugins did not answer in time; try again".into(),
            Level::Warn,
        ),
    }
}

/// `ui.form.reply`: the form again (saved, reset, or with what was
/// wrong), or closed.
fn form_reply(
    hub: &Hub,
    conn: &Conn,
    ui_id: String,
    rev: String,
    op: h7_protocol::FormOp,
    values: std::collections::BTreeMap<String, serde_json::Value>,
) -> Result<serde_json::Value, Failure> {
    if !conn.wants(&UiPiece::Form {
        key: String::new(),
        title: String::new(),
        fields: Vec::new(),
        note: None,
        rev: String::new(),
    }) {
        return Err((
            ErrorCode::BadRequest,
            "ui.form.reply needs the ui.form capability".into(),
        ));
    }
    match hub.plugins.form_reply(ui_id.clone(), rev, op, values) {
        plugins::Call::Done(Ok(again)) => {
            if let Some(ui) = again {
                let shown = plugins::Shown {
                    ui: vec![ui],
                    ..plugins::Shown::default()
                };
                hub.deliver(Some(conn), shown);
            }
            Ok(json!({}))
        }
        plugins::Call::Done(Err(why)) => Err((ErrorCode::NotFound, why)),
        plugins::Call::NotFound => Err((ErrorCode::NotFound, format!("no form {ui_id}"))),
        plugins::Call::TimedOut => Err((
            ErrorCode::Busy,
            "the plugins did not answer in time; try again".into(),
        )),
    }
}

/// Passes a key to the scripts: one they bound, or one for their open
/// screen or popup `view`.
fn ui_key(
    hub: &Hub,
    conn: &Conn,
    session_id: Option<String>,
    mut key: plugins::Key,
) -> Result<serde_json::Value, Failure> {
    let session = match session_id {
        Some(id) => {
            let session = hub.session(&id).ok_or_else(|| no_session(&id))?;
            Some((id, session))
        }
        None => None,
    };
    if let Some((_, session)) = &session {
        key.cwd = session.status().cwd;
    }
    key.session = session;
    if key.view.is_none()
        && let Some(ran) = hub
            .plugins_v2
            .key(&key.key, &hub.plugins.keys(&key.cwd), conn.id)
    {
        let handled = v2_answered(conn, ran, || format!("key {}", key.key))?;
        return Ok(json!(UiKeyResult { handled }));
    }
    let name = key.key.clone();
    let call = hub.plugins.key(key);
    plugins_ran(hub);
    let handled = answered(hub, conn, call, || format!("key {name}"))?;
    Ok(json!(UiKeyResult { handled }))
}

/// The reply's lines for request `id`: a subagent and its own events so
/// far, in parts that fit a line (see [`crate::conn::agent_lines`]); with
/// `whole`, tool output as whole lines (see [`events::WholeLines`]).
fn agent(
    hub: &Hub,
    id: u64,
    session_id: &str,
    agent_id: &str,
    whole: bool,
) -> Result<Vec<String>, Failure> {
    let session = hub
        .session(session_id)
        .ok_or_else(|| no_session(session_id))?;
    let (agent, own) = session
        .agent(agent_id)
        .ok_or_else(|| (ErrorCode::NotFound, format!("no agent {agent_id}")))?;
    let cwd = session.status().cwd;
    let events = own
        .iter()
        .enumerate()
        .filter_map(
            |(i, e)| match events::nested(agent_id, i as u64, e, &cwd)? {
                h7_protocol::Event::AgentEvent { event, .. } => Some(*event),
                _ => None,
            },
        )
        .collect::<Vec<_>>();
    let events = if whole {
        events::WholeLines::owned(events)
    } else {
        events
    };
    // Live events from this index on may reach the window before or
    // after this reply: it drops those the reply has.
    Ok(crate::conn::agent_lines(
        id,
        session_id,
        &events::agent(&agent),
        &events,
        own.len() as u64,
    ))
}

/// A message's attachments as images for the CLI, or why they cannot go:
/// too many, too large, not an image type the model reads, or not base64.
fn images(attachments: Vec<Attachment>) -> Result<Vec<Image>, Failure> {
    const TYPES: [&str; 4] = ["image/png", "image/jpeg", "image/gif", "image/webp"];
    let bad = |why: String| (ErrorCode::BadRequest, why);
    if attachments.len() > MAX_IMAGES {
        let n = attachments.len();
        return Err(bad(format!(
            "{n} images: a message takes at most {MAX_IMAGES}"
        )));
    }
    let mut images = Vec::new();
    for (i, attachment) in attachments.into_iter().enumerate() {
        let Attachment::Image { media_type, data } = attachment;
        let n = i + 1;
        if !TYPES.contains(&media_type.as_str()) {
            return Err(bad(format!(
                "image #{n} is {media_type}: send PNG, JPEG, GIF or WebP"
            )));
        }
        // At most two `=` of padding, and none inside.
        let body = data.trim_end_matches('=');
        let padding = data.len() - body.len();
        let base64 = !data.is_empty()
            && data.len() % 4 == 0
            && padding <= 2
            && (body.bytes()).all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
        if !base64 {
            return Err(bad(format!("image #{n} is not base64")));
        }
        // The API's limit is on the base64, not on the image it decodes to.
        if data.len() > MAX_IMAGE_BYTES {
            let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
            return Err(bad(format!(
                "image #{n} is {:.1} MB: images can be at most {} MB",
                mb(data.len() / 4 * 3 - padding),
                mb(MAX_IMAGE_BYTES / 4 * 3)
            )));
        }
        images.push(Image { media_type, data });
    }
    Ok(images)
}

fn no_session(session_id: &str) -> Failure {
    (ErrorCode::NotFound, format!("no session {session_id}"))
}

/// The most characters of a client's id an error repeats.
const ECHO: usize = 64;

/// `id` as an error repeats it: at most [`ECHO`] characters, then `...`.
fn cut_id(id: &str) -> String {
    match id.char_indices().nth(ECHO) {
        Some((end, _)) => format!("{}...", &id[..end]),
        None => id.to_string(),
    }
}

#[cfg(test)]
mod cut_tests {
    use super::{ECHO, cut_id};

    #[test]
    fn a_long_id_is_cut_and_a_short_one_kept() {
        assert_eq!(cut_id("git/branch#w1"), "git/branch#w1");
        let long = "\u{e9}".repeat(ECHO + 10);
        assert_eq!(cut_id(&long), format!("{}...", "\u{e9}".repeat(ECHO)));
    }
}

#[cfg(test)]
mod info_tests {
    use super::info_name;

    fn name(line: &str) -> Option<String> {
        let words: Vec<String> = line.split(' ').map(String::from).collect();
        info_name(&words).map(String::from)
    }

    #[test]
    fn the_name_info_is_about_is_found_past_the_options() {
        assert_eq!(name("info pipe").as_deref(), Some("pipe"));
        assert_eq!(name("info pipe --registry r").as_deref(), Some("pipe"));
        assert_eq!(name("--ref staging info pipe").as_deref(), Some("pipe"));
        assert_eq!(name("--force info pipe").as_deref(), Some("pipe"));
        assert_eq!(name("info --reg r pipe").as_deref(), Some("pipe"));
        assert_eq!(name("info --registry=r pipe").as_deref(), Some("pipe"));
        assert_eq!(name("install pipe"), None);
        assert_eq!(name("info"), None);
    }
}

/// `ui.load`'s pieces with the v2 runtime's notices kept for the next
/// window, and the v2 plugins' keys in the keys piece. The two runtimes'
/// keys are resolved in one map, so a v2 key here is one v2 won: it takes
/// the place of a script's that is its key, or starts or is started by it
/// (`ctrl+b` and `ctrl+b x`), as `ui.key` gives v2 the key first.
fn with_v2_load(hub: &Hub, mut pieces: Vec<Ui>) -> Vec<Ui> {
    // A v2 plugin set the palette or motion: its Theme pieces take the
    // place of a v1 script's, else they come first, theme then motion, as
    // the v1 defaults sent them: a window gets one theme and one motion,
    // before the keys.
    let core = hub.plugins_v2.core();
    if core.theme_used() {
        let mut first = 0;
        for piece in core.theme.pieces() {
            let kind = std::mem::discriminant(&piece);
            match pieces
                .iter_mut()
                .find(|ui| std::mem::discriminant(&ui.piece) == kind)
            {
                Some(ui) => {
                    ui.piece = piece;
                    ui.script = String::new();
                }
                None => {
                    let ui = Ui {
                        ui_id: next_ui_id(),
                        piece,
                        script: String::new(),
                    };
                    pieces.insert(first.min(pieces.len()), ui);
                    first += 1;
                }
            }
        }
    }
    // v1's empty words piece only says no v1 script set any. The working
    // words are a v2 plugin's now, sent to every window once it has run:
    // an empty piece in a load answered after that would put the client's
    // own "Thinking" back over them.
    pieces.retain(|ui| !matches!(&ui.piece, UiPiece::Words { words, .. } if words.is_empty()));
    // A v2 plugin's working words come after v1's, so they win.
    if let Some(piece) = hub.plugins_v2.words() {
        pieces.push(Ui {
            ui_id: next_ui_id(),
            piece,
            script: String::new(),
        });
    }
    for text in hub.plugins_v2.take_notices() {
        pieces.push(Ui {
            ui_id: next_ui_id(),
            piece: UiPiece::Notice {
                text,
                level: Level::Warn,
            },
            script: String::new(),
        });
    }
    let v1: Vec<_> = (pieces.iter())
        .flat_map(|ui| match &ui.piece {
            UiPiece::Keys { bindings } => bindings.clone(),
            _ => Vec::new(),
        })
        .collect();
    let v2 = hub.plugins_v2.bindings(&v1);
    if v2.is_empty() {
        return pieces;
    }
    let keys = pieces.iter_mut().rev().find_map(|ui| match &mut ui.piece {
        UiPiece::Keys { bindings } => Some(bindings),
        _ => None,
    });
    match keys {
        Some(bindings) => {
            bindings.retain(|b| !v2.iter().any(|v| keymap::overlaps(&v.key, &b.key)));
            bindings.extend(v2);
        }
        None => pieces.push(Ui {
            ui_id: next_ui_id(),
            piece: UiPiece::Keys { bindings: v2 },
            script: String::new(),
        }),
    }
    pieces
}

/// How long `ui.load` waits for the eager v2 plugins to load.
const LOAD_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// The v2 keys changed after windows loaded theirs (a plugin loaded later
/// set `Input:Idle`, or one that had went): each window that loaded gets
/// its keys piece again, its folder's v1 keys with v2's as `ui.load`
/// puts them.
pub(crate) fn send_keys_again(hub: &Hub) {
    for (window, folder) in hub.loaded_windows() {
        let mut bindings = hub.plugins.keys(&folder);
        let v2 = hub.plugins_v2.bindings(&bindings);
        bindings.retain(|b| !v2.iter().any(|v| keymap::overlaps(&v.key, &b.key)));
        bindings.extend(v2);
        let message = ServerMessage::Ui {
            ui_id: next_ui_id(),
            session_id: None,
            piece: UiPiece::Keys { bindings },
        };
        hub.send_with_cap(window, caps::UI_KEYS, message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // A message sent to a held queue (the server stopping) was told
    // `claude_failed`, though a change to that queue is `unavailable`.
    #[test]
    fn a_send_to_a_held_queue_is_unavailable() {
        let held = io::Error::new(io::ErrorKind::NotConnected, QueueError::Held);
        assert_eq!(code_of(&held), ErrorCode::Unavailable);
        let gone = io::Error::new(io::ErrorKind::NotConnected, "the session is closed");
        assert_eq!(code_of(&gone), ErrorCode::ClaudeFailed);
    }
}

#[cfg(test)]
mod info_command_tests {
    use std::path::PathBuf;

    use super::info_lines;

    #[test]
    fn info_shows_the_thread_its_folder_then_its_environment() {
        let status = h7_core::Status {
            cwd: PathBuf::from("/work"),
            session_id: Some("c1".into()),
            model: None,
            mode: "default".into(),
            effort: None,
            context_tokens: 0,
            context_window: 0,
            cost_usd: 0.0,
            busy: false,
            running: false,
        };
        let env = vec!["PATH: 2 folders, first /work/bin".to_string()];
        let lines = info_lines("s1-1", &status, env);
        assert_eq!(lines[0], "thread s1-1 · chat c1");
        assert_eq!(
            lines[1],
            format!("folder: {}", PathBuf::from("/work").display())
        );
        assert_eq!(lines[2], "PATH: 2 folders, first /work/bin");
    }
}

#[cfg(test)]
mod failure_tests {
    use std::io;

    use h7_protocol::ErrorCode;

    use super::{not_started, session_failure};

    fn failure(backend: &str, kind: io::ErrorKind) -> (ErrorCode, String) {
        session_failure(backend, &io::Error::new(kind, "why"))
    }

    #[test]
    fn each_kind_gets_a_code_clients_already_know() {
        for (kind, code) in [
            (io::ErrorKind::NotFound, ErrorCode::NotFound),
            (io::ErrorKind::PermissionDenied, ErrorCode::Forbidden),
            (io::ErrorKind::Unsupported, ErrorCode::BadRequest),
            (io::ErrorKind::InvalidInput, ErrorCode::BadRequest),
            (io::ErrorKind::BrokenPipe, ErrorCode::ClaudeFailed),
            (io::ErrorKind::NotConnected, ErrorCode::ClaudeFailed),
        ] {
            for backend in ["claude", "codex"] {
                assert_eq!(failure(backend, kind).0, code, "{backend} {kind:?}");
            }
        }
    }

    #[test]
    fn a_failure_names_its_backend_unless_it_is_claude() {
        let claude = failure("claude", io::ErrorKind::BrokenPipe).1;
        assert_eq!(claude, "why");
        let codex = failure("codex", io::ErrorKind::BrokenPipe).1;
        assert_eq!(codex, "codex: why");
    }

    #[test]
    fn a_cli_that_cannot_be_found_is_a_failure_to_start_it() {
        let e = not_started(io::Error::new(io::ErrorKind::NotFound, "no codex"));
        assert_eq!(session_failure("codex", &e).0, ErrorCode::ClaudeFailed);
        assert_eq!(e.to_string(), "no codex");
        let e = not_started(io::Error::new(io::ErrorKind::PermissionDenied, "off"));
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
    }
}
