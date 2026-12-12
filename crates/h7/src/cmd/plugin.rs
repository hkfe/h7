//! `h7 plugin`: list, reload, enable and disable plugins.

use std::path::Path;
use std::process::ExitCode;

use h7_client::{Client, ClientError};
use h7_protocol::methods::{Empty, capability, method};
use h7_protocol::paths::plugins_dir;
use h7_protocol::plugin::{
    PluginInfo, PluginListResult, PluginNameParams, PluginReloadParams, PluginState,
};
use h7_protocol::rpc::code;
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::connect;
use crate::render::printable;

#[derive(Debug, clap::Subcommand)]
pub enum PluginCommand {
    /// List plugins, their state, commands and tools.
    List {
        /// Print the server's answer as JSON.
        #[arg(long)]
        json: bool,
    },
    /// Reload one plugin, or every plugin (picking up new and removed directories).
    Reload {
        /// Plugin to reload; all of them when omitted.
        name: Option<String>,
    },
    /// Load a plugin and keep it on across restarts.
    Enable { name: String },
    /// Stop a plugin and keep it off across restarts.
    Disable { name: String },
}

pub fn run(command: PluginCommand) -> anyhow::Result<ExitCode> {
    super::runtime()?.block_on(async {
        let client = connect(true).await?;
        if !client.has_capability(capability::PLUGINS) {
            eprintln!("h7: the server runs without plugins (H7_DISABLE_PLUGINS=1?)");
            return Ok(ExitCode::FAILURE);
        }
        match command {
            PluginCommand::List { json } => {
                let list: PluginListResult = client.request(method::PLUGIN_LIST, Empty {}).await?;
                if json {
                    println!("{}", serde_json::to_string_pretty(&list)?);
                } else {
                    print!("{}", list_text(&list.plugins, &plugins_dir()));
                }
                Ok(ExitCode::SUCCESS)
            }
            PluginCommand::Reload { name } => {
                let wanted = name.clone();
                let Some(list) = call::<_, PluginListResult>(
                    &client,
                    method::PLUGIN_RELOAD,
                    PluginReloadParams { name },
                    wanted.as_deref(),
                )
                .await?
                else {
                    return Ok(ExitCode::FAILURE);
                };
                let mut code = ExitCode::SUCCESS;
                for info in &list.plugins {
                    println!("{}", reloaded_line(info));
                    if info.state == PluginState::Failed {
                        code = ExitCode::FAILURE;
                    }
                }
                Ok(code)
            }
            PluginCommand::Enable { name } => {
                let params = PluginNameParams { name: name.clone() };
                let Some(info) =
                    call::<_, PluginInfo>(&client, method::PLUGIN_ENABLE, params, Some(&name))
                        .await?
                else {
                    return Ok(ExitCode::FAILURE);
                };
                if info.state == PluginState::Failed {
                    eprintln!(
                        "h7: {}: {}",
                        printable(&info.name),
                        printable(info.detail.as_deref().unwrap_or("failed to load"))
                    );
                    return Ok(ExitCode::FAILURE);
                }
                println!(
                    "enabled {} ({})",
                    printable(&info.name),
                    state_name(info.state)
                );
                Ok(ExitCode::SUCCESS)
            }
            PluginCommand::Disable { name } => {
                let params = PluginNameParams { name: name.clone() };
                let Some(info) =
                    call::<_, PluginInfo>(&client, method::PLUGIN_DISABLE, params, Some(&name))
                        .await?
                else {
                    return Ok(ExitCode::FAILURE);
                };
                println!("disabled {}", printable(&info.name));
                Ok(ExitCode::SUCCESS)
            }
        }
    })
}

