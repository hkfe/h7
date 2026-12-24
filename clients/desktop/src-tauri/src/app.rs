//! The app itself: one window and the commands its page may call. A second
//! launch is a second client of the same server, as a second TUI is.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use tauri::webview::PageLoadEvent;
use tauri::{Manager, WindowEvent};

use crate::bridge::Links;
use crate::commands;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long `--smoke` waits for the page to say it works.
const SMOKE_LIMIT: Duration = Duration::from_secs(60);

/// Whether this run is a smoke test: the page checks itself and reports
/// with `smoke_done`.
pub struct Smoke(pub bool);

/// Prints a line. Unlike `println!` it does not panic when nobody reads
/// it: a Windows release build has no console.
pub fn say(line: &str) {
    let mut out = std::io::stdout();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

pub fn run(smoke: bool) -> tauri::Result<()> {
    if smoke {
        std::thread::Builder::new()
            .name("smoke limit".into())
            .spawn(|| {
                std::thread::sleep(SMOKE_LIMIT);
                say("smoke: the page did not report in time");
                std::process::exit(1);
            })?;
    }
    tauri::Builder::default()
        .manage(Smoke(smoke))
        .manage(Arc::new(Links::default()))
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::link_open,
            commands::link_send,
            commands::link_close,
            commands::smoke_done,
        ])
        // A page that loads again knows nothing of the links it had.
        .on_page_load(|webview, load| {
            if load.event() == PageLoadEvent::Started {
                webview.state::<Arc<Links>>().close_all();
            }
        })
        // Only the connections end: the server and its threads go on.
        .on_window_event(|window, event| {
            if let WindowEvent::Destroyed = event {
                window.state::<Arc<Links>>().close_all();
            }
        })
        .run(tauri::generate_context!())
}
