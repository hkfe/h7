//! The local pipe: a named pipe on Windows, a Unix socket elsewhere. Only
//! one server listens per endpoint.

use std::io;
use std::path::Path;

#[cfg(windows)]
pub use windows::{Listener, cleanup};

#[cfg(unix)]
pub use unix::{Listener, cleanup};

#[cfg(windows)]
mod windows {
    use super::*;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    pub struct Listener {
        name: String,
        next: NamedPipeServer,
    }

    impl Listener {
        /// Creates the pipe. `None` if another server has it.
        pub fn bind(endpoint: &Path) -> io::Result<Option<Listener>> {
            let name = endpoint.to_string_lossy().into_owned();
            match ServerOptions::new().first_pipe_instance(true).create(&name) {
                Ok(next) => Ok(Some(Listener { name, next })),
                Err(e) if e.kind() == io::ErrorKind::PermissionDenied => Ok(None),
                Err(e) => Err(e),
            }
        }

        /// Waits for a client, then readies the pipe for the next one.
        pub async fn accept(&mut self) -> io::Result<NamedPipeServer> {
            self.next.connect().await?;
            let fresh = ServerOptions::new().create(&self.name)?;
            Ok(std::mem::replace(&mut self.next, fresh))
        }
    }

    pub fn cleanup(_endpoint: &Path) {}
}

#[cfg(unix)]
mod unix {
    use super::*;
    use tokio::net::{UnixListener, UnixStream};

    pub struct Listener(UnixListener);

    impl Listener {
        /// Binds the socket. `None` if a server answers on it; a stale
        /// socket file is replaced.
        pub fn bind(endpoint: &Path) -> io::Result<Option<Listener>> {
            if endpoint.exists() {
                if std::os::unix::net::UnixStream::connect(endpoint).is_ok() {
                    return Ok(None);
                }
                std::fs::remove_file(endpoint)?;
            }
            Ok(Some(Listener(UnixListener::bind(endpoint)?)))
        }

        pub async fn accept(&mut self) -> io::Result<UnixStream> {
            Ok(self.0.accept().await?.0)
        }
    }

    pub fn cleanup(endpoint: &Path) {
        let _ = std::fs::remove_file(endpoint);
    }
}