/// One request. A refusal the user can act on is printed as `h7: ...` and
/// gives `None` (the caller exits 1); anything else is an error.
async fn call<P: Serialize, R: DeserializeOwned>(
    client: &Client,
    method: &str,
    params: P,
    name: Option<&str>,
) -> anyhow::Result<Option<R>> {
    match client.request(method, params).await {
        Ok(result) => Ok(Some(result)),
        Err(ClientError::Rpc(e)) if e.code == code::PLUGIN_NOT_FOUND => {
            eprintln!(
                "h7: no plugin named {} in {}",
                printable(name.unwrap_or_default()),
                plugins_dir().display()
            );
            Ok(None)
        }
        Err(ClientError::Rpc(e)) if e.code == code::PLUGIN_FAILED => {
            eprintln!("h7: {}", printable(&e.message));
            Ok(None)
        }
        Err(ClientError::Rpc(e)) if e.code == code::METHOD_NOT_FOUND => {
            eprintln!("h7: the server runs without plugins (H7_DISABLE_PLUGINS=1?)");
            Ok(None)
        }
        Err(other) => Err(other.into()),
    }
}

fn state_name(state: PluginState) -> &'static str {
    match state {
        PluginState::Loaded => "loaded",
        PluginState::Disabled => "disabled",
        PluginState::Failed => "failed",
        PluginState::NeedsApproval => "needs_approval",
        PluginState::Unknown => "unknown",
    }
}

fn reloaded_line(info: &PluginInfo) -> String {
    let mut line = format!(
        "reloaded {} ({})",
        printable(&info.name),
        state_name(info.state)
    );
    if info.state == PluginState::Failed
        && let Some(detail) = &info.detail
    {
        line.push_str(": ");
        line.push_str(&printable(detail));
    }
    line
}

/// `NAME  STATE  COMMANDS  TOOLS  DETAIL`, columns aligned; "-" for empty
/// lists; "no plugins in <dir>" when there are none.
pub fn list_text(infos: &[PluginInfo], dir: &Path) -> String {
    if infos.is_empty() {
        return format!("no plugins in {}\n", dir.display());
    }
    let join = |items: &[String], prefix: &str| {
        if items.is_empty() {
            "-".to_string()
        } else {
            items
                .iter()
                .map(|i| format!("{prefix}{}", printable(i)))
                .collect::<Vec<_>>()
                .join(",")
        }
    };
    let mut rows: Vec<[String; 5]> =
        vec![["NAME", "STATE", "COMMANDS", "TOOLS", "DETAIL"].map(String::from)];
    for info in infos {
        rows.push([
            printable(&info.name),
            state_name(info.state).to_string(),
            join(&info.commands, "/"),
            join(&info.tools, ""),
            printable(info.detail.as_deref().unwrap_or("")),
        ]);
    }
    let mut widths = [0usize; 5];
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut text = String::new();
    for row in &rows {
        let mut line = String::new();
        for (i, cell) in row.iter().enumerate() {
            if i > 0 {
                line.push_str("  ");
            }
            line.push_str(cell);
            let pad = widths[i].saturating_sub(cell.chars().count());
            line.push_str(&" ".repeat(pad));
        }
        text.push_str(line.trim_end());
        text.push('\n');
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_aligns_columns() {
        let infos = vec![
            PluginInfo {
                name: "notes".into(),
                state: PluginState::Loaded,
                detail: None,
                commands: vec!["notes".into()],
                tools: vec!["note_add".into()],
                status: false,
                permissions: None,
            },
            PluginInfo {
                name: "broken".into(),
                state: PluginState::Failed,
                detail: Some("init.luau:1: oops".into()),
                commands: vec![],
                tools: vec![],
                status: false,
                permissions: None,
            },
        ];
        assert_eq!(
            list_text(&infos, Path::new("/h/plugins")),
            "NAME    STATE   COMMANDS  TOOLS     DETAIL\n\
             notes   loaded  /notes    note_add\n\
             broken  failed  -         -         init.luau:1: oops\n"
        );
    }

    #[test]
    fn an_empty_list_says_where_plugins_go() {
        assert_eq!(
            list_text(&[], Path::new("/h/plugins")),
            "no plugins in /h/plugins\n"
        );
    }
}
