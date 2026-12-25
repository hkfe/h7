#![allow(clippy::unwrap_used, clippy::expect_used)]

mod common;

use h7_services_gen::emit::rust_luau;
use h7_services_gen::fmt::format_rust;

#[test]
fn luau_matches_golden() {
    let src = rust_luau::emit(&common::sample_ir());
    common::golden("golden/rust-parts/luau.rs", &format_rust(&src).unwrap());
}

#[test]
fn bindings_cover_calls_events_and_messages() {
    let src = rust_luau::emit(&common::sample_ir());
    assert!(src.contains("    pub trait LuauBridge: Send + Sync + 'static {\n"));
    assert!(src.contains("    pub fn sample_table(lua: &mlua::Lua, bridge: Arc<dyn LuauBridge>) -> mlua::Result<mlua::Table> {\n"));
    assert!(src.contains("            t.raw_set(\"Get\", f)?;\n"));
    assert!(src.contains("                bridge.call(lua, &registry::SAMPLE_GET, prost::Message::encode_to_vec(&req), decode_sample_get_reply)\n"));
    assert!(src.contains("                bridge.stream(lua, &registry::SAMPLE_WATCH, prost::Message::encode_to_vec(&req), decode_sample_watch_reply)\n"));
    assert!(src.contains("        t.raw_set(\"Renamed\", bridge.signal(lua, &registry::SAMPLE_EVENT_RENAMED, decode_sample_renamed_event)?)?;\n"));
    assert!(src.contains("        t.raw_set(\"KeyRotated\", bridge.signal(lua, &registry::SAMPLE_EVENT_KEY_ROTATED, decode_sample_key_rotated_event)?)?;\n"));
    assert!(src.contains("h7/internal: the reply does not decode"));
    assert!(!src.contains("h7/bad_request: the reply"));
    assert!(src.contains("    pub fn enum_str_sample_phase(v: i32) -> &'static str {\n"));
    assert!(src.contains("            \"Sample\" => sample_table(lua, bridge).map(Some),\n"));
    assert!(!src.contains("\"Other\" =>"));
    assert!(src.contains("    pub fn to_lua_other_blob(lua: &mlua::Lua, m: &pb::other::Blob) -> mlua::Result<mlua::Value> {\n"));
    assert!(src.contains("        t.raw_set(\"Note\", match &m.note { Some(x) => (x).as_str().into_lua(lua)?, None => mlua::Value::Nil })?;\n"));
    assert!(src.contains("            note: { let v = t.raw_get::<mlua::Value>(\"Note\")?; if v.is_nil() { None } else { Some(arg::<String>(lua, v, \"Note\")?) } },\n"));
    assert!(src.contains("            children: { let v = t.raw_get::<mlua::Value>(\"Children\")?; list_arg(lua, v, \"Children\", |lua, x, what| from_lua_sample_item(lua, x, what))? },\n"));
    assert!(src.contains("                    id: { let v = args.next().unwrap_or(mlua::Value::Nil); if v.is_nil() { Default::default() } else { arg::<String>(lua, v, \"id\")? } },\n"));
}
