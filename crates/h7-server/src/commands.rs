//! The commands built into H7. They live in the server's command table next to
//! the plugins' commands, come first in `command.list`, and no plugin can take
//! their names (`BUILTIN_COMMANDS`).

use std::path::PathBuf;

use h7_protocol::event::NoticeLevel;
use h7_protocol::plugin::{ArgKind, ArgSpec, BUILTIN_PLUGIN, CommandInfo};
use h7_protocol::rpc::{RpcError, code};
use serde_json::Value;

use crate::args::{ArgCx, Completion, complete, parse_args};
use crate::handlers::session_error;
use crate::session::SessionManager;

pub fn builtin_commands() -> Vec<CommandInfo> {
    let arg = |name: &str, kind, optional, description: &str| ArgSpec {
        name: name.into(),
        kind,
        description: description.into(),
        values: vec![],
        optional,
    };
    let info = |name: &str, description: &str, args| CommandInfo {
        name: name.into(),
        description: description.into(),
        plugin: BUILTIN_PLUGIN.into(),
        args,
    };
    vec![
        info(
            "model",
            "Show or switch the agent's model",
            vec![arg("model", ArgKind::Enum, true, "a model of this agent")],
        ),
        info(
            "permissions",
            "choose when the agent asks before acting",
            vec![arg("mode", ArgKind::Enum, true, "a mode of this agent")],
        ),
        info(
            "retry",
            "Send the last message that ended in error again",
            vec![],
        ),
    ]
}

pub fn is_builtin(name: &str) -> bool {
    matches!(name, "model" | "permissions" | "retry")
}

fn unknown(name: &str) -> RpcError {
    RpcError::new(code::UNKNOWN_COMMAND, format!("unknown command: /{name}"))
}

/// What `args` needs about a session: its id list, cwd and backend's names.
struct Facts {
    ids: Vec<String>,
    cwd: PathBuf,
    models: Vec<String>,
    modes: Vec<String>,
}

fn facts(sessions: &SessionManager, session_id: &str) -> Result<Facts, RpcError> {
    let info = sessions.backend_info(session_id).map_err(session_error)?;
    let list = sessions.list();
    let cwd = list
        .iter()
        .find(|s| s.id == session_id)
        .map(|s| s.cwd.clone())
        .unwrap_or_default();
    Ok(Facts {
        ids: list.into_iter().map(|s| s.id).collect(),
        cwd,
        models: info.models.iter().map(|s| s.to_string()).collect(),
        modes: info.modes.iter().map(|s| s.to_string()).collect(),
    })
}

impl Facts {
    fn values(&self, spec: &ArgSpec) -> Vec<String> {
        if spec.name == "model" {
            self.models.clone()
        } else {
            self.modes.clone()
        }
    }
}

pub(crate) async fn run_builtin(
    sessions: &SessionManager,
    session_id: &str,
    name: &str,
    input: &str,
) -> Result<(), RpcError> {
    let spec = builtin_commands()
        .into_iter()
        .find(|c| c.name == name)
        .ok_or_else(|| unknown(name))?;
    if name == "retry" {
        return sessions
            .retry(session_id)
            .await
            .map(drop)
            .map_err(session_error);
    }
    let facts = facts(sessions, session_id)?;
    // A backend with no names to offer cannot switch: say so, rather than
    // "must be one of" an empty list.
    if facts.values(&spec.args[0]).is_empty() && !input.trim().is_empty() {
        let value = input.trim().to_string();
        return match name {
            "model" => sessions.set_model(session_id, value).await,
            _ => sessions.set_mode(session_id, value).await,
        }
        .map_err(session_error);
    }
    let values = |s: &ArgSpec| facts.values(s);
    let cx = ArgCx {
        cwd: &facts.cwd,
        sessions: &facts.ids,
        enum_values: &values,
    };
    let args = parse_args(name, &spec.args, input, &cx)
        .map_err(|usage| RpcError::new(code::INVALID_PARAMS, usage))?;
    match (name, args.get(&spec.args[0].name).and_then(Value::as_str)) {
        ("model", Some(value)) => sessions
            .set_model(session_id, value.to_string())
            .await
            .map_err(session_error),
        ("permissions", Some(value)) => sessions
            .set_mode(session_id, value.to_string())
            .await
            .map_err(session_error),
        ("model" | "permissions", None) => {
            let info = sessions.list().into_iter().find(|s| s.id == session_id);
            let current = info
                .and_then(|s| if name == "model" { s.model } else { s.mode })
                .unwrap_or_else(|| "default".into());
            let names = facts.values(&spec.args[0]).join(", ");
            let noun = if name == "model" { "model" } else { "mode" };
            sessions
                .notice(
                    session_id,
                    NoticeLevel::Info,
                    format!("{name}: {current} ({noun}s: {names})"),
                )
                .map_err(session_error)
        }
        _ => Err(unknown(name)),
    }
}

