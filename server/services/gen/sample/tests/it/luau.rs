#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::{Arc, Mutex};

use h7_services_gen_sample::luau::{self, DecodeFn, LuauBridge};
use h7_services_gen_sample::{pb, rt};
use prost::Message;

#[derive(Default)]
struct Fake {
    calls: Mutex<Vec<(&'static str, Vec<u8>)>>,
    reply: Vec<u8>,
}

impl LuauBridge for Fake {
    fn call(
        &self,
        lua: &mlua::Lua,
        info: &'static rt::MethodInfo,
        request: Vec<u8>,
        decode: DecodeFn,
    ) -> mlua::Result<mlua::Value> {
        self.calls.lock().unwrap().push((info.method, request));
        Ok(decode(lua, &self.reply)?
            .into_iter()
            .next()
            .unwrap_or(mlua::Value::Nil))
    }

    fn stream(
        &self,
        lua: &mlua::Lua,
        info: &'static rt::MethodInfo,
        request: Vec<u8>,
        decode: DecodeFn,
    ) -> mlua::Result<mlua::Value> {
        self.call(lua, info, request, decode)
    }

    fn signal(
        &self,
        lua: &mlua::Lua,
        info: &'static rt::EventInfo,
        _decode: DecodeFn,
    ) -> mlua::Result<mlua::Value> {
        lua.create_string(info.event).map(mlua::Value::String)
    }
}

fn setup(reply: Vec<u8>) -> (mlua::Lua, Arc<Fake>) {
    let lua = mlua::Lua::new();
    let fake = Arc::new(Fake {
        reply,
        ..Default::default()
    });
    let table = luau::service_table(&lua, "Sample", fake.clone())
        .unwrap()
        .unwrap();
    lua.globals().set("Sample", table).unwrap();
    (lua, fake)
}

#[test]
fn luau_calls_get_and_reads_the_item() {
    let item = pb::sample::Item {
        id: "a".into(),
        phase: pb::sample::Phase::Running as i32,
        tags: vec!["x".into()],
        labels: [("k".to_string(), "v".to_string())].into(),
        ..Default::default()
    };
    let (lua, fake) = setup(pb::sample::GetReply { item: Some(item) }.encode_to_vec());
    let (id, phase, tag, label): (String, String, String, String) =
        lua.load(r#"local item = Sample:Get("a") return item.Id, item.Phase, item.Tags[1], item.Labels.k"#).eval().unwrap();
    assert_eq!(
        (id.as_str(), phase.as_str(), tag.as_str(), label.as_str()),
        ("a", "running", "x", "v")
    );
    let calls = fake.calls.lock().unwrap();
    assert_eq!(calls[0].0, "get");
    assert_eq!(
        pb::sample::GetRequest::decode(&calls[0].1[..]).unwrap().id,
        "a"
    );
}

#[test]
fn positional_arguments_fill_the_request() {
    let (lua, fake) = setup(Vec::new());
    lua.load(r#"Sample:Rename("a", "b")"#).exec().unwrap();
    let calls = fake.calls.lock().unwrap();
    let req = pb::sample::RenameRequest::decode(&calls[0].1[..]).unwrap();
    assert_eq!(
        (calls[0].0, req.id.as_str(), req.title.as_str()),
        ("rename", "a", "b")
    );
}

#[test]
fn bad_arguments_throw_coded_errors() {
    let (lua, _) = setup(Vec::new());
    let err = lua.load(r#"Sample:Get({})"#).exec().unwrap_err();
    assert!(err.to_string().contains("h7/bad_argument: id:"), "{err}");
}

#[test]
fn records_and_enums_convert_both_ways() {
    let lua = mlua::Lua::new();
    let v: mlua::Value = lua.load(r#"return { Id = "a", Phase = "done", Labels = { k = "v" }, Children = { { Id = "b" } } }"#).eval().unwrap();
    let item = luau::from_lua_sample_item(&lua, v, "item").unwrap();
    assert_eq!(item.id, "a");
    assert_eq!(item.phase, pb::sample::Phase::Done as i32);
    assert_eq!(item.labels.get("k").map(String::as_str), Some("v"));
    assert_eq!(item.children[0].id, "b");
    assert!(item.note.is_none() && item.blob.is_none());
    lua.globals()
        .set("back", luau::to_lua_sample_item(&lua, &item).unwrap())
        .unwrap();
    let phase: String = lua.load("return back.Phase").eval().unwrap();
    assert_eq!(phase, "done");
    let bad: mlua::Value = lua.load(r#"return { Phase = "nope" }"#).eval().unwrap();
    let err = luau::from_lua_sample_item(&lua, bad, "item").unwrap_err();
    assert!(
        err.to_string()
            .contains("`nope` is not one of idle, running, done"),
        "{err}"
    );
}

#[test]
fn events_give_their_fields_and_server_only_events_are_bound() {
    let (lua, _) = setup(Vec::new());
    let (renamed, rotated): (String, String) = lua
        .load("return Sample.Renamed, Sample.KeyRotated")
        .eval()
        .unwrap();
    assert_eq!(
        (renamed.as_str(), rotated.as_str()),
        ("renamed", "key_rotated")
    );
    let bytes = pb::sample::RenamedEvent {
        id: "a".into(),
        title: "b".into(),
    }
    .encode_to_vec();
    let values: Vec<String> = luau::decode_sample_renamed_event(&lua, &bytes)
        .unwrap()
        .into_iter()
        .map(|v| v.to_string().unwrap())
        .collect();
    assert_eq!(values, ["a", "b"]);
    assert!(
        luau::service_table(&lua, "Other", Arc::new(Fake::default()))
            .unwrap()
            .is_none()
    );
}
