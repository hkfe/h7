#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_plugins_runtime::types::{CORE_D_LUAU, GLOBAL_D_LUAU};

#[test]
fn core_declares_stream_and_the_error_next_step() {
    assert!(CORE_D_LUAU.contains("export type Stream<T>"));
    assert!(CORE_D_LUAU.contains("next: string?"));
}

#[test]
fn global_has_every_generated_get_service_overload() {
    let schema = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../services/schema");
    let ir = h7_services_gen::build::load_checked(&schema, &schema.join("fields.lock")).unwrap();
    let files = h7_services_gen::emit::dluau::emit(&ir);
    let global = files
        .iter()
        .find(|f| f.path == "luau/Global.d.luau")
        .unwrap();
    let missing: Vec<&str> = global
        .contents
        .lines()
        .map(str::trim)
        .filter(|l| l.starts_with("function GetService(") && !l.contains("\"Plugin\""))
        .filter(|l| !GLOBAL_D_LUAU.contains(*l))
        .collect();
    assert!(
        missing.is_empty(),
        "copy these into server/plugins/runtime/types/Global.d.luau:\n{}",
        missing.join("\n")
    );
}
