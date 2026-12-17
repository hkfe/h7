//! What each request does. Every request gets exactly one reply, sent
//! through the connection.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use h7_core::{Approval, Image, Open, Scope as CoreScope, Session};
use h7_lua::{Level, Ui, UiPiece, next_ui_id};
use h7_protocol::{
    Attachment, Chat, ChatsListResult, ClientMessage, Command, CommandRunResult,
    CommandsListResult, Decision, ErrorCode, MAX_IMAGE_BYTES, MAX_IMAGES, Scope,
    SessionCloseResult, SessionsListResult, Source, UiItem, UiKeyResult, UiLoadResult,
};
use serde_json::json;

use crate::commands;
use crate::conn::Conn;
use crate::events;
use crate::hub::Hub;
use crate::log;
use crate::pkg;
use crate::plugins;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Flow {
    Continue,
    /// The client asked the server to stop; the reply is queued.
    Stop,
}

/// A failed request: its error code and message.
type Failure = (ErrorCode, String);

pub fn handle(hub: &std::sync::Arc<Hub>, conn: &Conn, message: ClientMessage) -> Flow {
    let id = message.id();
    let result = match message {
        // The connection answers `hello` itself; nothing gets here.
        ClientMessage::Hello { .. } => Ok(json!({})),
        ClientMessage::ChatsList { cwd, scope, .. } => Ok(json!(chats(hub, cwd, scope))),
        ClientMessage::SessionOpen { chat_id, cwd, .. } => {
            return reply_attach(conn, id, open(hub, chat_id, cwd), hub);
        }
        ClientMessage::SessionAttach { session_id, .. } => {
            return reply_attach(conn, id, Ok(session_id), hub);
        }
        ClientMessage::SessionDetach { session_id, .. } => hub
            .detach(&session_id, conn.id)
            .then(|| json!({}))
            .ok_or_else(|| no_session(&session_id)),
        ClientMessage::SessionClose {
            session_id,
            if_unused,
            ..
        } => match hub.close(&session_id, if_unused.then_some(conn.id)) {
            Some(true) => Ok(json!(SessionCloseResult { closed: true })),
            // Used: this window only lets it go.
            Some(false) if hub.detach(&session_id, conn.id) => {
                Ok(json!(SessionCloseResult { closed: false }))
            }
            _ => Err(no_session(&session_id)),
        },
        ClientMessage::SessionSend {
            session_id,
            text,
            attachments,
            ..
        } => match images(attachments.unwrap_or_default()) {
            Ok(images) => with_session(hub, &session_id, |s| s.send_with(&text, &images)),
            Err(failure) => Err(failure),
        },
        ClientMessage::SessionApprove {
            session_id,
            request_id,
            decision,
            input,
            reason,
            ..
        } => {
            let approval = match (decision, input) {
                (Decision::Always, _) => {
                    return reply(
                        conn,
                        id,
                        with_session(hub, &session_id, |s| s.approve_always(&request_id)),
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
            with_session(hub, &session_id, |s| s.interrupt())
        }
        ClientMessage::SessionSetModel {
            session_id, model, ..
        } => with_session(hub, &session_id, |s| s.set_model(&model)),
        ClientMessage::SessionSetMode {
            session_id, mode, ..
        } => with_session(hub, &session_id, |s| s.set_mode(&mode)),
        ClientMessage::SessionAgent {
            session_id,
            agent_id,
            ..
        } => {
            return match agent(hub, id, &session_id, &agent_id) {
                Ok(lines) => {
                    for line in lines {
                        conn.send_line(line.into());
                    }
                    Flow::Continue
                }
                Err(failure) => reply(conn, id, Err(failure)),
            };
        }
        ClientMessage::SessionsList { .. } => Ok(json!(SessionsListResult {
            sessions: hub.infos()
        })),
        ClientMessage::CommandsList {
            session_id, cwd, ..
        } => command_list(hub, session_id, cwd),
        ClientMessage::CommandRun {
            session_id,
            cwd,
            name,
            args,
            ..
        } => run_command(hub, conn, session_id, cwd, name, args),
        ClientMessage::UiReply { ui_id, value, .. } => {
            match hub.plugins.reply(ui_id.clone(), value) {
                Some(shown) => {
                    hub.deliver(Some(conn), shown);
                    Ok(json!({}))
                }
                None => Err((ErrorCode::NotFound, format!("no pick-list {ui_id}"))),
            }
        }
        ClientMessage::UiLoad { cwd, .. } => {
            let pieces = hub
                .plugins
                .load(PathBuf::from(cwd))
                .into_iter()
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
            ..
        } => {
            let size = h7_lua::Size { columns, rows };
            ui_key(hub, conn, session_id, cwd, key, view, size)
        }
        ClientMessage::ServerStop { .. } => {
            // Every window hears it is on purpose: none starts a new server.
            hub.stopping();
            conn.ok(id, json!({}));
            return Flow::Stop;
        }
    };
    reply(conn, id, result)
}

fn reply(conn: &Conn, id: u64, result: Result<serde_json::Value, Failure>) -> Flow {
    match result {
        Ok(value) => conn.ok(id, value),
        Err((code, message)) => conn.error(Some(id), code, message),
    }
    Flow::Continue
}

fn chats(hub: &Hub, cwd: String, scope: Scope) -> ChatsListResult {
    let cwd = PathBuf::from(cwd);
    let scope = match scope {
        Scope::Here => CoreScope::Here(cwd),
        Scope::All => CoreScope::All(cwd),
    };
    let chats = hub
        .core
        .chats(scope)
        .into_iter()
        .map(|(c, e)| chat(c, e))
        .collect();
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

/// The session to attach for `session.open`.
fn open(
    hub: &std::sync::Arc<Hub>,
    chat_id: Option<String>,
    cwd: String,
) -> Result<String, Failure> {
    match chat_id {
        Some(chat_id) => hub.open_chat(&chat_id).map_err(|e| match e.kind() {
            io::ErrorKind::NotFound => (ErrorCode::NotFound, e.to_string()),
            _ => (ErrorCode::Internal, e.to_string()),
        }),
        None => {
            let cwd = PathBuf::from(cwd);
            if !cwd.is_dir() {
                let why = format!("{} is not a folder", cwd.display());
                return Err((ErrorCode::BadRequest, why));
            }
            let session = hub
                .core
                .open(Open::New(cwd))
                .map_err(|e| (ErrorCode::Internal, e.to_string()))?;
            Ok(hub.add(session))
        }
    }
}

fn reply_attach(conn: &Conn, id: u64, session: Result<String, Failure>, hub: &Hub) -> Flow {
    match session {
        Ok(session_id) if hub.attach(&session_id, conn, id) => {}
        Ok(session_id) => {
            let (code, message) = no_session(&session_id);
            conn.error(Some(id), code, message);
        }
        Err((code, message)) => conn.error(Some(id), code, message),
    }
    Flow::Continue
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
        log::write(format!("session {session_id}: {e}"));
        let code = match e.kind() {
            io::ErrorKind::NotFound => ErrorCode::NotFound,
            _ => ErrorCode::ClaudeFailed,
        };
        (code, e.to_string())
    })
}

/// H7's and Claude's commands; with a session, those of its folder and its
/// CLI.
fn command_list(
    hub: &Hub,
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
    let mut h7: Vec<Command> = hub
        .plugins
        .commands(cwd)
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
        },
    );
    let commands = commands::list(h7, &found, &cli);
    Ok(json!(CommandsListResult { commands }))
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
    if name == PLUGIN {
        plugin_command(hub, conn, session.map(|(id, _)| id), args);
        return Ok(json!(CommandRunResult { handled: true }));
    }
    let shown = hub.plugins.run(cwd, name, args, session);
    let handled = shown.is_some();
    if let Some(shown) = shown {
        hub.deliver(Some(conn), shown);
    }
    Ok(json!(CommandRunResult { handled }))
}

