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

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used)]

        use std::time::Duration;

        use tokio::net::windows::named_pipe::ClientOptions;

        use super::*;

        #[tokio::test]
        async fn a_client_that_leaves_before_it_is_accepted_does_not_stop_the_next() {
            let name = format!(r"\\.\pipe\h7-test-accept-{}", std::process::id());
            let mut listener = Listener::bind(Path::new(&name)).unwrap().unwrap();
            // Connects and leaves before the server waits for it.
            drop(ClientOptions::new().open(&name).unwrap());
            let first = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await;
            assert!(first.is_ok(), "accept hung");
            // It is accepted (as a stream that ends at once), and the
            // pipe is ready for the next client: no broken instance is
            // waited on again.
            assert!(first.unwrap().is_ok());
            let next = tokio::spawn({
                let name = name.clone();
                async move {
                    loop {
                        match ClientOptions::new().open(&name) {
                            Ok(client) => return client,
                            Err(_) => tokio::time::sleep(Duration::from_millis(10)).await,
                        }
                    }
                }
            });
            let accepted = tokio::time::timeout(Duration::from_secs(5), listener.accept()).await;
            assert!(
                accepted.is_ok_and(|a| a.is_ok()),
                "no client was accepted after the one that left"
            );
            next.abort();
        }
    }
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
