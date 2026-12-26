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
    /// `pair <name> <key>`: lets a client key link as `client/<name>`.
    Pair {
        home: Option<PathBuf>,
        pairing: crate::pair::Pairing,
    },
    /// `unpair <name>`.
    Unpair {
        home: Option<PathBuf>,
        name: String,
    },
}

pub const USAGE: &str = "\
usage:
  h7-server-06 --help | --version
  h7-server-06 check [--home <dir>]      check the home and config.toml, then exit
  h7-server-06 pair <name> <key hex> [--tools a,b|*] [--isolation I0|I1|I2] [--home <dir>]
                                         let a client key link as client/<name>
  h7-server-06 unpair <name> [--home <dir>]
                                         remove the pairing of client/<name>";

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
        "pair" => pair_args(rest),
        "unpair" => match rest.split_first() {
            Some((name, flags)) => Ok(Command::Unpair {
                home: home_only(flags)?,
                name: name.clone(),
            }),
            None => Err(usage("unpair takes a client name")),
        },
        other => Err(usage(format!("unknown command {other}"))),
    }
}

/// `pair <name> <key> [--tools ..] [--isolation ..] [--home ..]`.
fn pair_args(words: &[String]) -> Result<Command, ServerError> {
    let [name, key, flags @ ..] = words else {
        return Err(usage("pair takes a client name and its public key"));
    };
    let (mut tools, mut isolation, mut home) = (None, None, None);
    let mut it = flags.iter();
    while let Some(flag) = it.next() {
        let value = it
            .next()
            .ok_or_else(|| usage(format!("{flag} needs a value")))?;
        match flag.as_str() {
            "--tools" => tools = Some(value.as_str()),
            "--isolation" => isolation = Some(value.as_str()),
            "--home" => home = Some(PathBuf::from(value)),
            other => return Err(usage(format!("unknown flag {other}"))),
        }
    }
    let pairing = crate::pair::Pairing::new(name, key, tools, isolation)?;
    Ok(Command::Pair { home, pairing })
}
