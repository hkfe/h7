//! The command line. Hand-written: a handful of commands, no parser crate.

use std::path::PathBuf;

use crate::error::ServerError;

/// One command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Help,
    Version,
    /// Boots (home, config, registry) and reports, without serving.
    Check {
        home: Option<PathBuf>,
    },
}

pub const USAGE: &str = "\
usage:
  h7-server-06 --help | --version
  h7-server-06 check [--home <dir>]      check the home and config.toml, then exit";

fn usage(why: impl Into<String>) -> ServerError {
    ServerError::Usage(why.into())
}

/// Reads `--home <dir>` from `rest`; anything else is a usage error.
pub(crate) fn home_only(rest: &[String]) -> Result<Option<PathBuf>, ServerError> {
    match rest {
        [] => Ok(None),
        [flag, dir] if flag == "--home" => Ok(Some(PathBuf::from(dir))),
        _ => Err(usage(format!("unexpected arguments: {}", rest.join(" ")))),
    }
}

/// Parses the arguments after the program name.
pub fn parse<I: IntoIterator<Item = String>>(args: I) -> Result<Command, ServerError> {
    let args: Vec<String> = args.into_iter().collect();
    let Some((first, rest)) = args.split_first() else {
        return Err(usage("no command given"));
    };
    match first.as_str() {
        "--help" | "-h" | "help" => Ok(Command::Help),
        "--version" | "-V" => Ok(Command::Version),
        "check" => Ok(Command::Check {
            home: home_only(rest)?,
        }),
        other => Err(usage(format!("unknown command {other}"))),
    }
}
