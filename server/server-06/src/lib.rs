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
    }
}
