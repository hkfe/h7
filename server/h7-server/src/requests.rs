//! What each request does. Every request gets exactly one reply, sent
//! through the connection.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use h7_core::{Approval, Image, Scope as CoreScope, Session};
use h7_lua::{Check, Level, ScriptCommand, Ui, UiPiece, keymap, next_ui_id};
use h7_protocol::caps;
use h7_protocol::{
    ApproveScope, Attachment, BackendEntry, BackendsListResult, Chat, ChatsListResult,
    ClientMessage, Command, CommandRunResult, CommandsListResult, Decision, ErrorCode,
    MAX_IMAGE_BYTES, MAX_IMAGES, Scope, ServerMessage, SessionsListResult, Source, UiItem,
    UiKeyResult, UiLoadResult,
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
            full,
            ..
        } => {
            let target = Target {
                session_id,
                chat_id,
                cwd: PathBuf::from(cwd),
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
            ..
        } => match images(attachments.unwrap_or_default()) {
            Ok(images) => match claude_text(hub, conn, &session_id, text) {
                // A window that never showed the chips does not send them.
                Ok(text) if conn.has(caps::CHIPS) => {
                    with_session(hub, &session_id, |s| s.send_with(&text, &images))
                }
                Ok(text) => {
                    with_session(hub, &session_id, |s| s.send_without_chips(&text, &images))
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
                    // v2's Approvals.Resolved says "denied".
                    hub.plugins_v2.core().approval_denied(&request_id);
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
        ClientMessage::SessionsList { .. } => Ok(json!(SessionsListResult {
            sessions: hub.infos()
        })),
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
        ClientMessage::UiReply { ui_id, value, .. } => {
            match hub.plugins.reply(ui_id.clone(), value) {
                Some(shown) => {
                    hub.settle();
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
            hub.loaded(conn.id, PathBuf::from(h7_core::folder_key(Path::new(&cwd))));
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
        // Nothing is laid out yet, so a new size changes nothing.
        ClientMessage::ViewSize { .. } => Ok(json!({})),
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

/// The backends `config.toml` names, read each time: a change needs no
/// restart. A broken table lists Claude Code alone.
fn backends(hub: &Hub) -> BackendsListResult {
    let table = h7_core::config::get(hub.core.h7_home(), &["backends"]).unwrap_or_default();
    let (backends, warnings) = h7_core::backends::Backends::from_table(
        hub.core.backends().as_ref(),
        &hub.core.claude_program(),
        table.as_ref(),
    );
    for warning in warnings {
        // `claude_program` warns of that one, once.
        if !warning.starts_with("[backends.claude]") {
            log::write(format!("config.toml [backends]: {warning}"));
        }
    }
    let backends = (backends.list().into_iter())
        .map(|b| BackendEntry {
            id: b.id,
            name: b.name,
            enabled: b.enabled,
            experimental: b.experimental,
            why: b.why,
        })
        .collect();
    BackendsListResult { backends }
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

/// `result`, once what it changed is in the thread list (see
/// [`Hub::settle`]).
fn settled(
    hub: &Hub,
    result: Result<serde_json::Value, Failure>,
) -> Result<serde_json::Value, Failure> {
    hub.settle();
    result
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
    if name == PLUGIN {
        plugin_command(hub, conn, session.map(|(id, _)| id), args);
        return Ok(json!(CommandRunResult { handled: true }));
    }
    let thread = session.as_ref().map(|(id, _)| id.as_str());
    if let Some(ran) = hub.plugins_v2.run_command_in(&name, &args, conn.id, thread) {
        let handled = v2_answered(conn, ran, || format!("/{name}"))?;
        return Ok(json!(CommandRunResult { handled }));
    }
    let call = hub.plugins.run(cwd, name.clone(), args, session, conn.id);
    hub.settle();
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
    hub.settle();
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
    let events = own
        .iter()
        .enumerate()
        .filter_map(|(i, e)| match events::nested(agent_id, i as u64, e)? {
            h7_protocol::Event::AgentEvent { event, .. } => Some(*event),
            _ => None,
        })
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
    // A v2 plugin set the palette or motion: its Theme pieces come after
    // v1's, so they win.
    let core = hub.plugins_v2.core();
    if core.theme_used.load(std::sync::atomic::Ordering::Relaxed) {
        for piece in core.theme.pieces() {
            pieces.push(Ui {
                ui_id: next_ui_id(),
                piece,
                script: String::new(),
            });
        }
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
