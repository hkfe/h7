//! The commands the page may call (build.rs and capabilities/main.json
//! list them too), and the requests it may send with them.

use std::sync::{Arc, Mutex, PoisonError};

use serde::Serialize;
use tauri::State;
use tauri::ipc::{Channel, InvokeResponseBody};
use tokio::sync::oneshot;

use crate::address::Address;
use crate::app::{Smoke, VERSION, say};
use crate::bridge::{self, CAUGHT_UP, Declared, HelloOk, Links, Page};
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
    channel: Channel<InvokeResponseBody>,
    /// Told when the page answers the last `caught_up`.
    tell: Mutex<Option<oneshot::Sender<()>>>,
}

impl WebPage {
    fn tell(&self, next: Option<oneshot::Sender<()>>) -> Option<oneshot::Sender<()>> {
        std::mem::replace(
            &mut *self.tell.lock().unwrap_or_else(PoisonError::into_inner),
            next,
        )
    }
}

impl Page for WebPage {
    fn send(&self, json: String) -> bool {
        self.channel.send(InvokeResponseBody::Json(json)).is_ok()
    }

    // Asked on the channel, which keeps its order: the page itself fetches
    // a large message, so only its own answer says it has taken it.
    fn caught_up(&self) -> oneshot::Receiver<()> {
        let (tell, told) = oneshot::channel();
        self.tell(Some(tell));
        if !self.send(CAUGHT_UP.into()) {
            self.tell(None);
        }
        told
    }

    fn has_caught_up(&self) {
        if let Some(tell) = self.tell(None) {
            let _ = tell.send(());
        }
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
    links: State<'_, Arc<Links>>,
    start: bool,
    declared: Declared,
    on_message: Channel<InvokeResponseBody>,
) -> Result<Opened, OpenError> {
    let page_load = links.page_load();
    let address =
        Address::find().map_err(|e| OpenError::failed(format!("cannot use the H7 home: {e}")))?;
    let client = if start {
        let server = || {
            let path = start::server_path(&address.home)?;
            Ok(start::command(&path, &address.home))
        };
        start::connect_or_start(&address, server, start::START_TIMEOUT).await?
    } else {
        start::connect(&address).await?
    };
    let again = || start::connect(&address);
    let (client, hello) = bridge::hello(client, &address, declared, again).await?;
    let page = WebPage {
        channel: on_message,
        tell: Mutex::new(None),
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

/// The page's answer to `caught_up`: it has taken every message before it.
#[tauri::command]
pub fn link_caught_up(links: State<'_, Arc<Links>>, link: u32) {
    links.caught_up(link);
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
