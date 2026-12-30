//! The command line. Hand-written: a handful of commands, no parser crate.

use std::path::PathBuf;

use crate::error::ServerError;

/// One command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Serves until Ctrl-C. `listen` empty: the default endpoints
    /// (`serve::default_endpoints`). `public`: a WebSocket endpoint may
    /// be a non-loopback address (a container's).
    Serve {
        home: Option<PathBuf>,
        listen: Vec<String>,
        public: bool,
    },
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
    /// `--self-test <dir>`: serves `<dir>/home` on a pipe of its own, dials
    /// it, stops (the updater's check of a new build).
    SelfTest {
        dir: PathBuf,
    },
    /// `import-0.5 <backup folder>`: imports a 0.5 home's backup again.
    Import05 {
        home: Option<PathBuf>,
        backup: PathBuf,
    },
    /// `wire dump`: frames from a capture file or stdin to JSON lines.
    WireDump {
        opts: crate::wiredump::DumpOptions,
        input: Option<PathBuf>,
    },
    /// `plugin ...`: the plugin author's commands (`plugin_cmd`).
    Plugin(crate::plugin_cmd::PluginCommand),
    /// `bug`: a scrubbed bug report written on this machine (`h7 bug`).
    Bug(crate::bug::BugOptions),
    /// `account`: the logins of the providers (`h7 account`).
    Account(crate::account::AccountOptions),
    /// `explain`: what an error code means (`h7 explain`).
    Explain(crate::explain::ExplainCommand),
}

pub const USAGE: &str = "\
usage:
  h7-server [serve] [--home <dir>] [--listen <scheme:addr>]... [--public]
                                         serve until Ctrl-C (default: the local pipe and ws:127.0.0.1:7457);
                                         --public lets a ws: endpoint use a non-loopback address
                                         (only paired clients link; ws is plain: put TLS in front)
  h7-server --help | --version
  h7-server check [--home <dir>]         check the home and config.toml, then exit
  h7-server pair <name> <key hex> [--tools a,b|*] [--isolation I0|I1|I2] [--home <dir>]
                                         let a client key link as client/<name>;
                                         * leaves out logs:read (/log), server:stop (h7 stop)
                                         and accounts:use (/account): name them beside it,
                                         *,logs:read,server:stop,accounts:use
  h7-server unpair <name> [--home <dir>]
                                         remove the pairing of client/<name>
  h7-server import-0.5 <backup folder> [--home <dir>]
                                         import the H7 0.5 data of a backup-0.5-<time> folder
                                         again (the server must be stopped)
  h7-server wire dump [--show-grants] [--raw] [--max-frame <bytes>] [<capture file>]
                                         ProtoWire frames (file or stdin) as JSON lines
  h7-server bug [--list] [--crash <id>] [--with-log] [--out <file>] [--issue] [--home <dir>]
                                         write a scrubbed bug report on this machine (h7 bug); sends nothing
  h7-server account <command> [--home <dir>]
                                         add, list and change the logins H7 knows (h7 account help)
  h7-server --self-test <dir>            serve <dir>/home on a pipe of its own, dial it, stop";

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
    // No command serves, and so does a leading flag (`--home d`).
    let Some((first, rest)) = args.split_first() else {
        return serve_args(&[]);
    };
    match first.as_str() {
        "--help" | "-h" | "help" => Ok(Command::Help),
        "--version" | "-V" => Ok(Command::Version),
        "--self-test" => match rest {
            [dir] => Ok(Command::SelfTest {
                dir: PathBuf::from(dir),
            }),
            _ => Err(usage("--self-test takes one folder")),
        },
        "serve" => serve_args(rest),
        flag if flag.starts_with("--") => serve_args(&args),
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
        "plugin" => Ok(Command::Plugin(crate::plugin_cmd::parse(rest)?)),
        // The 0.5 server's commands: say what replaced them.
        old @ ("plugin-check" | "plugin-test" | "plugin-migrate" | "seed") => Err(usage(format!(
            "{old} was an H7 0.5 command: {}",
            crate::plugin_cmd::gone(old)
        ))),
        "import-0.5" => match rest.split_first() {
            Some((backup, flags)) if !backup.starts_with("--") => Ok(Command::Import05 {
                home: home_only(flags)?,
                backup: PathBuf::from(backup),
            }),
            _ => Err(usage("import-0.5 takes a backup-0.5-<time> folder")),
        },
        "bug" => Ok(Command::Bug(crate::bug::parse(rest)?)),
        "account" => Ok(Command::Account(crate::account::parse(rest)?)),
        "explain" => Ok(Command::Explain(crate::explain::parse(rest)?)),
        "wire" => match rest.split_first() {
            Some((sub, words)) if sub == "dump" => wire_dump(words),
            _ => Err(usage("wire takes one command: dump")),
        },
        other => Err(usage(format!("unknown command {other}"))),
    }
}

/// `serve [--home <dir>] [--listen <endpoint>]... [--public]`.
fn serve_args(words: &[String]) -> Result<Command, ServerError> {
    let (mut home, mut listen, mut public) = (None, Vec::new(), false);
    let mut it = words.iter();
    while let Some(flag) = it.next() {
        if flag == "--public" {
            public = true;
            continue;
        }
        let value = it
            .next()
            .ok_or_else(|| usage(format!("{flag} needs a value")))?;
        match flag.as_str() {
            "--home" => home = Some(PathBuf::from(value)),
            "--listen" => listen.push(value.clone()),
            other => return Err(usage(format!("unknown flag {other}"))),
        }
    }
    Ok(Command::Serve {
        home,
        listen,
        public,
    })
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
