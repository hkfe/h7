//! `h7`: a terminal app for working with Claude Code.

mod tui;

use std::io;
use std::process::ExitCode;

use clap::Parser;
use h7_core::{Core, Open};

/// Chat with Claude Code in a terminal UI.
#[derive(Debug, Parser)]
#[command(version)]
struct Args {
    /// Continue a chat by its session id (Claude Code's or H7's); without
    /// an id, pick one.
    #[arg(long, value_name = "ID", num_args = 0..=1, default_missing_value = "")]
    resume: Option<String>,
    /// Continue the newest chat in this folder.
    #[arg(long = "continue", short = 'c')]
    continue_newest: bool,
}

fn main() -> ExitCode {
    let args = Args::parse();
    match run(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("h7: {e}");
            ExitCode::FAILURE
        }
    }
}

fn run(args: Args) -> io::Result<()> {
    let core = Core::from_env()?;
    let cwd = std::env::current_dir()?;
    let pick = args.resume.as_deref() == Some("");
    let open = if let Some(id) = args.resume.filter(|id| !id.is_empty()) {
        Open::Chat(id)
    } else if args.continue_newest {
        core.newest_chat_in(&cwd)
            .map_or_else(|| Open::New(cwd.clone()), |chat| Open::Chat(chat.id))
    } else {
        Open::New(cwd.clone())
    };
    let mut app = tui::App::new(core, open, cwd)?;
    if pick {
        app.open_picker();
    }
    tui::run(&mut app)
}
