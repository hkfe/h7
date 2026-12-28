//! The app itself: one window and the commands its page may call. A second
//! launch is a second client of the same server, as a second TUI is.

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use h7_protocol::transport;
use tauri::utils::config::BackgroundThrottlingPolicy;
use tauri::webview::PageLoadEvent;
use tauri::{Manager, RunEvent, Url, WindowEvent, Wry};

use crate::bridge::Links;
use crate::commands;
use crate::dialogs::{Dialogs, Nobody, System};
use crate::drafts::Drafts;
use crate::wire::relay::Relay;

pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// How long `--smoke` waits for the page to say it works.
const SMOKE_LIMIT: Duration = Duration::from_secs(60);

/// Where the page's smoke run opens its thread (`SMOKE_FOLDER` in the
/// page's state/app.ts).
const SMOKE_FOLDER: &str = "/";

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

/// Where Tauri serves the page: WebView2 has no schemes of an app's own.
fn served(windows: bool, https: bool) -> &'static str {
    match (windows, https) {
        (false, _) => "tauri://localhost",
        (true, false) => "http://tauri.localhost",
        (true, true) => "https://tauri.localhost",
    }
}

/// Whether `url` is the app's own page: at `served`, or in a dev build
/// (`dev`) on the page's dev server. The window goes nowhere else, whatever
/// the page or a link in it says.
fn own_page(url: &Url, served: &str, dev: Option<&Url>) -> bool {
    // An address with a scheme of its own has no origin to compare.
    let place = |url: &Url| {
        let port = url.port_or_known_default();
        (
            url.scheme().to_owned(),
            url.host_str().map(str::to_owned),
            port,
        )
    };
    let mut own = Url::parse(served).ok().into_iter().chain(dev.cloned());
    own.any(|own| place(&own) == place(url))
}

pub fn run(smoke: bool) -> tauri::Result<()> {
    if smoke {
        std::thread::Builder::new()
            .name("smoke limit".into())
            .spawn(|| {
                std::thread::sleep(SMOKE_LIMIT);
                say("smoke: the page did not report in time");
                if tauri::is_dev() {
                    say("this is a dev build, with no page of its own: npm run build -- --debug");
                }
                std::process::exit(1);
            })?;
    }
    let mut context = tauri::generate_context!();
    if smoke {
        // macOS suspends the page of a window that others cover, and with
        // it the check.
        for window in &mut context.config_mut().app.windows {
            window.background_throttling = Some(BackgroundThrottlingPolicy::Disabled);
        }
    }
    let dev = (context.config().build.dev_url.clone()).filter(|_| tauri::is_dev());
    let https = (context.config().app.windows.iter()).any(|window| window.use_https_scheme);
    let served = served(cfg!(windows), https);
    // A new window is refused in tauri.conf.json (`onNewWindow`).
    let stay = tauri::plugin::Builder::<Wry>::new("stay")
        .on_navigation(move |_, url| own_page(url, served, dev.as_ref()))
        .build();
    let app = tauri::Builder::default()
        .plugin(stay)
        .manage(Smoke(smoke))
        .invoke_handler(tauri::generate_handler![
            commands::app_info,
            commands::link_open,
            commands::link_send,
            commands::link_close,
            commands::link_caught_up,
            commands::wire_open,
            commands::wire_send,
            commands::wire_sign,
            commands::wire_close,
            commands::pick_folder,
            commands::list_files,
            commands::drafts_load,
            commands::drafts_keep,
            commands::open_link,
            commands::zoom,
            commands::account_name,
            commands::smoke_done,
        ])
        // A page that loads again knows nothing of the links it had.
        .on_page_load(|webview, load| {
            if load.event() == PageLoadEvent::Started {
                webview.state::<Arc<Links>>().close_all();
                webview.state::<Arc<Relay>>().close_all();
            }
        })
        // Only the connections end: the server and its threads go on.
        .on_window_event(|window, event| {
            if let WindowEvent::Destroyed = event {
                window.state::<Arc<Links>>().close_all();
                window.state::<Arc<Relay>>().close_all();
            }
        })
        .build(context)?;
    // Here and not in `setup`, which runs after the window's page has begun
    // to load: its first call must find them.
    let dialogs: Arc<dyn Dialogs> = match smoke {
        true => Arc::new(Nobody),
        false => Arc::new(System::new(app.handle().clone())),
    };
    let links = Links::new(dialogs);
    if smoke {
        // Nobody is there to pick the folder of the smoke run's thread.
        links.picked().add(SMOKE_FOLDER.into());
    }
    // The 0.6 links show the same dialogs, one at a time with the 0.5 ones.
    app.manage(Arc::new(Relay::new(links.asker())));
    app.manage(Arc::new(links));
    app.manage(Arc::new(match smoke {
        true => Drafts::default(),
        false => Drafts::new(transport::resolve_home()),
    }));
    app.run(move |app, event| {
        // The app is opened again: from the Dock, or by a click on one of
        // its notifications. Its window may be minimised.
        #[cfg(target_os = "macos")]
        if let RunEvent::Reopen { .. } = event
            && let Some(window) = app.get_webview_window("main")
        {
            let _ = window.unminimize();
            let _ = window.set_focus();
        }
        #[cfg(not(target_os = "macos"))]
        let _ = app;
        // Only the page's report passes a smoke run (`smoke_done`).
        if smoke && matches!(event, RunEvent::Exit) {
            say("smoke: the app was closed before the page reported");
            std::process::exit(1);
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn the_window_stays_on_the_app_s_own_page() {
        let dev = Url::parse("http://127.0.0.1:5177").unwrap();
        let goes = |url: &str, windows, dev| {
            own_page(&Url::parse(url).unwrap(), served(windows, false), dev)
        };
        for (url, mac, windows, in_dev) in [
            ("tauri://localhost", true, false, false),
            ("tauri://localhost/index.html?a=1#b", true, false, false),
            ("http://tauri.localhost/", false, true, false),
            // Not Tauri there, but whatever listens on this machine.
            ("https://tauri.localhost/index.html", false, false, false),
            ("http://127.0.0.1:5177/", false, false, true),
            ("http://127.0.0.1:5178/", false, false, false),
            ("https://127.0.0.1:5177/", false, false, false),
            ("http://localhost:5177/", false, false, false),
            ("http://tauri.localhost:8080/", false, false, false),
            ("https://tauri.localhost.evil.example/", false, false, false),
            ("https://tauri.localhost@evil.example/", false, false, false),
            ("tauri://evil.example/", false, false, false),
            ("https://example.com/", false, false, false),
            ("file:///etc/passwd", false, false, false),
            ("data:text/html,hi", false, false, false),
            ("about:blank", false, false, false),
        ] {
            assert_eq!(goes(url, false, None), mac, "{url}");
            assert_eq!(goes(url, true, None), windows, "{url} on Windows");
            assert_eq!(goes(url, false, Some(&dev)), mac || in_dev, "{url} in dev");
        }
        let https = Url::parse("https://tauri.localhost/").unwrap();
        assert!(own_page(&https, served(true, true), None));
    }

    #[test]
    fn no_window_of_the_app_opens_another() {
        let config = include_str!("../tauri.conf.json");
        let config: serde_json::Value = serde_json::from_str(config).unwrap();
        for window in config["app"]["windows"].as_array().unwrap() {
            assert_eq!(window["onNewWindow"]["action"], "deny");
        }
    }
}
