#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::common;

use h7_services_gen::emit::rust_luau;
use h7_services_gen::fmt::format_rust;
use h7_services_gen::ir::Origin;

#[test]
fn bindings_cover_calls_events_and_messages() {
    let src = rust_luau::emit(&common::sample_ir());
    format_rust(&src).unwrap();
    assert!(src.contains("pub mod luau {\n"));
    assert!(src.contains("//! Luau v2 bindings (spec 12): the table `h7:GetService(name)` returns, over a [`LuauBridge`].\n"));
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
    assert!(src.contains("            note: { let v = t.raw_get::<mlua::Value>(\"Note\")?; if v.is_nil() { None } else { Some(string_arg(lua, v, \"Note\")?) } },\n"));
    assert!(src.contains("            children: { let v = t.raw_get::<mlua::Value>(\"Children\")?; list_arg(lua, v, \"Children\", |lua, x, what| from_lua_sample_item(lua, x, what))? },\n"));
    assert!(src.contains("                    id: { let v = args.next().unwrap_or(mlua::Value::Nil); if v.is_nil() { Default::default() } else { string_arg(lua, v, \"id\")? } },\n"));
}

#[test]
fn scalar_arguments_are_strict() {
    let src = rust_luau::emit(&common::sample_ir());
    // A non-boolean is a bad argument, never a silent `true`.
    assert!(src.contains("            mlua::Value::Boolean(b) => Ok(b),\n            other => Err(bad_argument(what, format!(\"expected a boolean, got {}\", other.type_name()))),\n"));
    assert!(src.contains("flag: { let v = t.raw_get::<mlua::Value>(\"Flag\")?; if v.is_nil() { Default::default() } else { bool_arg(v, \"Flag\")? } },\n"));
    // Strings are not coerced from numbers, numbers not from strings.
    assert!(src.contains("            mlua::Value::String(_) => arg(lua, v, what),\n            other => Err(bad_argument(what, format!(\"expected a string, got {}\", other.type_name()))),\n"));
    assert!(src.contains("            mlua::Value::Integer(_) | mlua::Value::Number(_) => arg(lua, v, what),\n            other => Err(bad_argument(what, format!(\"expected a number, got {}\", other.type_name()))),\n"));
    assert!(src.contains("number_arg::<i32>(lua, v, \"Small\")?"));
    assert!(src.contains("number_arg::<u64>(lua, v, \"Total\")?"));
    assert!(src.contains("number_arg::<f64>(lua, v, \"Ratio\")?"));
    assert!(src.contains("number_arg::<u64>(lua, v, \"At\")?"));
    assert!(src.contains("string_arg(lua, v, \"Owner\")?"));
    assert!(!src.contains("arg::<bool>"));
    assert!(!src.contains("arg::<String>"));
}

#[test]
fn enums_round_trip_unspecified() {
    let src = rust_luau::emit(&common::sample_ir());
    // 0 and unknown numbers read as "unspecified", and "unspecified" writes back as 0.
    assert!(src.contains("            _ => \"unspecified\",\n"));
    assert!(src.contains("        let s = string_arg(lua, v, what)?;\n        match s.as_str() {\n            \"unspecified\" => Ok(0),\n            \"idle\" => Ok(1),\n"));
    assert!(src.contains("is not one of idle, running, done"));
}

#[test]
fn lists_and_maps_are_checked() {
    let src = rust_luau::emit(&common::sample_ir());
    // A hole, or a map passed as a list, is a bad argument; elements name their index.
    assert!(
        src.contains("            out.push(each(lua, x?, &format!(\"{what}[{}]\", i + 1))?);\n")
    );
    assert!(src.contains("        if keys != out.len() {\n            return Err(bad_argument(what, \"expected a list: keys 1 to n with no holes\"));\n"));
    // Map keys must be strings.
    assert!(src.contains("                mlua::Value::String(_) => arg(lua, k, what)?,\n"));
    assert!(src.contains("expected a map with string keys, got a {} key"));
    assert!(!src.contains("pairs::<String, mlua::Value>"));
}

#[test]
fn calls_check_self_and_extra_arguments() {
    let src = rust_luau::emit(&common::sample_ir());
    assert!(!src.contains("let _self"));
    assert!(src.contains("                if !matches!(args.next(), Some(mlua::Value::Table(_))) {\n                    return Err(bad_argument(\"self\", \"call it with a colon: Sample:Get(..)\"));\n                }\n"));
    assert!(src.contains("                if args.any(|x| !x.is_nil()) {\n                    return Err(bad_argument(\"args\", \"expected at most 2 argument(s)\"));\n                }\n"));
    assert!(src.contains("\"expected at most 1 argument(s)\""));
}

