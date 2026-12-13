//! `h7 plugin`: list, reload, enable and disable plugins.

use std::path::Path;
use std::process::ExitCode;

use h7_client::{Client, ClientError};
use h7_protocol::devtools::{PluginDevParams, PluginLogLine, PluginLogsParams, PluginLogsResult};
use h7_protocol::methods::{Empty, capability, method};
use h7_protocol::paths::plugins_dir;
use h7_protocol::plugin::{
    JobInfo, PermissionSet, PluginApproveParams, PluginInfo, PluginJobCancelParams,
    PluginJobsParams, PluginJobsResult, PluginListResult, PluginNameParams, PluginReloadParams,
    PluginState,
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
        /// Reload even while the plugin has running tasks, cancelling them. Without it a
        /// busy plugin is not reloaded: the command lists its tasks and exits 1.
        #[arg(long)]
        force: bool,
    },
    /// List the plugins' durable jobs (`h7.job`), or one plugin's;
    /// `h7 plugin jobs cancel <id>` asks a job to end cancelled.
    Jobs {
        /// A plugin's name, or `cancel` and a job id.
        #[arg(num_args = 0..=2, value_name = "NAME | cancel ID")]
        args: Vec<String>,
    },
    /// Load a plugin and keep it on across restarts.
    Enable { name: String },
    /// Stop a plugin and keep it off across restarts.
    Disable { name: String },
    /// Approve the permissions a plugin asks for.
    Approve {
        name: String,
        /// Do not ask.
        #[arg(long)]
        yes: bool,
    },
    /// Refuse a plugin's permissions; it stays disabled.
    Deny { name: String },
    /// Search the cached registry indexes by name and description.
    Search { query: String },
    /// Install a plugin from a registry: [registry/]name[@version].
    Install { plugin: String },
    /// Update installed plugins from the cached indexes (all, or one; name@version pins a version).
    Update {
        plugin: Option<String>,
        /// Replace a plugin folder that was edited by hand.
        #[arg(long)]
        force: bool,
    },
    /// Remove a plugin installed from a registry (its data in plugin-data/ stays).
    Remove { name: String },
    /// Show a plugin's recent log lines.
    Logs {
        name: String,
        /// Only the last N lines.
        #[arg(short = 'n', long = "lines")]
        lines: Option<usize>,
        /// Keep printing new lines until Ctrl+C.
        #[arg(long)]
        follow: bool,
    },
    /// Run a plugin folder's tests/*.luau against a throwaway server with the fake backend.
    Test {
        dir: std::path::PathBuf,
        /// Only tests whose name contains this.
        #[arg(long)]
        filter: Option<String>,
        /// Grant the permissions plugin.toml asks for without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Load a plugin from a folder until Ctrl+C, reloading it on every save; prints its log.
    Dev {
        dir: std::path::PathBuf,
        /// Approve the permissions it asks for without asking.
        #[arg(long)]
        yes: bool,
    },
    /// Write h7.d.luau, Luau definitions of the plugin API, into a plugin folder.
    Types {
        dir: std::path::PathBuf,
        /// Replace a file that h7 did not write.
        #[arg(long)]
        force: bool,
    },
    /// Make plugins/ match plugins.lock: install what is missing, remove what h7 installed and the lock dropped.
    Sync {
        /// Also replace plugin folders that were edited by hand.
        #[arg(long)]
        force: bool,
    },
}