/// The built-in `/plugin` command.
const PLUGIN: &str = "plugin";

/// Runs `/plugin <args>` with the install handler, off the connection's
/// thread (it may fetch from the network); its output comes back as
/// notices. An install or remove changes `<home>/scripts`, and the scripts
/// reload as for any change there.
fn plugin_command(hub: &Arc<Hub>, conn: &Conn, session_id: Option<String>, args: String) {
    let hub = Arc::clone(hub);
    let conn = conn.clone();
    std::thread::spawn(move || {
        let mut out = pkg::run(hub.core.h7_home(), &args);
        // A plugin that shows a Discord activity: how the connection is.
        if let [info, name] = args.split_whitespace().collect::<Vec<_>>()[..]
            && info == "info"
            && let Some(line) =
                crate::presence::info_line(hub.core.h7_home(), name, || hub.presence.describe())
        {
            out.lines.push(line);
        }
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
            .collect();
        hub.deliver(Some(&conn), plugins::Shown { session_id, ui });
    });
}

/// Passes a key to the scripts: one they bound, or one for their open
/// screen or popup `view`.
fn ui_key(
    hub: &Hub,
    conn: &Conn,
    session_id: Option<String>,
    cwd: String,
    key: String,
    view: Option<String>,
    size: h7_lua::Size,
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
    let shown = hub.plugins.key(plugins::Key {
        cwd,
        key,
        view,
        size,
        session,
    });
    let handled = shown.is_some();
    if let Some(shown) = shown {
        hub.deliver(Some(conn), shown);
    }
    Ok(json!(UiKeyResult { handled }))
}

/// The reply's lines for request `id`: a subagent and its own events so
/// far, in parts that fit a line (see [`crate::conn::agent_lines`]).
fn agent(hub: &Hub, id: u64, session_id: &str, agent_id: &str) -> Result<Vec<String>, Failure> {
    let session = hub
        .session(session_id)
        .ok_or_else(|| no_session(session_id))?;
    let (agent, own) = session
        .agent(agent_id)
        .ok_or_else(|| (ErrorCode::NotFound, format!("no agent {agent_id}")))?;
    let events = own
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match events::nested(agent_id, i as u64, e)? {
            h7_protocol::Event::AgentEvent { event, .. } => Some(*event),
            _ => None,
        })
        .collect::<Vec<_>>();
    Ok(crate::conn::agent_lines(
        id,
        session_id,
        &events::agent(&agent),
        &events,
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
        let base64 = data.len() % 4 == 0
            && (data.trim_end_matches('=').bytes())
                .all(|b| b.is_ascii_alphanumeric() || b == b'+' || b == b'/');
        if !base64 || data.is_empty() {
            return Err(bad(format!("image #{n} is not base64")));
        }
        let size = data.len() / 4 * 3 - (data.len() - data.trim_end_matches('=').len());
        if size > MAX_IMAGE_BYTES {
            let mb = |b: usize| b as f64 / (1024.0 * 1024.0);
            return Err(bad(format!(
                "image #{n} is {:.1} MB: images can be at most {:.0} MB",
                mb(size),
                mb(MAX_IMAGE_BYTES)
            )));
        }
        images.push(Image { media_type, data });
    }
    Ok(images)
}

fn no_session(session_id: &str) -> Failure {
    (ErrorCode::NotFound, format!("no session {session_id}"))
}