pub(crate) fn complete_builtin(
    sessions: &SessionManager,
    session_id: &str,
    name: &str,
    input: &str,
) -> Result<Vec<String>, RpcError> {
    let spec = builtin_commands()
        .into_iter()
        .find(|c| c.name == name)
        .ok_or_else(|| unknown(name))?;
    let facts = facts(sessions, session_id)?;
    let values = |s: &ArgSpec| facts.values(s);
    let cx = ArgCx {
        cwd: &facts.cwd,
        sessions: &facts.ids,
        enum_values: &values,
    };
    Ok(match complete(&spec.args, input, &cx) {
        Completion::Done(list) => list,
        // A built-in never asks.
        Completion::Ask { .. } => Vec::new(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::HISTORY_LIMIT;
    use crate::session::test_sessions::{create, manager, params};
    use h7_protocol::event::AgentEvent;
    use h7_protocol::test_support::TempHome;

    fn last_notice(sessions: &SessionManager, id: &str) -> String {
        sessions
            .history(id, 0, HISTORY_LIMIT)
            .unwrap()
            .into_iter()
            .rev()
            .find_map(|(_, e)| match e {
                AgentEvent::Notice { text, .. } => Some(text),
                _ => None,
            })
            .expect("no notice")
    }

    #[test]
    fn the_builtins_are_listed_with_their_arguments() {
        let names: Vec<_> = builtin_commands()
            .into_iter()
            .map(|c| (c.name, c.plugin, c.args.len()))
            .collect();
        assert_eq!(
            names,
            [
                ("model".to_string(), "h7".to_string(), 1),
                ("permissions".to_string(), "h7".to_string(), 1),
                ("retry".to_string(), "h7".to_string(), 0),
            ]
        );
        assert!(is_builtin("model") && is_builtin("permissions") && !is_builtin("mode"));
        assert!(!is_builtin("help") && !is_builtin("remember") && !is_builtin("recall"));
    }

    #[tokio::test]
    async fn model_and_permissions() {
        let _home = TempHome::new();
        let sessions = manager();
        let id = create(&sessions, params(None)).await;
        run_builtin(&sessions, &id, "model", "").await.unwrap();
        assert_eq!(
            last_notice(&sessions, &id),
            "model: fake-1 (models: fake-1, fake-2)"
        );
        run_builtin(&sessions, &id, "model", "fake-2")
            .await
            .unwrap();
        assert_eq!(last_notice(&sessions, &id), "model: fake-2");
        let error = run_builtin(&sessions, &id, "model", "gpt")
            .await
            .unwrap_err();
        assert_eq!(
            error.message,
            "usage: /model [model] (model must be one of: fake-1, fake-2)"
        );
        run_builtin(&sessions, &id, "permissions", "plan")
            .await
            .unwrap();
        assert_eq!(sessions.list()[0].mode.as_deref(), Some("plan"));
        assert_eq!(last_notice(&sessions, &id), "permissions: plan");
        let error = run_builtin(&sessions, &id, "mode", "plan")
            .await
            .unwrap_err();
        assert_eq!(error.code, code::UNKNOWN_COMMAND, "no /mode, no alias");
        run_builtin(&sessions, &id, "permissions", "")
            .await
            .unwrap();
        assert_eq!(
            last_notice(&sessions, &id),
            "permissions: plan (modes: default, plan)"
        );
        let error = run_builtin(&sessions, &id, "permissions", "yolo")
            .await
            .unwrap_err();
        assert_eq!(
            error.message,
            "usage: /permissions [mode] (mode must be one of: default, plan)"
        );
        assert_eq!(
            complete_builtin(&sessions, &id, "permissions", "").unwrap(),
            ["default", "plan"]
        );
        assert_eq!(
            complete_builtin(&sessions, &id, "model", "fake-").unwrap(),
            ["fake-1", "fake-2"]
        );
    }
}
