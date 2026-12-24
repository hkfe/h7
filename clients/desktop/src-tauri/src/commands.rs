//! The commands the page may call (build.rs and capabilities/main.json
//! list them too), and the requests it may send with them.

use std::sync::{Arc, Mutex};

use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{State, WebviewWindow};
use tokio::sync::oneshot;

use crate::address::Address;
use crate::app::{Smoke, VERSION, say};
use crate::bridge::{self, Declared, HelloOk, Links, Page};
use crate::error::OpenError;
use crate::start;

/// The request types the page may send: what it sends and no more, so a
/// page gone wrong cannot stop the server, watch other clients or answer
/// an approval. Each is reviewed: add one with its reason, and never
/// `server.*` or `debug.*`.
pub const ALLOWED: &[&str] = &[
    // The sessions list, first read; `sessions_changed` keeps it.
    "sessions.list",
    // A fresh mount after a patch the page missed or could not apply.
    "view.resync",
];

/// What the page may send under `--smoke`: also what it takes to have the
/// status plugin draw something, a thread whose model is known.
pub const SMOKE_ALLOWED: &[&str] = &[
    "sessions.list",
    "view.resync",
    "session.open",
    "session.set_model",
];

#[derive(Serialize)]
pub struct AppInfo {
    version: &'static str,
    smoke: bool,
}

#[derive(Serialize)]
pub struct Opened {
    link: u32,
    hello: HelloOk,
}

/// The page a link's messages go to: the channel it opened the link with.
struct WebPage {
    window: WebviewWindow,
    channel: Channel<InvokeResponseBody>,
}

impl Page for WebPage {
    fn send(&self, json: String) -> bool {
        self.channel.send(InvokeResponseBody::Json(json)).is_ok()
    }

    // The page runs scripts in the order they were sent, so once it has
    // run this one it has taken every message before it.
    fn caught_up(&self) -> oneshot::Receiver<()> {
        let (tell, told) = oneshot::channel();
        let tell = Mutex::new(Some(tell));
        let _ = self.window.eval_with_callback("0", move |_| {
            if let Some(tell) = tell.lock().ok().and_then(|mut t| t.take()) {
                let _ = tell.send(());
            }
        });
        told
    }
}

#[tauri::command]
pub fn app_info(smoke: State<'_, Smoke>) -> AppInfo {
    AppInfo {
        version: VERSION,
        smoke: smoke.0,
    }
}

/// Connects and says hello; with `start`, starts h7-server when none
/// listens.
#[tauri::command]
pub async fn link_open(
    window: WebviewWindow,
    links: State<'_, Arc<Links>>,
    start: bool,
    declared: Declared,
    on_message: Channel<InvokeResponseBody>,
) -> Result<Opened, OpenError> {
    let page_load = links.page_load();
    let address =
        Address::find().map_err(|e| OpenError::failed(format!("cannot use the H7 home: {e}")))?;
    let mut client = if start {
        let server = || {
            let path = start::server_path(&address.home)?;
            Ok(start::command(&path, &address.home))
        };
        start::connect_or_start(&address, server, start::START_TIMEOUT).await?
    } else {
        start::connect(&address).await?
    };
    let hello = bridge::hello(&mut client, &address, declared).await?;
    let page = WebPage {
        window,
        channel: on_message,
    };
    let link = links
        .add(page_load, client, page)
        .ok_or_else(|| OpenError::failed("the page that asked for the link is gone"))?;
    Ok(Opened { link, hello })
}

// Not async: Tauri runs such a command where it arrives, one after the
// other, which keeps the order of the page's calls.
#[tauri::command]
pub fn link_send(links: State<'_, Arc<Links>>, smoke: State<'_, Smoke>, link: u32, line: String) {
    let allowed = if smoke.0 { SMOKE_ALLOWED } else { ALLOWED };
    links.send(link, &line, allowed);
}

/// Ends the connection, never the server. The channel says nothing more.
#[tauri::command]
pub fn link_close(links: State<'_, Arc<Links>>, link: u32) {
    links.close(link);
}

/// The page's report under `--smoke`; does nothing otherwise.
#[tauri::command]
pub fn smoke_done(smoke: State<'_, Smoke>, ok: bool, detail: String) {
    if smoke.0 {
        say(&detail);
        std::process::exit(if ok { 0 } else { 1 });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_page_may_not_stop_the_server_nor_debug_it() {
        for kind in ALLOWED.iter().chain(SMOKE_ALLOWED) {
            assert!(!kind.starts_with("server."), "{kind}");
            assert!(!kind.starts_with("debug."), "{kind}");
            assert_ne!(*kind, "hello");
        }
    }

    #[test]
    fn only_the_smoke_run_may_open_a_thread() {
        assert!(ALLOWED.iter().all(|kind| SMOKE_ALLOWED.contains(kind)));
        assert!(!ALLOWED.iter().any(|kind| kind.starts_with("session.")));
    }
}
