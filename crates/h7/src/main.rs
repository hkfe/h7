mod cmd;
mod palette;
mod render;
mod screensaver;
mod tui;

use std::io::IsTerminal;
use std::process::ExitCode;

use clap::{Parser, Subcommand};

use cmd::approve::ApproveArgs;
use cmd::attach::AttachArgs;
use cmd::close::CloseArgs;
use cmd::config::ConfigCommand;
use cmd::plugin::PluginCommand;
use cmd::profile::ProfileCommand;
use cmd::registry::RegistryCommand;
use cmd::run::RunArgs;
use cmd::send::SendArgs;
use cmd::server::ServerCommand;
use cmd::theme::ThemeCommand;
use screensaver::ScreensaverArgs;
use tui::TuiArgs;

/// Exit status of bare `h7` when there is no terminal to open the UI on.
const EXIT_NO_TERMINAL: u8 = 2;

/// H7: a coding-agent CLI. Without a command it opens the interactive UI.
#[derive(Debug, Parser)]
#[command(version, about, args_conflicts_with_subcommands = true)]
struct Cli {
    #[command(flatten)]
    tui: TuiArgs,

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the screensaver (Game of Life) full-screen.
    Screensaver(ScreensaverArgs),
    /// Start a session, print its events until the turn ends.
    Run(RunArgs),
    /// Replay a session's events, then follow it live.
    Attach(AttachArgs),
    /// Send a follow-up message to a session and print the reply.
    Send(SendArgs),
    /// List sessions.
    Ls {
        /// Also list the sessions closed for good, from their files on disk.
        #[arg(long)]
        all: bool,
    },
    /// Close a session.
    Close(CloseArgs),
    /// Answer a session's pending approval (approve, or deny with --deny).
    Approve(ApproveArgs),
    /// Manage the H7 server.
    #[command(subcommand)]
    Server(ServerCommand),
    /// Manage plugins.
    #[command(subcommand)]
    Plugin(PluginCommand),
    /// Read and change settings.
    #[command(subcommand)]
    Config(ConfigCommand),
    /// List themes, or print one as a starting theme file.
    #[command(subcommand)]
    Theme(ThemeCommand),
    /// Share config.toml, plugins/ and plugins.lock between machines through git.
    #[command(subcommand)]
    Profile(ProfileCommand),
    /// Manage plugin registries (git repositories of plugin index files).
    #[command(subcommand)]
    Registry(RegistryCommand),
    /// Serve plugin tools to an agent CLI over MCP (started by H7 itself).
    #[command(hide = true)]
    McpBridge,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Some(Command::Screensaver(args)) => screensaver::run(args).map(|()| ExitCode::SUCCESS),
        Some(Command::Run(args)) => cmd::run::run(args),
        Some(Command::Attach(args)) => cmd::attach::run(args),
        Some(Command::Send(args)) => cmd::send::run(args),
        Some(Command::Ls { all }) => cmd::ls::run(all),
        Some(Command::Close(args)) => cmd::close::run(args),
        Some(Command::Approve(args)) => cmd::approve::run(args),
        Some(Command::Server(command)) => cmd::server::run(command),
        Some(Command::Plugin(command)) => cmd::plugin::run(command),
        Some(Command::Config(command)) => cmd::config::run(command),
        Some(Command::Theme(command)) => cmd::theme::run(command),
        Some(Command::Profile(command)) => cmd::profile::run(command),
        Some(Command::Registry(command)) => cmd::registry::run(command),
        Some(Command::McpBridge) => cmd::mcp_bridge::run(),
        None if !std::io::stdout().is_terminal() => {
            eprintln!(
                "h7: the interactive UI needs a terminal; use `h7 run <PROMPT>` to run a prompt without one"
            );
            Ok(ExitCode::from(EXIT_NO_TERMINAL))
        }
        None => tui::run(cli.tui),
    };

    result.unwrap_or_else(|err| {
        eprintln!("error: {err:#}");
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::*;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
