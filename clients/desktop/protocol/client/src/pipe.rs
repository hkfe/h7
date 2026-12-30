//! The local pipe to a server: a named pipe on Windows, a Unix socket
//! elsewhere.

use std::io;
use std::path::Path;

use tokio::io::{AsyncRead, AsyncWrite};

/// A stream a [`crate::Client`] talks over.
pub trait Io: AsyncRead + AsyncWrite + Send + Unpin {}
impl<T: AsyncRead + AsyncWrite + Send + Unpin> Io for T {}

#[cfg(windows)]
pub(crate) async fn open(endpoint: &Path) -> io::Result<Box<dyn Io>> {
    let pipe = tokio::net::windows::named_pipe::ClientOptions::new().open(endpoint)?;
    Ok(Box::new(pipe))
}

#[cfg(unix)]
pub(crate) async fn open(endpoint: &Path) -> io::Result<Box<dyn Io>> {
    Ok(Box::new(tokio::net::UnixStream::connect(endpoint).await?))
}
