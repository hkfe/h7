mod cmd;
mod screensaver;

use std::process::ExitCode;

use clap::{CommandFactory, Parser, Subcommand};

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
    /// Manage the H7 server.
    #[command(subcommand)]
    Server(ServerCommand),
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command {
        Some(Command::Screensaver(args)) => screensaver::run(args).map(|()| ExitCode::SUCCESS),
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
