//! Lists the commands the page may call: each needs its permission in
//! capabilities/main.json, and nothing else of Tauri is open to the page.

fn main() {
    let commands = tauri_build::AppManifest::new().commands(&[
        "app_info",
        "link_open",
        "link_send",
        "link_close",
        "link_caught_up",
        "wire_open",
        "wire_send",
        "wire_sign",
        "wire_close",
        "pick_folder",
        "list_files",
        "drafts_load",
        "drafts_keep",
        "open_link",
        "zoom",
        "account_name",
        "smoke_done",
    ]);
    if let Err(e) = tauri_build::try_build(tauri_build::Attributes::new().app_manifest(commands)) {
        eprintln!("tauri-build: {e:#}");
        std::process::exit(1);
    }
}
