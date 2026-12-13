//! `h7-server`: one per H7 home. It owns every session and serves clients
//! JSON lines over a local pipe (see `h7-protocol`). Sessions keep running
//! when clients go away; `server.stop` ends it.

mod commands;
mod conn;
mod events;
mod hub;
mod listener;
mod log;
mod plugins;
mod requests;

use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use h7_core::Core;
use h7_protocol::transport;
use tokio::sync::Notify;

use crate::hub::Hub;
use crate::listener::Listener;

fn main() -> ExitCode {
    let home = match transport::canonical_home(&transport::resolve_home()) {
        Ok(home) => home,
        Err(e) => {
            eprintln!("h7-server: cannot use the H7 home: {e}");
            return ExitCode::FAILURE;
        }
    };
    log::init(&home);
    let core = match Core::with_home(home.clone()) {
        Ok(core) => core,
        Err(e) => return fail(format!("cannot read the config: {e}")),
    };
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build();
    match runtime {
        Ok(runtime) => runtime.block_on(serve(&home, core)),
        Err(e) => fail(format!("cannot start: {e}")),
    }
}

async fn serve(home: &Path, core: Core) -> ExitCode {
    let endpoint = transport::endpoint(home);
    let mut listener = match Listener::bind(&endpoint) {
        Ok(Some(listener)) => listener,
        Ok(None) => return fail(format!("another server listens on {}", endpoint.display())),
        Err(e) => return fail(format!("cannot listen on {}: {e}", endpoint.display())),
    };
    log::write(format!(
        "h7-server {} listening on {} (pid {})",
        env!("CARGO_PKG_VERSION"),
        endpoint.display(),
        std::process::id()
    ));
    let hub = Hub::new(core);
    let stop = Arc::new(Notify::new());
    loop {
        tokio::select! {
            accepted = listener.accept() => match accepted {
                Ok(stream) => {
                    tokio::spawn(conn::serve(stream, Arc::clone(&hub), Arc::clone(&stop)));
                }
                Err(e) => log::write(format!("accept failed: {e}")),
            },
            _ = stop.notified() => break,
        }
    }
    log::write("stopping");
    drop(listener);
    let _ = tokio::task::spawn_blocking(move || hub.shutdown()).await;
    listener::cleanup(&endpoint);
    ExitCode::SUCCESS
}

fn fail(text: String) -> ExitCode {
    log::write(&text);
    eprintln!("h7-server: {text}");
    ExitCode::FAILURE
}
