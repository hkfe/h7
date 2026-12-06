//! Subcommand implementations that talk to the server.

pub mod server;

/// Builds the tokio runtime used by the server and client commands. The
/// screensaver stays synchronous and never calls this.
pub fn runtime() -> anyhow::Result<tokio::runtime::Runtime> {
    Ok(tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?)
}
