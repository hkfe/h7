//! The commands the page may call (build.rs and capabilities/main.json
//! list them too). What it may send with them is `wire::gate`'s.

use std::ops::RangeInclusive;
use std::sync::Arc;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use serde::Serialize;
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{State, WebviewWindow};

use crate::account;
use crate::app::{Smoke, VERSION, say};
use crate::dialogs::Asker;
use crate::drafts::{Draft, Drafts};
use crate::error::OpenError;
use crate::files::Listed;
use crate::folders::Folders;
use crate::sign_in::SignIn;
use crate::wire::{self, relay::Relay};

#[derive(Serialize)]
pub struct AppInfo {
    version: &'static str,
    smoke: bool,
}

#[tauri::command]
pub fn app_info(smoke: State<'_, Smoke>) -> AppInfo {
    AppInfo {
        version: VERSION,
        smoke: smoke.0,
    }
}

/// The page's end of a link: each envelope from the server, whole,
/// in base64, then `closed` once.
struct WirePage {
    channel: Channel<InvokeResponseBody>,
}

impl wire::relay::Page for WirePage {
    fn frame(&self, envelope: &[u8]) -> bool {
        let json = serde_json::json!({ "type": "frame", "data": STANDARD.encode(envelope) });
        self.channel
            .send(InvokeResponseBody::Json(json.to_string()))
            .is_ok()
    }

    fn closed(&self, error: Option<String>) {
        let json = serde_json::json!({ "type": "closed", "error": error });
        let _ = self
            .channel
            .send(InvokeResponseBody::Json(json.to_string()));
    }
}

/// Connects to h7-server; with `start`, starts it when none
/// listens. The page then says the handshake through `wire_send` and
/// `wire_sign`.
#[tauri::command]
pub async fn wire_open(
    relay: State<'_, Arc<Relay>>,
    start: bool,
    on_message: Channel<InvokeResponseBody>,
) -> Result<wire::Opened, OpenError> {
    let page = WirePage {
        channel: on_message,
    };
    wire::open(relay.inner(), start, page).await
}

/// One envelope of the page's, in base64, checked before it goes.
// Not async: Tauri runs such a command where it arrives, one after the
// other, which keeps the order of the page's calls.
#[tauri::command]
pub fn wire_send(relay: State<'_, Arc<Relay>>, link: u32, data: String) {
    match STANDARD.decode(data) {
        Ok(bytes) => relay.send(link, bytes),
        // Not an envelope at all: the link goes, as for a bad one.
        Err(_) => relay.send(link, Vec::new()),
    }
}

/// The client key's signature of the link's own handshake transcript.
#[tauri::command]
pub fn wire_sign(
    relay: State<'_, Arc<Relay>>,
    link: u32,
    msg: String,
) -> Result<String, OpenError> {
    let msg = STANDARD
        .decode(msg)
        .map_err(|_| OpenError::failed("not base64"))?;
    let signature = relay.sign(link, &msg).map_err(OpenError::failed)?;
    Ok(STANDARD.encode(signature))
}

/// Ends the connection, never the server. The channel says nothing more.
#[tauri::command]
pub fn wire_close(relay: State<'_, Arc<Relay>>, link: u32) {
    relay.close(link);
}

/// The system's folder picker; null when cancelled. The files of the folder
/// may be listed from then on.
#[tauri::command]
pub async fn pick_folder(folders: State<'_, Arc<Folders>>) -> Result<Option<String>, OpenError> {
    folders.pick().await.map_err(OpenError::failed)
}

/// The names of the files below a folder the user picked, for `@`: never
/// their contents.
#[tauri::command]
pub async fn list_files(
    folders: State<'_, Arc<Folders>>,
    folder: String,
) -> Result<Listed, OpenError> {
    folders.files(folder).await.map_err(OpenError::failed)
}

/// What was written and not sent when the last window closed.
#[tauri::command]
pub async fn drafts_load(drafts: State<'_, Arc<Drafts>>) -> Result<Vec<Draft>, OpenError> {
    let drafts = drafts.inner().clone();
    on_disk(move || drafts.load()).await
}

/// Keeps a draft in place of what it was; without a text, it goes.
#[tauri::command]
pub async fn drafts_keep(
    drafts: State<'_, Arc<Drafts>>,
    name: String,
    text: Option<String>,
) -> Result<(), OpenError> {
    let drafts = drafts.inner().clone();
    on_disk(move || drafts.keep(&name, text.as_deref())).await
}

async fn on_disk<T: Send + 'static>(
    act: impl FnOnce() -> std::io::Result<T> + Send + 'static,
) -> Result<T, OpenError> {
    let done = tauri::async_runtime::spawn_blocking(act).await;
    done.map_err(|e| OpenError::failed(e.to_string()))?
        .map_err(|e| OpenError::failed(e.to_string()))
}

/// Opens a web or mail address in the user's browser or mail app.
#[tauri::command]
pub async fn open_link(asker: State<'_, Asker>, url: String) -> Result<(), OpenError> {
    let asker = asker.inner().clone();
    // The system may take its time to start the program.
    let opened =
        tauri::async_runtime::spawn_blocking(move || asker.dialogs().open_link(&url)).await;
    opened
        .unwrap_or_else(|e| Err(e.to_string()))
        .map_err(OpenError::failed)
}

/// The sizes the page may ask for, in percent. At the largest, the smallest
/// window still has room for a thread; at the smallest, a card can be read.
const SIZES: RangeInclusive<u32> = 80..=200;

/// `percent` as the window takes it, if the page may ask for it.
fn factor(percent: u32) -> Result<f64, OpenError> {
    if !SIZES.contains(&percent) {
        return Err(OpenError::failed("not a size the app has"));
    }
    Ok(f64::from(percent) / 100.0)
}

/// Shows the page larger or smaller, for whoever needs larger text.
#[tauri::command]
pub fn zoom(window: WebviewWindow, percent: u32) -> Result<(), OpenError> {
    (window.set_zoom(factor(percent)?)).map_err(|e| OpenError::failed(e.to_string()))
}

/// `/quit`: closes the window as its own button does. The server runs on.
#[tauri::command]
pub fn close_window(window: WebviewWindow) -> Result<(), OpenError> {
    window.close().map_err(|e| OpenError::failed(e.to_string()))
}

/// The user's first name, for the sidebar; "" when it is not known. It is
/// neither logged nor sent on.
#[tauri::command]
pub async fn account_name() -> String {
    // The system may ask a directory server for it.
    (tauri::async_runtime::spawn_blocking(account::first_name).await).unwrap_or_default()
}

/// Asks, then opens a terminal window where the user adds an account of
/// `provider`. False if they said no.
#[tauri::command]
pub async fn add_account(sign_in: State<'_, SignIn>, provider: String) -> Result<bool, OpenError> {
    sign_in.add(&provider).await.map_err(OpenError::failed)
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
    fn the_page_gets_only_the_sizes_the_app_has() {
        for (percent, size) in [(80, 0.8), (100, 1.0), (200, 2.0)] {
            assert_eq!(factor(percent), Ok(size));
        }
        for percent in [0, 79, 201, u32::MAX] {
            assert!(factor(percent).is_err(), "{percent}");
        }
    }
}
