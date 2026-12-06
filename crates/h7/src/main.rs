mod screensaver;

use clap::{CommandFactory, Parser, Subcommand};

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
}

fn main() {
    let cli = Cli::parse();
    let result = match cli.command {
        Some(Command::Screensaver(args)) => screensaver::run(args),
        None => Cli::command().print_help().map_err(Into::into),
    };

    if let Err(err) = result {
        eprintln!("error: {err:#}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_definition_is_valid() {
        Cli::command().debug_assert();
    }
}
