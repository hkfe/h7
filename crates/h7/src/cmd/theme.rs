//! `h7 theme`: list the themes and print one as a starting file. Local: it
//! reads `$H7_HOME/themes` and `config.toml` and never needs the server.

use std::process::ExitCode;

use h7_protocol::paths;

use crate::tui::theme_file::{self, configured, themes_dir};

#[derive(Debug, clap::Subcommand)]
pub enum ThemeCommand {
    /// List the built-in themes and the theme files; `*` marks the one in use.
    List,
    /// Print every token of a theme (the one in use by default) as a theme file.
    Dump {
        /// Theme to print.
        name: Option<String>,
    },
}

pub fn run(command: ThemeCommand) -> anyhow::Result<ExitCode> {
    let home = paths::home_dir();
    let dir = themes_dir(&home);
    let chosen = configured(&paths::config_file());
    match command {
        ThemeCommand::List => {
            let current = chosen.as_deref().unwrap_or(crate::tui::theme::EMBER);
            for listed in theme_file::list(&dir) {
                let mark = if listed.name == current { "*" } else { " " };
                let origin = if listed.builtin {
                    "built-in".to_owned()
                } else {
                    dir.join(format!("{}.toml", listed.name))
                        .display()
                        .to_string()
                };
                let mut line = format!("{mark} {:<16} {origin}", listed.name);
                if let Some(error) = listed.error {
                    line.push_str(&format!("\n    error: {error}"));
                }
                println!("{line}");
            }
            if let Err(error) = chosen {
                eprintln!("h7: {error}");
                return Ok(ExitCode::FAILURE);
            }
            Ok(ExitCode::SUCCESS)
        }
        ThemeCommand::Dump { name } => {
            let name = match name {
                Some(name) => name,
                None => match chosen {
                    Ok(name) => name,
                    Err(error) => {
                        eprintln!("h7: {error}");
                        return Ok(ExitCode::FAILURE);
                    }
                },
            };
            match theme_file::load(&name, &dir) {
                Ok(palette) => {
                    print!("{}", theme_file::dump(&palette));
                    Ok(ExitCode::SUCCESS)
                }
                Err(error) => {
                    eprintln!("h7: {error}");
                    Ok(ExitCode::FAILURE)
                }
            }
        }
    }
}
