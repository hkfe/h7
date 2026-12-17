//! The local pipe: a named pipe on Windows, a Unix socket elsewhere. Only
//! one server listens per endpoint.

use std::io;
use std::path::Path;

#[cfg(windows)]
pub use windows::Listener;

#[cfg(unix)]
pub use unix::Listener;

#[cfg(windows)]
mod windows {
    use super::*;
    use tokio::net::windows::named_pipe::{NamedPipeServer, ServerOptions};

    pub struct Listener {
        name: String,
        next: NamedPipeServer,
    }

    impl Listener {
        /// Creates the pipe. `None` if its name is taken: by another server, or
        /// by another program (another user can create any free name).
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

    impl Listener {
        /// Stops taking clients.
        pub fn close(self) -> Bound {
            Bound
        }
    }

    /// A pipe goes with its last handle: nothing to clean up.
    pub struct Bound;

    impl Bound {
        pub fn cleanup(self) {}
    }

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

    use std::os::unix::fs::MetadataExt;
    use std::path::PathBuf;

    pub struct Listener {
        listener: UnixListener,
        bound: Bound,
    }

    /// The socket file this server made, to remove when it stops, but
    /// only if it is still that one.
    pub struct Bound {
        path: PathBuf,
        /// Its device, inode and change time (an inode number is often
        /// reused at once for the next file).
        id: Option<(u64, u64, i64, i64)>,
    }

    fn id(path: &Path) -> Option<(u64, u64, i64, i64)> {
        std::fs::symlink_metadata(path)
            .ok()
            .map(|m| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
    }

    impl Listener {
        /// Binds the socket. `None` if a server answers on it; a stale
        /// socket file is replaced (the caller holds the home's lock, so
        /// no other server is binding it).
        pub fn bind(endpoint: &Path) -> io::Result<Option<Listener>> {
            if endpoint.exists() {
                if std::os::unix::net::UnixStream::connect(endpoint).is_ok() {
                    return Ok(None);
                }
                std::fs::remove_file(endpoint)?;
            }
            let listener = UnixListener::bind(endpoint)?;
            let bound = Bound {
                path: endpoint.to_path_buf(),
                id: id(endpoint),
            };
            Ok(Some(Listener { listener, bound }))
        }

        pub async fn accept(&mut self) -> io::Result<UnixStream> {
            Ok(self.listener.accept().await?.0)
        }

        /// Stops taking clients.
        pub fn close(self) -> Bound {
            self.bound
        }
    }

    impl Bound {
        /// Removes the socket file, if it is still the one this server
        /// made.
        pub fn cleanup(self) {
            if self.id.is_some() && id(&self.path) == self.id {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }

    #[cfg(test)]
    mod tests {
        #![allow(clippy::unwrap_used)]

        use super::*;

        #[tokio::test]
        async fn a_socket_another_server_made_is_left_alone() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("s.sock");
            let ours = Listener::bind(&path).unwrap().unwrap().close();
            // Another server's, bound since.
            std::fs::remove_file(&path).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(20));
            let theirs = Listener::bind(&path).unwrap().unwrap();
            ours.cleanup();
            assert!(path.exists(), "the other server's socket was removed");
            theirs.close().cleanup();
            assert!(!path.exists());
        }
    }
}
