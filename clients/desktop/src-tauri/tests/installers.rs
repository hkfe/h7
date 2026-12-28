//! What the installer configs may ask tauri for, given what the app does.

use serde_json::Value;

/// An AppImage puts its own folders into LD_LIBRARY_PATH, and leaves an empty
/// part there: the loader takes that for the current folder. claude runs in
/// the thread's folder, so a library in a cloned project would run as code.
/// No AppImage, then, until start.rs keeps all that from the server.
#[test]
fn no_appimage_while_its_environment_reaches_the_server() {
    let config: Value = serde_json::from_str(include_str!("../tauri.linux.conf.json")).unwrap();
    let targets = config["bundle"]["targets"].as_array().unwrap();
    let cleaned = include_str!("../src/start.rs").contains("leave_appimage(&mut command)");
    assert!(targets.contains(&"deb".into()));
    assert!(
        cleaned || !targets.contains(&"appimage".into()),
        "start.rs hands the AppImage's environment on"
    );
}
