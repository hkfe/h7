// No console window beside the app on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use h7_desktop::app;

fn main() {
    let args: Vec<_> = std::env::args_os().skip(1).collect();
    if args.iter().any(|a| a == "--version") {
        app::say(&format!("h7-desktop {}", app::VERSION));
        return;
    }
    // Anything else is ignored: a desktop passes arguments of its own.
    if let Err(e) = app::run(args.iter().any(|a| a == "--smoke")) {
        eprintln!("h7-desktop: {e}");
        std::process::exit(1);
    }
}
