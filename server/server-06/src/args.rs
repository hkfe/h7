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
    /// `wire dump`: frames from a capture file or stdin to JSON lines.
    WireDump {
        opts: crate::wiredump::DumpOptions,
        input: Option<PathBuf>,
    },
}

pub const USAGE: &str = "\
usage:
  h7-server-06 --help | --version
  h7-server-06 check [--home <dir>]      check the home and config.toml, then exit
  h7-server-06 wire dump [--show-grants] [--raw] [--max-frame <bytes>] [<capture file>]
                                         ProtoWire frames (file or stdin) as JSON lines";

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
        "wire" => match rest.split_first() {
            Some((sub, words)) if sub == "dump" => wire_dump(words),
            _ => Err(usage("wire takes one command: dump")),
        },
        other => Err(usage(format!("unknown command {other}"))),
    }
}

fn wire_dump(words: &[String]) -> Result<Command, ServerError> {
    let mut opts = crate::wiredump::DumpOptions::default();
    let mut input = None;
    let mut it = words.iter();
    while let Some(w) = it.next() {
        match w.as_str() {
            "--show-grants" => opts.show_grants = true,
            "--raw" => opts.typed = false,
            "--max-frame" => {
                let n = it
                    .next()
                    .and_then(|n| n.parse::<usize>().ok())
                    .filter(|n| *n > 0);
                opts.max_frame = n.ok_or_else(|| usage("--max-frame takes a byte count"))?;
            }
            flag if flag.starts_with("--") => return Err(usage(format!("unknown flag {flag}"))),
            file if input.is_none() => input = Some(PathBuf::from(file)),
            extra => return Err(usage(format!("unexpected argument {extra}"))),
        }
    }
    Ok(Command::WireDump { opts, input })
}