#[test]
fn event_decode_failures_name_the_event() {
    let src = rust_luau::emit(&common::sample_ir());
    assert!(src.contains("h7/internal: the event does not decode"));
    assert!(src.contains("        let m = <pb::sample::RenamedEvent as prost::Message>::decode(bytes).map_err(bad_event)?;\n"));
    assert!(src.contains("        let m = <pb::sample::GetReply as prost::Message>::decode(bytes).map_err(bad_reply)?;\n"));
    assert!(src.contains("        t.set_readonly(true);\n"));
}

/// `log_body_to_lua` decodes a logged event's body by its log kind, for
/// `Threads.Events` (plugin API v3 8.5); an event that is not logged has no arm.
#[test]
fn log_bodies_decode_by_kind() {
    let src = rust_luau::emit(&common::sample_ir());
    assert!(src.contains("    pub fn log_body_to_lua(lua: &mlua::Lua, kind: &str, bytes: &[u8]) -> mlua::Result<Option<mlua::Value>> {\n"));
    assert!(src.contains("            \"sample.renamed\" => {\n                let m = <pb::sample::RenamedEvent as prost::Message>::decode(bytes).map_err(bad_event)?;\n                to_lua_sample_renamed_event(lua, &m).map(Some)\n            }\n"));
    assert!(!src.contains("\"sample.key_rotated\" =>"));
    assert!(src.contains("            _ => Ok(None),\n"));
}

#[test]
fn secret_events_are_dropped() {
    // Validation refuses this schema; the emitter's own filter is the second guard.
    let mut ir = common::sample_ir();
    let sample = ir.services.iter_mut().find(|s| s.key == "sample").unwrap();
    let m = sample
        .messages
        .iter_mut()
        .find(|m| m.origin == Origin::Event && m.name == "KeyRotatedEvent")
        .unwrap();
    m.fields[0].secret = true;
    let src = rust_luau::emit(&ir);
    assert!(!src.contains("\"KeyRotated\""));
    assert!(!src.contains("decode_sample_key_rotated_event"));
    assert!(src.contains("        t.raw_set(\"Renamed\", bridge.signal(lua, &registry::SAMPLE_EVENT_RENAMED, decode_sample_renamed_event)?)?;\n"));

    // A service whose only events carry secrets, and which has no calls, gets no table.
    let sample = ir.services.iter_mut().find(|s| s.key == "sample").unwrap();
    sample.calls.clear();
    sample.events.retain(|e| e.name == "key_rotated");
    let src = rust_luau::emit(&ir);
    assert!(!src.contains("pub fn sample_table("));
    assert!(!src.contains("\"Sample\" =>"));
}

/// A service gets a Luau table when it has a call or an event (the same rule
/// as the `.d.luau` overloads); a service with only types gets none.
#[test]
fn luau_tables_exist_for_calls_or_events() {
    let call = "[calls.get]\ndoc = \"Gets.\"\nargs = { id = { n = 1, type = \"string\" } }\n";
    let event = "[events.changed]\ndoc = \"Changed.\"\nvisibility = \"server-only\"\nfields = { id = { n = 1, type = \"string\" } }\n";
    let only_types =
        "[types.Blob]\ndoc = \"Bytes.\"\nfields = { hash = { n = 1, type = \"bytes\" } }\n";
    let cases = [
        ("Alpha", "alpha", call, true),
        ("Gamma", "gamma", event, true),
        ("Delta", "delta", only_types, false),
    ];
    let files: Vec<_> = cases
        .iter()
        .map(|(name, key, body, _)| {
            (
                format!("{key}.toml"),
                format!("{}{body}", common::service_head(name, key)),
            )
        })
        .collect();
    let src = rust_luau::emit(&common::valid_ir(&files));
    for (name, key, _, table) in cases {
        assert_eq!(
            src.contains(&format!(
                "\"{name}\" => {key}_table(lua, bridge).map(Some),"
            )),
            table,
            "{name}"
        );
        assert_eq!(src.contains(&format!("fn {key}_table(")), table, "{name}");
    }
}
