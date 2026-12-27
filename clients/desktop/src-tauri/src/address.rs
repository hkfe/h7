//! Where the server listens, and the key it must know: the same home as
//! every other client's (`H7_HOME`, else `~/.h7`).

use std::io;
use std::path::{Path, PathBuf};

use h7_protocol::transport;

/// A home and its server's address. No `Debug`: the key is a secret and
/// must not reach a log.
pub struct Address {
    /// The home's canonical path.
    pub home: PathBuf,
    /// The pipe or socket.
    pub endpoint: PathBuf,
    /// Only a server that proves it knows this key is ours.
    pub key: String,
}

impl Address {
    /// The user's own home.
    pub fn find() -> io::Result<Address> {
        Address::of(&transport::resolve_home())
    }

    /// `home`'s address; the home and its key are made if missing, as the
    /// server would.
    pub fn of(home: &Path) -> io::Result<Address> {
        let home = transport::canonical_home(home)?;
        Ok(Address {
            endpoint: transport::endpoint(&home),
            key: transport::server_key(&home)?,
            home,
        })
    }

    /// The server's log: its last line says why a server that exited did.
    pub fn log(&self) -> PathBuf {
        self.home.join("server.log")
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn two_clients_of_a_home_find_the_same_address_and_key() {
        let temp = tempfile::tempdir().unwrap();
        let first = Address::of(&temp.path().join("h7")).unwrap();
        let second = Address::of(&temp.path().join("h7")).unwrap();
        assert_eq!(first.endpoint, second.endpoint);
        assert_eq!(first.key, second.key);
        assert_eq!(first.log(), first.home.join("server.log"));
    }
}
