//! `h7-server`, the H7 server (spec 3, 15): one per home. It wires
//! the kernel, the store, the wire, the Warden, the services, the backends,
//! the gateway and the plugins, and owns nothing else: every rule lives in
//! the crate it wires.
//!
//! `h7-server --help` lists its commands.

pub mod account;
pub mod args;
pub mod backend_switch;
pub mod boot;
pub mod bug;
pub mod clients;
pub mod debug_ring;
pub mod defaults;
pub mod error;
pub mod explain;
pub mod import05;
pub mod mcp;
pub mod node;
pub mod offers;
pub mod open_chat;
pub mod pair;
pub mod plugin_cmd;
pub mod plugin_settings;
pub mod plugin_test;
pub mod programs;
pub mod scrub;
pub mod selftest;
pub mod serve;
pub mod session_files;
pub mod stop;
pub mod systems;
pub mod term;
pub mod wiredump;

/// The version this build says it is: a nightly's (`H7_BUILD_VERSION`, set
/// by build.yml), else the Cargo one. Gates keep `CARGO_PKG_VERSION`.
pub const BUILD_VERSION: &str = env!("H7_BUILD_VERSION");

/// What `h7-server --version` prints: two words, the short commit as
/// semver build metadata when the build knew it (`h7-server
/// 0.6.0-dev+abc1234`). packaging/h7up/core.py reads it.
pub fn version_line() -> String {
    match option_env!("H7_BUILD_COMMIT").filter(|c| !c.is_empty()) {
        Some(commit) => format!("h7-server {BUILD_VERSION}+{commit}"),
        None => format!("h7-server {BUILD_VERSION}"),
    }
}

use args::Command;
use error::ServerError;

/// Runs one command. A command that serves blocks until the server stops.
pub fn run(cmd: Command) -> Result<(), ServerError> {
    match cmd {
        Command::Serve {
            home,
            listen,
            public,
        } => serve::serve(home, listen, public),
        Command::Help => {
            println!("{}\n{}\n{}", args::USAGE, explain::USAGE, plugin_cmd::USAGE);
            Ok(())
        }
        Command::Version => {
            println!("{}", version_line());
            Ok(())
        }
        Command::Check { home } => {
            let home = boot::resolve_home(home.as_deref());
            let booted = boot::boot(&home, false)?;
            println!(
                "home: {}\nlogs: {}\nconfig: ok",
                booted.home.display(),
                booted.log_dir.display()
            );
            Ok(())
        }
        Command::Pair { home, pairing } => {
            let home = boot::resolve_home(home.as_deref());
            said_backup(boot::check_home(&home)?);
            std::fs::create_dir_all(&home).map_err(|e| ServerError::start("the home folder", e))?;
            let replaced = pair::pair(&home, &pairing)?;
            println!(
                "{} client/{}; it can link once the server restarts",
                if replaced { "re-paired" } else { "paired" },
                pairing.name
            );
            Ok(())
        }
        Command::Unpair { home, name } => {
            let home = boot::resolve_home(home.as_deref());
            said_backup(boot::check_home(&home)?);
            if pair::unpair(&home, &name)? {
                println!("unpaired client/{name}; a running server drops it at its next restart");
            } else {
                println!("client/{name} was not paired");
            }
            Ok(())
        }
        Command::SelfTest { dir } => {
            println!("{}", selftest::self_test(&dir)?);
            Ok(())
        }
        Command::Import05 { home, backup } => {
            let report = import05::cli(home.as_deref(), &backup)?;
            let (code, detail, next) = report.summary();
            if report.failed.is_empty() {
                println!("{code}: {detail}");
                Ok(())
            } else {
                let e = h7_errors::H7Error::new(h7_errors::Code::new(code), detail).with_next(next);
                Err(ServerError::Coded(e))
            }
        }
        Command::WireDump { opts, input } => wire_dump(opts, input.as_deref()),
        Command::Plugin(cmd) => plugin_cmd::run(cmd),
        Command::Bug(opts) => bug::run(opts),
        Command::Account(opts) => account::run(opts),
        Command::Explain(cmd) => explain::run(cmd),
    }
}

/// Says in the terminal why a command failed.
pub fn tell(e: &h7_errors::H7Error) {
    h7_trace::report(e);
    // A red cross and "Error" first on a terminal; plain text otherwise.
    eprintln!("{}", term::Term::stderr().error(&e.render()));
}

/// A run the person stopped with Ctrl+C, or that ended in `h7/cancelled`.
pub const INTERRUPTED: u8 = 130;

/// The exit status of each class (error codes spec 6.2 and 16): 1 for a
/// bug in H7, 2 to 11 for the others, 0 for `info`.
pub fn class_status(class: h7_errors::Class) -> u8 {
    use h7_errors::Class;
    match class {
        Class::H7 => 1,
        Class::Input => 2,
        Class::Config => 3,
        Class::Grant => 4,
        Class::Setup => 5,
        Class::Network => 6,
        Class::Backend => 7,
        Class::Plugin => 8,
        Class::State => 9,
        Class::Limit => 10,
        Class::Transient => 11,
        Class::Info => 0,
    }
}

/// The exit status for a failed command (error codes spec 16): its
/// code's class's, so a usage error (`h7/server_usage`, class `input`)
/// exits 2. `h7/cancelled` exits 130, as an interrupt does. A code the
/// registry does not know is a bug in H7 and exits 1, and so does an
/// `info` code here: no failed run exits 0.
pub fn exit_status(e: &h7_errors::H7Error) -> u8 {
    if e.code() == h7_errors::codes::CANCELLED {
        return INTERRUPTED;
    }
    match e.spec().map(|s| class_status(s.class)) {
        Some(0) | None => 1,
        Some(status) => status,
    }
}

/// Tells the user where a 0.5 home's files went (`boot` logs it instead).
fn said_backup(backup: Option<std::path::PathBuf>) {
    if let Some(at) = backup {
        eprintln!("moved the H7 0.5 files of this home into {}", at.display());
    }
}

/// `wire dump`: one JSON line per frame of `input` (stdin if `None`) on
/// stdout. A reader that closes the pipe early (`| head`) is not an error.
fn wire_dump(
    opts: wiredump::DumpOptions,
    input: Option<&std::path::Path>,
) -> Result<(), ServerError> {
    let out = std::io::BufWriter::new(std::io::stdout().lock());
    let written = match input {
        Some(path) => {
            let file = std::fs::File::open(path).map_err(|e| wiredump::open_error(path, e))?;
            wiredump::dump(std::io::BufReader::new(file), out, opts)
        }
        None => wiredump::dump(std::io::stdin().lock(), out, opts),
    };
    match written {
        Ok(_) => Ok(()),
        Err(h7_wire::WireError::Io(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(wiredump::dump_error(e)),
    }
}

#[cfg(test)]
mod version_tests {
    use super::*;

    #[test]
    fn the_version_line_is_two_words_with_the_commit_as_build_metadata() {
        let line = version_line();
        let words: Vec<&str> = line.split(' ').collect();
        assert_eq!(words.len(), 2, "{line}");
        assert_eq!(words[0], "h7-server");
        let (version, commit) = match words[1].split_once('+') {
            Some((v, c)) => (v, Some(c)),
            None => (words[1], None),
        };
        assert_eq!(version, BUILD_VERSION);
        assert!(semver::Version::parse(words[1]).is_ok(), "{line}");
        assert_eq!(
            commit,
            option_env!("H7_BUILD_COMMIT").filter(|c| !c.is_empty())
        );
    }
}
