//! `h7-server-06`, the H7 0.6 server (spec 3, 15): one per home. It wires
//! the kernel, the store, the wire, the Warden, the services, the backends,
//! the gateway and the plugins, and owns nothing else: every rule lives in
//! the crate it wires.
//!
//! `h7-server-06 --help` lists its commands.

pub mod args;
pub mod boot;
pub mod clients;
pub mod error;
pub mod node;
pub mod pair;
pub mod serve;
pub mod systems;
pub mod wiredump;

use args::Command;
use error::ServerError;

/// Runs one command. A command that serves blocks until the server stops.
pub fn run(cmd: Command) -> Result<(), ServerError> {
    match cmd {
        Command::Help => {
            println!("{}", args::USAGE);
            Ok(())
        }
        Command::Version => {
            println!("h7-server-06 {}", env!("CARGO_PKG_VERSION"));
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
        Command::WireDump { opts, input } => wire_dump(opts, input.as_deref()),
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
            let file = std::fs::File::open(path)
                .map_err(|e| ServerError::Usage(format!("cannot read {}: {e}", path.display())))?;
            wiredump::dump(std::io::BufReader::new(file), out, opts)
        }
        None => wiredump::dump(std::io::stdin().lock(), out, opts),
    };
    match written {
        Ok(_) => Ok(()),
        Err(h7_wire::WireError::Io(e)) if e.kind() == std::io::ErrorKind::BrokenPipe => Ok(()),
        Err(e) => Err(ServerError::start("wire dump", e)),
    }
}
