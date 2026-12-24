// No console window beside the app on Windows.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use serde_json::Value;
use tauri::ipc::Channel;

#[tauri::command]
fn app_info() -> Value {
    Value::Null
}
#[tauri::command]
fn link_open(_on: Channel<Value>) -> Result<Value, String> {
    Err("not built yet".into())
}
#[tauri::command]
fn link_send() {}
#[tauri::command]
fn link_close() {}
#[tauri::command]
fn smoke_done() {}

fn main() {
    let run = tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![app_info, link_open, link_send, link_close, smoke_done])
        .run(tauri::generate_context!());
    if let Err(e) = run {
        eprintln!("h7-desktop: {e}");
        std::process::exit(1);
    }
}