pub fn run(command: PluginCommand) -> anyhow::Result<ExitCode> {
    let command = match command {
        PluginCommand::Search { query } => return super::install::search(&query),
        PluginCommand::Install { plugin } => return super::install::install(&plugin),
        PluginCommand::Update { plugin, force } => {
            return super::install::update(plugin.as_deref(), force);
        }
        PluginCommand::Remove { name } => return super::install::remove(&name),
        PluginCommand::Types { dir, force } => return types(&dir, force),
        PluginCommand::Test { dir, filter, yes } => {
            return super::plugin_test::run(&dir, filter, yes);
        }
        PluginCommand::Sync { force } => return super::install::sync(force),
        other => other,
    };
    super::runtime()?.block_on(async {
        let mut client = connect(true).await?;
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
            PluginCommand::Reload { name, force } => {
                let wanted = name.clone();
                let Some(list) = call::<_, PluginListResult>(
                    &client,
                    method::PLUGIN_RELOAD,
                    PluginReloadParams { name, force },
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
            PluginCommand::Jobs { args } => {
                if args.first().map(String::as_str) == Some("cancel") {
                    let Some(id) = args.get(1).cloned() else {
                        anyhow::bail!("usage: h7 plugin jobs cancel <id>");
                    };
                    let Some(info) = call::<_, JobInfo>(
                        &client,
                        method::PLUGIN_JOB_CANCEL,
                        PluginJobCancelParams { id },
                        None,
                    )
                    .await?
                    else {
                        return Ok(ExitCode::FAILURE);
                    };
                    let what = if info.status.is_final() {
                        info.status.as_str()
                    } else {
                        "asked to cancel"
                    };
                    println!(
                        "job {} ({}): {what}",
                        printable(&info.id),
                        printable(&info.name)
                    );
                    return Ok(ExitCode::SUCCESS);
                }
                anyhow::ensure!(
                    args.len() <= 1,
                    "usage: h7 plugin jobs [name] | jobs cancel <id>"
                );
                let plugin = args.first().cloned();
                let wanted = plugin.clone();
                let Some(list) = call::<_, PluginJobsResult>(
                    &client,
                    method::PLUGIN_JOBS,
                    PluginJobsParams { plugin },
                    wanted.as_deref(),
                )
                .await?
                else {
                    return Ok(ExitCode::FAILURE);
                };
                print!("{}", jobs_text(&list.jobs));
                Ok(ExitCode::SUCCESS)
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
            PluginCommand::Approve { name, yes } => approve(&client, &name, yes).await,
            PluginCommand::Logs {
                name,
                lines,
                follow,
            } => logs(&mut client, &name, lines, follow).await,
            PluginCommand::Dev { dir, yes } => dev(&mut client, &dir, yes).await,
            PluginCommand::Deny { name } => {
                let list: PluginListResult = client.request(method::PLUGIN_LIST, Empty {}).await?;
                let set = list
                    .plugins
                    .into_iter()
                    .find(|p| p.name == name)
                    .and_then(|p| p.permissions)
                    .unwrap_or_default();
                let Some(info) = answer(&client, &name, set, false).await? else {
                    return Ok(ExitCode::FAILURE);
                };
                println!(
                    "denied {} ({})",
                    printable(&info.name),
                    state_name(info.state)
                );
                Ok(ExitCode::SUCCESS)
            }
            // Dispatched above, before connecting.
            PluginCommand::Search { .. }
            | PluginCommand::Install { .. }
            | PluginCommand::Update { .. }
            | PluginCommand::Remove { .. }
            | PluginCommand::Types { .. }
            | PluginCommand::Test { .. }
            | PluginCommand::Sync { .. } => {
                anyhow::bail!("internal error: plugin command dispatched twice")
            }
        }
    })
}

/// One line of `h7 plugin logs`: local time, level, text, with control characters escaped.
pub(crate) fn log_line_text(line: &PluginLogLine) -> String {
    let time = i64::try_from(line.at_ms)
        .ok()
        .and_then(chrono::DateTime::from_timestamp_millis)
        .map(|t| {
            t.with_timezone(&chrono::Local)
                .format("%H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "--:--:--".into());
    format!(
        "{time} {:<5} {}",
        printable(&line.level),
        printable(&line.text)
    )
}

async fn logs(
    client: &mut Client,
    name: &str,
    last: Option<usize>,
    follow: bool,
) -> anyhow::Result<ExitCode> {
    if !client.has_capability(capability::PLUGIN_LOGS) {
        eprintln!("h7: this server keeps no plugin logs (it predates them)");
        return Ok(ExitCode::FAILURE);
    }
    let mut notes = client.take_notifications();
    let params = PluginLogsParams {
        name: name.to_owned(),
        last,
        follow,
    };
    let Some(result) =
        call::<_, PluginLogsResult>(client, method::PLUGIN_LOGS, params, Some(name)).await?
    else {
        return Ok(ExitCode::FAILURE);
    };
    for line in &result.lines {
        println!("{}", log_line_text(line));
    }
    let Some(notes) = notes.as_mut().filter(|_| follow) else {
        return Ok(ExitCode::SUCCESS);
    };
    loop {
        tokio::select! {
            note = notes.recv() => match note {
                Some(n) if n.method == method::PLUGIN_LOG => {
                    if let Ok(line) = serde_json::from_value::<PluginLogLine>(n.params) {
                        println!("{}", log_line_text(&line));
                    }
                }
                Some(_) => {}
                None => {
                    eprintln!("h7: the server went away");
                    return Ok(ExitCode::FAILURE);
                }
            },
            _ = tokio::signal::ctrl_c() => return Ok(ExitCode::SUCCESS),
        }
    }
}

/// `h7 plugin dev <dir>`: the plugin runs from `dir` while this command does. Leaving drops the
/// connection, and the server stops and forgets the plugin.
async fn dev(client: &mut Client, dir: &Path, yes: bool) -> anyhow::Result<ExitCode> {
    if !client.has_capability(capability::PLUGIN_DEV) {
        eprintln!("h7: this server has no plugin dev mode (it predates it)");
        return Ok(ExitCode::FAILURE);
    }
    let mut notes = client.take_notifications();
    // Absolute here, where the working folder is the user's; not canonical (\\?\ on Windows).
    let dir = std::path::absolute(dir)?;
    let params = PluginDevParams { dir: dir.clone() };
    let info: PluginInfo = match client.request(method::PLUGIN_DEV, params).await {
        Ok(info) => info,
        Err(ClientError::Rpc(e)) => {
            eprintln!("h7: {}", printable(&e.message));
            return Ok(ExitCode::FAILURE);
        }
        Err(other) => return Err(other.into()),
    };
    let name = info.name.clone();
    println!(
        "dev {} from {} ({})",
        printable(&name),
        printable(&dir.display().to_string()),
        state_name(info.state)
    );
    if info.state == PluginState::NeedsApproval
        && approve(client, &name, yes).await? != ExitCode::SUCCESS
    {
        // Approved but failing to load is worth staying for: a save retries it.
        let list: PluginListResult = client.request(method::PLUGIN_LIST, Empty {}).await?;
        let state = list
            .plugins
            .iter()
            .find(|p| p.name == name)
            .map(|p| p.state);
        if state != Some(PluginState::Failed) {
            return Ok(ExitCode::FAILURE);
        }
    }
    if info.state == PluginState::Failed
        && let Some(detail) = info.detail.as_deref()
    {
        println!("failed: {}  (save to retry)", printable(detail));
    }
    let params = PluginLogsParams {
        name: name.clone(),
        last: Some(50),
        follow: true,
    };
    let result: PluginLogsResult = client.request(method::PLUGIN_LOGS, params).await?;
    for line in &result.lines {
        println!("{}", log_line_text(line));
    }
    println!("watching for changes; Ctrl+C to stop");
    let Some(notes) = notes.as_mut() else {
        return Ok(ExitCode::SUCCESS);
    };
    loop {
        tokio::select! {
            note = notes.recv() => match note {
                Some(n) if n.method == method::PLUGIN_LOG => {
                    if let Ok(line) = serde_json::from_value::<PluginLogLine>(n.params) {
                        println!("{}", log_line_text(&line));
                    }
                }
                Some(_) => {}
                None => {
                    eprintln!("h7: the server went away");
                    return Ok(ExitCode::FAILURE);
                }
            },
            _ = tokio::signal::ctrl_c() => {
                println!("stopped {}", printable(&name));
                return Ok(ExitCode::SUCCESS);
            }
        }
    }
}

/// `h7 plugin types <dir>`: needs no server.
fn types(dir: &Path, force: bool) -> anyhow::Result<ExitCode> {
    let text = match h7_plugin::types::definitions() {
        Ok(text) => text,
        Err(error) => {
            eprintln!("h7: {}", printable(&error));
            return Ok(ExitCode::from(2));
        }
    };
    if !dir.is_dir() {
        eprintln!(
            "h7: {} is not a folder",
            printable(&dir.display().to_string())
        );
        return Ok(ExitCode::FAILURE);
    }
    let file = dir.join("h7.d.luau");
    if let Ok(existing) = std::fs::read(&file)
        && !existing.starts_with(h7_plugin::types::HEADER.as_bytes())
        && !force
    {
        eprintln!(
            "h7: {} was not written by h7 plugin types; use --force to replace it",
            printable(&file.display().to_string())
        );
        return Ok(ExitCode::FAILURE);
    }
    std::fs::write(&file, text)?;
    println!("wrote {}", printable(&file.display().to_string()));
    println!("add it to luau-lsp.types.definitionFiles in your editor settings");
    Ok(ExitCode::SUCCESS)
}

async fn answer(
    client: &Client,
    name: &str,
    permissions: PermissionSet,
    approved: bool,
) -> anyhow::Result<Option<PluginInfo>> {
    let params = PluginApproveParams {
        name: name.to_owned(),
        permissions,
        approved,
    };
    call(client, method::PLUGIN_APPROVE, params, Some(name)).await
}

pub(crate) async fn approve(client: &Client, name: &str, yes: bool) -> anyhow::Result<ExitCode> {
    let list: PluginListResult = client.request(method::PLUGIN_LIST, Empty {}).await?;
    let Some(info) = list.plugins.into_iter().find(|p| p.name == name) else {
        eprintln!(
            "h7: no plugin named {} in {}",
            printable(name),
            plugins_dir().display()
        );
        return Ok(ExitCode::FAILURE);
    };
    let asked = match (info.state, info.permissions) {
        (PluginState::NeedsApproval, Some(asked)) => asked,
        (state, _) => {
            eprintln!(
                "h7: {} is {}; nothing to approve",
                printable(name),
                state_name(state)
            );
            return Ok(ExitCode::FAILURE);
        }
    };
    println!("plugin {} asks to:", printable(name));
    for line in asked.describe() {
        println!("  - {}", printable(&line));
    }
    if let Some(note) = net_note(name, &asked) {
        println!("{}", printable(&note));
    }
    if !yes {
        eprint!("approve? [y/N] ");
        let mut reply = String::new();
        std::io::stdin().read_line(&mut reply)?;
        if !matches!(reply.trim().to_lowercase().as_str(), "y" | "yes") {
            println!("not approved");
            return Ok(ExitCode::FAILURE);
        }
    }
    let Some(info) = answer(client, name, asked, true).await? else {
        return Ok(ExitCode::FAILURE);
    };
    println!(
        "approved {} ({})",
        printable(&info.name),
        state_name(info.state)
    );
    Ok(ExitCode::SUCCESS)
}

/// Printed under the permission lines of a plugin that asks for network access: H7 has no
/// secrets store, so say where a token is safe.
fn net_note(name: &str, asked: &PermissionSet) -> Option<String> {
    if asked.net.is_empty() {
        return None;
    }
    Some(format!(
        "note: H7 has no secrets store. A token in config.toml travels with your profile (h7 profile push); \
         keep tokens for {name} in a file in its data folder (plugin-data/{name}/, readable with fs.read = [\"{{data}}\"]), which never leaves this machine."
    ))
}

/// One request. A refusal the user can act on is printed as `h7: ...` and
/// gives `None` (the caller exits 1); anything else is an error.
pub(crate) async fn call<P: Serialize, R: DeserializeOwned>(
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
        Err(ClientError::Rpc(e))
            if e.code == code::PLUGIN_FAILED
                || e.code == code::APPROVAL_STALE
                || e.code == code::PLUGIN_BUSY =>
        {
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
        PluginState::Blocked => "blocked",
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

/// The DETAIL column: what is running and a pending reload, then the plugin's detail.
fn detail_text(info: &PluginInfo) -> String {
    let mut parts = Vec::new();
    if info.reload_pending {
        let tasks = info.tasks.len();
        let plural = if tasks == 1 { "" } else { "s" };
        parts.push(format!("reload pending ({tasks} task{plural})"));
    } else if !info.tasks.is_empty() {
        let names: Vec<&str> = info.tasks.iter().map(|t| t.name.as_str()).collect();
        parts.push(format!("running: {}", names.join(", ")));
    }
    if info.in_flight > 0 {
        let plural = if info.in_flight == 1 { "" } else { "s" };
        parts.push(format!(
            "{} command or tool call{plural} in flight",
            info.in_flight
        ));
    }
    if let Some(detail) = &info.detail {
        parts.push(detail.clone());
    }
    parts.join("; ")
}

/// `ID  PLUGIN  JOB  STATUS  RESUMES  PROGRESS`, columns aligned; "no jobs"
/// when there are none.
pub fn jobs_text(jobs: &[JobInfo]) -> String {
    if jobs.is_empty() {
        return "no jobs\n".to_owned();
    }
    let rows: Vec<[String; 6]> = jobs
        .iter()
        .map(|j| {
            let name = match &j.key {
                Some(key) => format!("{} [{}]", j.name, key),
                None => j.name.clone(),
            };
            [
                printable(&j.id),
                printable(&j.plugin),
                printable(&name),
                j.status.as_str().to_owned(),
                j.resumes.to_string(),
                printable(&j.progress),
            ]
        })
        .collect();
    let header = ["ID", "PLUGIN", "JOB", "STATUS", "RESUMES", "PROGRESS"].map(str::to_owned);
    let mut widths = [0usize; 6];
    for row in std::iter::once(&header).chain(&rows) {
        for (w, cell) in widths.iter_mut().zip(row) {
            *w = (*w).max(cell.chars().count());
        }
    }
    let mut out = String::new();
    for row in std::iter::once(&header).chain(&rows) {
        let mut line = String::new();
        for (i, cell) in row.iter().enumerate() {
            if i == 5 {
                line.push_str(cell);
            } else {
                line.push_str(&format!("{cell:<w$}  ", w = widths[i]));
            }
        }
        out.push_str(line.trim_end());
        out.push('\n');
    }
    out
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
            printable(&detail_text(info)),
        ]);
    }
    let mut widths = [0usize; 5];
    for row in &rows {
        for (width, cell) in widths.iter_mut().zip(row) {
            *width = (*width).max(cell.chars().count());
        }
    }
    let mut text = String::new();
    for (index, row) in rows.iter().enumerate() {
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
        // The rows after the header are `infos`, in order.
        if let Some(info) = index.checked_sub(1).and_then(|i| infos.get(i))
            && info.state == PluginState::NeedsApproval
            && let Some(asked) = &info.permissions
        {
            let lines: Vec<String> = asked.describe().iter().map(|l| printable(l)).collect();
            text.push_str(&format!("  asks to: {}\n", lines.join("; ")));
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_log_line_prints_time_level_and_text() {
        let line = PluginLogLine {
            plugin: "p".into(),
            seq: 1,
            at_ms: 0,
            level: "warn".into(),
            text: "bad\u{1b}[31m thing".into(),
        };
        let text = log_line_text(&line);
        assert!(text.ends_with(" warn  bad\\u{1b}[31m thing"), "{text}");
        let time = text.split(' ').next().unwrap_or_default();
        assert_eq!(time.len(), 8, "{text}");
        assert!(
            time.chars().all(|c| c.is_ascii_digit() || c == ':'),
            "{text}"
        );
    }

    #[test]
    fn a_blocked_plugin_says_what_it_needs() {
        let text = list_text(
            &[PluginInfo {
                name: "app".into(),
                state: PluginState::Blocked,
                detail: Some("needs mylib ^1.2: not installed".into()),
                commands: vec![],
                tools: vec![],
                status: false,
                permissions: None,
                tasks: Vec::new(),
                in_flight: 0,
                reload_pending: false,
            }],
            Path::new("/h/plugins"),
        );
        assert!(
            text.contains("app")
                && text.contains("blocked")
                && text.contains("needs mylib ^1.2: not installed"),
            "{text}"
        );
    }

    #[test]
    fn network_approvals_say_where_tokens_belong() {
        let asked = PermissionSet {
            net: vec!["api.example.com".into()],
            ..Default::default()
        };
        let note = net_note("gh", &asked).unwrap();
        assert!(
            note.contains("plugin-data/gh/") && note.contains("config.toml"),
            "{note}"
        );
        assert_eq!(net_note("gh", &PermissionSet::default()), None);
    }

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
                tasks: Vec::new(),
                in_flight: 0,
                reload_pending: false,
            },
            PluginInfo {
                name: "broken".into(),
                state: PluginState::Failed,
                detail: Some("init.luau:1: oops".into()),
                commands: vec![],
                tools: vec![],
                status: false,
                permissions: None,
                tasks: Vec::new(),
                in_flight: 0,
                reload_pending: false,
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
    fn a_plugin_waiting_for_approval_shows_what_it_asks() {
        let info = PluginInfo {
            name: "g".into(),
            state: PluginState::NeedsApproval,
            detail: None,
            commands: vec![],
            tools: vec![],
            status: false,
            permissions: Some(PermissionSet {
                exec: vec!["git".into()],
                memory: vec![h7_protocol::plugin::MemoryScope::Global],
                ..Default::default()
            }),
            tasks: Vec::new(),
            in_flight: 0,
            reload_pending: false,
        };
        assert_eq!(
            list_text(&[info], Path::new("/h/plugins")),
            "NAME  STATE           COMMANDS  TOOLS  DETAIL\n\
             g     needs_approval  -         -\n  \
             asks to: run git; use global memory\n"
        );
    }

    #[test]
    fn an_empty_list_says_where_plugins_go() {
        assert_eq!(
            list_text(&[], Path::new("/h/plugins")),
            "no plugins in /h/plugins\n"
        );
    }

    #[test]
    fn jobs_list_as_a_table() {
        use h7_protocol::plugin::JobStatus;
        assert_eq!(jobs_text(&[]), "no jobs\n");
        let job = JobInfo {
            plugin: "review".into(),
            id: "17-1".into(),
            name: "ship".into(),
            key: Some("issue-123".into()),
            status: JobStatus::Running,
            progress: "waiting for CI on #52".into(),
            started_at_ms: 17,
            resumes: 1,
        };
        assert_eq!(
            jobs_text(&[job]),
            "ID    PLUGIN  JOB               STATUS   RESUMES  PROGRESS\n\
             17-1  review  ship [issue-123]  running  1        waiting for CI on #52\n"
        );
    }

    #[test]
    fn the_detail_shows_running_tasks_and_a_pending_reload() {
        let task = |id: u64, name: &str| h7_protocol::plugin::PluginTask {
            id,
            name: name.into(),
            started_at_ms: 1,
        };
        let mut info = PluginInfo {
            name: "d".into(),
            state: PluginState::Loaded,
            detail: None,
            commands: vec![],
            tools: vec![],
            status: false,
            permissions: None,
            tasks: vec![task(1, "dispatch #52: waiting for CI"), task(2, "task 2")],
            in_flight: 0,
            reload_pending: false,
        };
        assert_eq!(
            detail_text(&info),
            "running: dispatch #52: waiting for CI, task 2"
        );
        info.reload_pending = true;
        info.detail = Some("note".into());
        assert_eq!(detail_text(&info), "reload pending (2 tasks); note");
        info.tasks.truncate(1);
        assert_eq!(detail_text(&info), "reload pending (1 task); note");
        // A command or tool call in flight shows apart from the tasks.
        info.reload_pending = false;
        info.tasks.clear();
        info.in_flight = 1;
        assert_eq!(detail_text(&info), "1 command or tool call in flight; note");
    }
}
