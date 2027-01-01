//! `h7-server --self-test <dir>`: what `h7 update` and the installers run
//! on a new build before they switch to it (packaging/h7up/core.py,
//! `System.self_test`). It serves a fresh home, `<dir>/home`, on one pipe of
//! its own inside `<dir>` (never the default endpoints: the user's server
//! may hold them), dials that pipe, stops, and says `self-test ok`.

use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use h7_wire::transport::pipe::PipeTransport;
use h7_wire::transport::split_endpoint;
use h7_wire::{Transport, WireConfig};

use crate::boot::boot;
use crate::error::ServerError;
use crate::serve::Server;

/// The line a passed self-test prints last (h7up's `SELF_TEST_OK`).
pub fn ok_line() -> String {
    format!("h7-server {}: self-test ok", crate::BUILD_VERSION)
}

/// The self-test's home: `<dir>/home`.
pub fn home_of(dir: &Path) -> PathBuf {
    dir.join("home")
}

/// One pipe for this run only: `h7st-<pid>-<8 hex>`, as a Windows pipe
/// name, else a socket in a folder of that name in `dir` (the transport
/// makes it 0700).
pub fn endpoint(dir: &Path) -> String {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let pid = std::process::id();
    let salt = blake3::hash(format!("{pid}/{nanos}/{}", dir.display()).as_bytes());
    let name = format!("h7st-{pid}-{}", &salt.to_hex()[..8]);
    if cfg!(windows) {
        format!("pipe:{name}")
    } else {
        format!("pipe:{}", dir.join(name).join("h7.sock").display())
    }
}

/// Runs the self-test in `dir`; the line to print when it passed.
pub fn self_test(dir: &Path) -> Result<String, ServerError> {
    let home = home_of(dir);
    std::fs::create_dir_all(&home).map_err(|e| ServerError::start("the self-test's home", e))?;
    let booted = boot(&home, false)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| ServerError::start("the runtime", e))?;
    runtime.block_on(async move {
        let server = Server::start(booted, vec![endpoint(dir)]).await?;
        let dialed = match server.endpoints.first() {
            Some(ep) => dial(ep).await,
            // Start binds every endpoint it is given, so this is a bug.
            None => Err(ServerError::start(
                "the self-test's pipe",
                std::io::Error::from(std::io::ErrorKind::AddrNotAvailable),
            )),
        };
        server.stop().await;
        dialed
    })?;
    Ok(ok_line())
}

/// Opens a connection to `ep` and drops it: something listens there.
pub(crate) async fn dial(ep: &str) -> Result<(), ServerError> {
    let (_, target) =
        split_endpoint(ep).map_err(|e| ServerError::start("the self-test's pipe", e))?;
    let conn = PipeTransport::new(WireConfig::default().max_frame)
        .dial(target)
        .await
        .map_err(|e| ServerError::start("the self-test's pipe", e))?;
    drop(conn);
    Ok(())
}
