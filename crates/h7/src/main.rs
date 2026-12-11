mod cmd;
mod palette;
mod render;
mod screensaver;
mod tui;

use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand};

use cmd::approve::ApproveArgs;
use cmd::attach::AttachArgs;
use cmd::close::CloseArgs;
use cmd::run::RunArgs;
use cmd::send::SendArgs;
use cmd::server::ServerCommand;
use screensaver::ScreensaverArgs;

/// H7: a coding-agent CLI.
#[derive(Debug, Parser)]
#[command(version, about)]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Run the animated H7 logo full-screen.
    Screensaver(ScreensaverArgs),
    /// Start a session, print its events until the turn ends.
    Run(RunArgs),
    /// Replay a session's events, then follow it live.
    Attach(AttachArgs),
    /// Send a follow-up message to a session and print the reply.
    Send(SendArgs),
    /// List sessions.
    Ls,
    /// Close a session.
    Close(CloseArgs),
    /// Answer a session's pending approval (approve, or deny with --deny).
    Approve(ApproveArgs),
    /// Manage the H7 server.
    #[command(subcommand)]
    Server(ServerCommand),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Some(Command::Screensaver(args)) => screensaver::run(args).map(|()| ExitCode::SUCCESS),
        Some(Command::Run(args)) => cmd::run::run(args),
        Some(Command::Attach(args)) => cmd::attach::run(args),
        Some(Command::Send(args)) => cmd::send::run(args),
        Some(Command::Ls) => cmd::ls::run(),
        Some(Command::Close(args)) => cmd::close::run(args),
        Some(Command::Approve(args)) => cmd::approve::run(args),
        Some(Command::Server(command)) => cmd::server::run(command),
        None => Cli::command()
            .print_help()
            .map(|()| ExitCode::SUCCESS)
            .map_err(Into::into),
    };

    result.unwrap_or_else(|err| {
        eprintln!("error: {err:#}");
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
