//! Luau v2 bindings (spec 12): for each service, the table `h7:GetService`
//! returns. Arguments are converted from Luau to the prost request, encoded,
//! and handed to the plugin runtime's `LuauBridge`; replies and events are
//! decoded back into Luau values.

use std::fmt::Write as _;

use heck::{ToSnakeCase, ToUpperCamelCase};

use crate::emit::{event_static, log_kind, method_static, rust_ident};
use crate::ir::{Enum, Event, Ir, IrField, Message, Service};
use crate::types::{Scalar, TypeRef};

const PRELUDE: &str = r#"
#[allow(dead_code, unused_imports, unused_variables, unused_mut, clippy::all)]
pub mod luau {
    //! Luau v2 bindings (spec 12): the table `h7:GetService(name)` returns, over a [`LuauBridge`].
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use mlua::{FromLua, IntoLua};

    use super::{pb, registry, rt};

    /// Turns reply or event bytes into the values Luau sees.
    pub type DecodeFn = fn(&mlua::Lua, &[u8]) -> mlua::Result<mlua::MultiValue>;

    /// What the plugin runtime gives the bindings (Plan 10 implements it). It frames
    /// what it sends as `h7.svc.common` payloads: `Call { method: info.method, args: request }`
    /// for `call` and `stream`, unwrapping `Reply` and `StreamClose` before `decode`.
    ///
    /// Every service table function holds an `Arc` of the bridge inside the Lua
    /// registry, so the bridge must not hold a strong `mlua::Lua` (use `mlua::WeakLua`),
    /// or the VM never drops.
    pub trait LuauBridge: Send + Sync + 'static {
        /// Sends a call and returns the `Future` the plugin awaits; `decode` reads the reply.
        fn call(&self, lua: &mlua::Lua, info: &'static rt::MethodInfo, request: Vec<u8>, decode: DecodeFn) -> mlua::Result<mlua::Value>;
        /// Opens a stream call and returns its `Stream`.
        fn stream(&self, lua: &mlua::Lua, info: &'static rt::MethodInfo, request: Vec<u8>, decode: DecodeFn) -> mlua::Result<mlua::Value>;
        /// The `Signal` for an event.
        fn signal(&self, lua: &mlua::Lua, info: &'static rt::EventInfo, decode: DecodeFn) -> mlua::Result<mlua::Value>;
    }

    /// A thrown `h7/bad_argument`.
    pub fn bad_argument(what: &str, why: impl std::fmt::Display) -> mlua::Error {
        mlua::Error::runtime(format!("h7/bad_argument: {what}: {why}"))
    }

    /// A reply that does not decode: the server's fault, so `h7/internal`.
    pub fn bad_reply(why: impl std::fmt::Display) -> mlua::Error {
        mlua::Error::runtime(format!("h7/internal: the reply does not decode: {why}"))
    }

    /// An event that does not decode: the server's fault, so `h7/internal`.
    pub fn bad_event(why: impl std::fmt::Display) -> mlua::Error {
        mlua::Error::runtime(format!("h7/internal: the event does not decode: {why}"))
    }

    pub fn arg<T: FromLua>(lua: &mlua::Lua, v: mlua::Value, what: &str) -> mlua::Result<T> {
        T::from_lua(v, lua).map_err(|e| bad_argument(what, e))
    }

    /// A `boolean`: anything else (a string, a number, a table) is a bad argument, never `true`.
    pub fn bool_arg(v: mlua::Value, what: &str) -> mlua::Result<bool> {
        match v {
            mlua::Value::Boolean(b) => Ok(b),
            other => Err(bad_argument(what, format!("expected a boolean, got {}", other.type_name()))),
        }
    }

    /// A `string`: numbers are not coerced.
    pub fn string_arg(lua: &mlua::Lua, v: mlua::Value, what: &str) -> mlua::Result<String> {
        match v {
            mlua::Value::String(_) => arg(lua, v, what),
            other => Err(bad_argument(what, format!("expected a string, got {}", other.type_name()))),
        }
    }

    /// A `number`: numeric strings are not coerced; integer types still check range and wholeness.
    pub fn number_arg<T: FromLua>(lua: &mlua::Lua, v: mlua::Value, what: &str) -> mlua::Result<T> {
        match v {
            mlua::Value::Integer(_) | mlua::Value::Number(_) => arg(lua, v, what),
            other => Err(bad_argument(what, format!("expected a number, got {}", other.type_name()))),
        }
    }

    pub fn bytes_arg(v: mlua::Value, what: &str) -> mlua::Result<Vec<u8>> {
        match v {
            mlua::Value::Buffer(b) => Ok(b.to_vec()),
            mlua::Value::String(s) => Ok(s.as_bytes().to_vec()),
            other => Err(bad_argument(what, format!("expected a buffer, got {}", other.type_name()))),
        }
    }

    pub fn bytes_value(lua: &mlua::Lua, b: &[u8]) -> mlua::Result<mlua::Value> {
        lua.create_buffer(b).map(mlua::Value::Buffer)
    }

    pub fn table_arg(v: mlua::Value, what: &str) -> mlua::Result<mlua::Table> {
        match v {
            mlua::Value::Table(t) => Ok(t),
            other => Err(bad_argument(what, format!("expected a table, got {}", other.type_name()))),
        }
    }

    pub fn list_arg<T>(lua: &mlua::Lua, v: mlua::Value, what: &str, each: impl Fn(&mlua::Lua, mlua::Value, &str) -> mlua::Result<T>) -> mlua::Result<Vec<T>> {
        if v.is_nil() {
            return Ok(Vec::new());
        }
        let t = table_arg(v, what)?;
        let mut out = Vec::new();
        for (i, x) in t.sequence_values::<mlua::Value>().enumerate() {
            out.push(each(lua, x?, &format!("{what}[{}]", i + 1))?);
        }
        let mut keys = 0usize;
        for kv in t.pairs::<mlua::Value, mlua::Value>() {
            kv?;
            keys += 1;
        }
        if keys != out.len() {
            return Err(bad_argument(what, "expected a list: keys 1 to n with no holes"));
        }
        Ok(out)
    }

    pub fn map_arg<T>(lua: &mlua::Lua, v: mlua::Value, what: &str, each: impl Fn(&mlua::Lua, mlua::Value, &str) -> mlua::Result<T>) -> mlua::Result<BTreeMap<String, T>> {
        if v.is_nil() {
            return Ok(BTreeMap::new());
        }
        let t = table_arg(v, what)?;
        let mut out = BTreeMap::new();
        for kv in t.pairs::<mlua::Value, mlua::Value>() {
            let (k, x) = kv?;
            let k: String = match k {
                mlua::Value::String(_) => arg(lua, k, what)?,
                other => return Err(bad_argument(what, format!("expected a map with string keys, got a {} key", other.type_name()))),
            };
            let x = each(lua, x, &format!("{what}[{k:?}]"))?;
            out.insert(k, x);
        }
        Ok(out)
    }

    pub fn list_value<T>(lua: &mlua::Lua, xs: &[T], each: impl Fn(&mlua::Lua, &T) -> mlua::Result<mlua::Value>) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        for (i, x) in xs.iter().enumerate() {
            t.raw_set(i + 1, each(lua, x)?)?;
        }
        Ok(mlua::Value::Table(t))
    }

    pub fn map_value<T>(lua: &mlua::Lua, xs: &BTreeMap<String, T>, each: impl Fn(&mlua::Lua, &T) -> mlua::Result<mlua::Value>) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        for (k, x) in xs {
            t.raw_set(k.as_str(), each(lua, x)?)?;
        }
        Ok(mlua::Value::Table(t))
    }

    fn one(v: mlua::Value) -> mlua::MultiValue {
        mlua::MultiValue::from_vec(vec![v])
    }
"#;

pub fn emit(ir: &Ir) -> String {
    // Local services are not on the wire.
    let ir = &ir.wire();
    let mut o = String::from(PRELUDE);
    for s in &ir.services {
        for e in &s.enums {
            enum_fns(&mut o, s, e);
        }
        for m in &s.messages {
            to_lua(&mut o, ir, s, m);
            from_lua(&mut o, ir, s, m);
        }
        for c in &s.calls {
            if let Some(m) = s.message(&c.reply) {
                reply_decoder(&mut o, ir, s, m);
            }
        }
        for e in plugin_events(ir, s) {
            if let Some(m) = s.message(&e.message) {
                event_decoder(&mut o, ir, s, m);
            }
        }
        if has_table(ir, s) {
            table(&mut o, ir, s);
        }
    }
    service_table_fn(&mut o, ir);
    log_body_fn(&mut o, ir);
    o.push_str("}\n\n");
    o
}

/// Every event: validation refuses secrets in events, and the filter stays as a second guard.
fn plugin_events<'a>(ir: &Ir, s: &'a Service) -> Vec<&'a Event> {
    s.events
        .iter()
        .filter(|e| !ir.message_has_secret(&s.key, &e.message))
        .collect()
}

fn has_table(ir: &Ir, s: &Service) -> bool {
    !s.calls.is_empty() || !plugin_events(ir, s).is_empty()
}

fn to_lua_fn(key: &str, name: &str) -> String {
    format!("to_lua_{key}_{}", name.to_snake_case())
}

fn from_lua_fn(key: &str, name: &str) -> String {
    format!("from_lua_{key}_{}", name.to_snake_case())
}

fn enum_str_fn(key: &str, name: &str) -> String {
    format!("enum_str_{key}_{}", name.to_snake_case())
}

fn enum_from_fn(key: &str, name: &str) -> String {
    format!("enum_from_{key}_{}", name.to_snake_case())
}

fn decode_fn(key: &str, message: &str) -> String {
    format!("decode_{key}_{}", message.to_snake_case())
}

fn lua_name(field: &str) -> String {
    field.to_upper_camel_case()
}

fn rust_scalar(s: Scalar) -> &'static str {
    match s {
        Scalar::Bool => "bool",
        Scalar::I32 => "i32",
        Scalar::I64 => "i64",
        Scalar::U32 => "u32",
        Scalar::U64 | Scalar::Time => "u64",
        Scalar::F64 => "f64",
        Scalar::String | Scalar::Address => "String",
        Scalar::Bytes => "Vec<u8>",
    }
}

fn named_key(service: &Option<String>) -> &str {
    service.as_deref().unwrap_or_default()
}

fn is_message(ir: &Ir, t: &TypeRef) -> bool {
    matches!(t, TypeRef::Named { service, name } if ir.message(named_key(service), name).is_some())
}

/// An expression of type `mlua::Result<mlua::Value>`; `r` is an expression of type `&T`.
fn value_of(ir: &Ir, t: &TypeRef, r: &str) -> String {
    match t {
        TypeRef::Scalar(Scalar::String | Scalar::Address) => {
            format!("({r}).as_str().into_lua(lua)")
        }
        TypeRef::Scalar(Scalar::Bytes) => format!("bytes_value(lua, {r})"),
        TypeRef::Scalar(_) => format!("(*{r}).into_lua(lua)"),
        TypeRef::Named { service, name } => {
            let k = named_key(service);
            if ir.enum_(k, name).is_some() {
                format!("{}(*{r}).into_lua(lua)", enum_str_fn(k, name))
            } else {
                format!("{}(lua, {r})", to_lua_fn(k, name))
            }
        }
        TypeRef::List(i) => format!("list_value(lua, {r}, |lua, x| {})", value_of(ir, i, "x")),
        TypeRef::Map(i) => format!("map_value(lua, {r}, |lua, x| {})", value_of(ir, i, "x")),
    }
}

/// An expression of type `mlua::Value` for field `f` of `m`, using `?`.
fn field_to(ir: &Ir, f: &IrField) -> String {
    let access = format!("m.{}", rust_ident(&f.name));
    if f.ty.optional || is_message(ir, &f.ty.ty) {
        format!(
            "match &{access} {{ Some(x) => {}?, None => mlua::Value::Nil }}",
            value_of(ir, &f.ty.ty, "x")
        )
    } else {
        format!("{}?", value_of(ir, &f.ty.ty, &format!("&{access}")))
    }
}

/// An expression of type `mlua::Result<T>` reading `v` (an `mlua::Value`); `what` is an expression of type `&str`.
fn arg_of(ir: &Ir, t: &TypeRef, v: &str, what: &str) -> String {
    match t {
        TypeRef::Scalar(Scalar::Bytes) => format!("bytes_arg({v}, {what})"),
        TypeRef::Scalar(Scalar::Bool) => format!("bool_arg({v}, {what})"),
        TypeRef::Scalar(Scalar::String | Scalar::Address) => {
            format!("string_arg(lua, {v}, {what})")
        }
        TypeRef::Scalar(sc) => format!("number_arg::<{}>(lua, {v}, {what})", rust_scalar(*sc)),
        TypeRef::Named { service, name } => {
            let k = named_key(service);
            if ir.enum_(k, name).is_some() {
                format!("{}(lua, {v}, {what})", enum_from_fn(k, name))
            } else {
                format!("{}(lua, {v}, {what})", from_lua_fn(k, name))
            }
        }
        TypeRef::List(i) => format!(
            "list_arg(lua, {v}, {what}, |lua, x, what| {})",
            arg_of(ir, i, "x", "what")
        ),
        TypeRef::Map(i) => format!(
            "map_arg(lua, {v}, {what}, |lua, x, what| {})",
            arg_of(ir, i, "x", "what")
        ),
    }
}

/// An expression of the prost field's type, reading the Luau value `v`.
/// A missing (nil) value is the proto default: None, an empty list or map, 0, "", false.
fn field_from(ir: &Ir, f: &IrField, v: &str, what: &str) -> String {
    let get = arg_of(ir, &f.ty.ty, "v", what);
    if f.ty.optional || is_message(ir, &f.ty.ty) {
        format!("{{ let v = {v}; if v.is_nil() {{ None }} else {{ Some({get}?) }} }}")
    } else if f.ty.is_repeated() {
        format!("{{ let v = {v}; {get}? }}")
    } else {
        format!("{{ let v = {v}; if v.is_nil() {{ Default::default() }} else {{ {get}? }} }}")
    }
}

fn enum_fns(o: &mut String, s: &Service, e: &Enum) {
    let names = e
        .values
        .iter()
        .map(|v| v.name.as_str())
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(
        o,
        "    pub fn {}(v: i32) -> &'static str {{\n        match v {{",
        enum_str_fn(&s.key, &e.name)
    );
    for v in &e.values {
        let _ = writeln!(o, "            {} => {:?},", v.n, v.name);
    }
    o.push_str("            _ => \"unspecified\",\n        }\n    }\n\n");
    let _ = writeln!(
        o,
        "    pub fn {}(lua: &mlua::Lua, v: mlua::Value, what: &str) -> mlua::Result<i32> {{",
        enum_from_fn(&s.key, &e.name)
    );
    // `enum_str_*` reads 0 (unset) and unknown numbers as "unspecified"; it
    // writes back as 0, so a record read from a reply can be passed back as is.
    o.push_str("        let s = string_arg(lua, v, what)?;\n        match s.as_str() {\n");
    if !e.values.iter().any(|v| v.name == "unspecified") {
        o.push_str("            \"unspecified\" => Ok(0),\n");
    }
    for v in &e.values {
        let _ = writeln!(o, "            {:?} => Ok({}),", v.name, v.n);
    }
    let _ = writeln!(
        o,
        "            other => Err(bad_argument(what, format!(\"`{{other}}` is not one of {names}\"))),"
    );
    o.push_str("        }\n    }\n\n");
}

fn to_lua(o: &mut String, ir: &Ir, s: &Service, m: &Message) {
    let _ = writeln!(
        o,
        "    pub fn {}(lua: &mlua::Lua, m: &pb::{}::{}) -> mlua::Result<mlua::Value> {{",
        to_lua_fn(&s.key, &m.name),
        s.key,
        m.name
    );
    o.push_str("        let t = lua.create_table()?;\n");
    for f in &m.fields {
        let _ = writeln!(
            o,
            "        t.raw_set({:?}, {})?;",
            lua_name(&f.name),
            field_to(ir, f)
        );
    }
    o.push_str("        Ok(mlua::Value::Table(t))\n    }\n\n");
}

fn from_lua(o: &mut String, ir: &Ir, s: &Service, m: &Message) {
    let _ = writeln!(
        o,
        "    pub fn {}(lua: &mlua::Lua, v: mlua::Value, what: &str) -> mlua::Result<pb::{}::{}> {{",
        from_lua_fn(&s.key, &m.name),
        s.key,
        m.name
    );
    o.push_str("        let t = table_arg(v, what)?;\n");
    let _ = writeln!(o, "        Ok(pb::{}::{} {{", s.key, m.name);
    for f in &m.fields {
        let key = lua_name(&f.name);
        let value = format!("t.raw_get::<mlua::Value>({key:?})?");
        let _ = writeln!(
            o,
            "            {}: {},",
            rust_ident(&f.name),
            field_from(ir, f, &value, &format!("{key:?}"))
        );
    }
    o.push_str("        })\n    }\n\n");
}

/// `on_error` is the prelude helper for a payload that does not decode: `bad_reply` or `bad_event`.
fn decode_head(o: &mut String, s: &Service, m: &Message, on_error: &str) {
    let _ = writeln!(
        o,
        "    pub fn {}(lua: &mlua::Lua, bytes: &[u8]) -> mlua::Result<mlua::MultiValue> {{",
        decode_fn(&s.key, &m.name)
    );
    let _ = writeln!(
        o,
        "        let m = <pb::{}::{} as prost::Message>::decode(bytes).map_err({on_error})?;",
        s.key, m.name
    );
}

fn reply_decoder(o: &mut String, ir: &Ir, s: &Service, m: &Message) {
    decode_head(o, s, m, "bad_reply");
    match m.fields.as_slice() {
        [] => o.push_str("        Ok(mlua::MultiValue::new())\n"),
        [f] => {
            let _ = writeln!(o, "        Ok(one({}))", field_to(ir, f));
        }
        _ => {
            let _ = writeln!(
                o,
                "        Ok(one({}(lua, &m)?))",
                to_lua_fn(&s.key, &m.name)
            );
        }
    }
    o.push_str("    }\n\n");
}

fn event_decoder(o: &mut String, ir: &Ir, s: &Service, m: &Message) {
    decode_head(o, s, m, "bad_event");
    let values = m
        .fields
        .iter()
        .map(|f| field_to(ir, f))
        .collect::<Vec<_>>()
        .join(", ");
    let _ = writeln!(o, "        Ok(mlua::MultiValue::from_vec(vec![{values}]))");
    o.push_str("    }\n\n");
}

fn table(o: &mut String, ir: &Ir, s: &Service) {
    let _ = writeln!(
        o,
        "    /// The table `h7:GetService({:?})` returns.",
        s.name
    );
    let _ = writeln!(
        o,
        "    pub fn {}_table(lua: &mlua::Lua, bridge: Arc<dyn LuauBridge>) -> mlua::Result<mlua::Table> {{",
        s.key
    );
    o.push_str("        let t = lua.create_table()?;\n");
    for c in &s.calls {
        let Some(req) = s.message(&c.request) else {
            continue;
        };
        let verb = if c.stream { "stream" } else { "call" };
        o.push_str("        {\n            let bridge = Arc::clone(&bridge);\n");
        o.push_str(
            "            let f = lua.create_function(move |lua, args: mlua::MultiValue| {\n",
        );
        o.push_str("                let mut args = args.into_iter();\n");
        o.push_str("                if !matches!(args.next(), Some(mlua::Value::Table(_))) {\n");
        let _ = writeln!(
            o,
            "                    return Err(bad_argument(\"self\", \"call it with a colon: {}:{}(..)\"));",
            s.name,
            c.name.to_upper_camel_case()
        );
        o.push_str("                }\n");
        let _ = writeln!(
            o,
            "                let req = pb::{}::{} {{",
            s.key, c.request
        );
        for f in &req.fields {
            let what = format!("{:?}", f.name);
            let _ = writeln!(
                o,
                "                    {}: {},",
                rust_ident(&f.name),
                field_from(ir, f, "args.next().unwrap_or(mlua::Value::Nil)", &what)
            );
        }
        o.push_str("                };\n");
        let _ = writeln!(
            o,
            "                if args.any(|x| !x.is_nil()) {{\n                    return Err(bad_argument(\"args\", \"expected at most {} argument(s)\"));\n                }}",
            req.fields.len()
        );
        let _ = writeln!(
            o,
            "                bridge.{verb}(lua, &registry::{}, prost::Message::encode_to_vec(&req), {})",
            method_static(&s.key, &c.name),
            decode_fn(&s.key, &c.reply)
        );
        o.push_str("            })?;\n");
        let _ = writeln!(
            o,
            "            t.raw_set({:?}, f)?;",
            c.name.to_upper_camel_case()
        );
        o.push_str("        }\n");
    }
    for e in plugin_events(ir, s) {
        let _ = writeln!(
            o,
            "        t.raw_set({:?}, bridge.signal(lua, &registry::{}, {})?)?;",
            e.name.to_upper_camel_case(),
            event_static(&s.key, &e.name),
            decode_fn(&s.key, &e.message)
        );
    }
    o.push_str("        t.set_readonly(true);\n        Ok(t)\n    }\n\n");
}

/// `log_body_to_lua(lua, kind, bytes)`: a log entry's body as the Luau table
/// of its event's message, by log kind (plugin API v3 8.5). `Threads.Events`
/// hands it to plugins. Only events a plugin may see (no secret) are here.
fn log_body_fn(o: &mut String, ir: &Ir) {
    o.push_str("    /// A log entry's body as a Luau table, by its log kind (`thread.tool_result`). None for a kind no logged event has.\n");
    o.push_str("    pub fn log_body_to_lua(lua: &mlua::Lua, kind: &str, bytes: &[u8]) -> mlua::Result<Option<mlua::Value>> {\n        match kind {\n");
    for s in &ir.services {
        for e in plugin_events(ir, s).into_iter().filter(|e| e.log) {
            let Some(m) = s.message(&e.message) else {
                continue;
            };
            let _ = writeln!(
                o,
                "            {:?} => {{\n                let m = <pb::{}::{} as prost::Message>::decode(bytes).map_err(bad_event)?;\n                {}(lua, &m).map(Some)\n            }}",
                log_kind(s, e),
                s.key,
                m.name,
                to_lua_fn(&s.key, &m.name)
            );
        }
    }
    o.push_str("            _ => Ok(None),\n        }\n    }\n");
}

fn service_table_fn(o: &mut String, ir: &Ir) {
    o.push_str("    /// `h7:GetService(name)`: the service's table, or None when no service has that name.\n");
    o.push_str("    pub fn service_table(lua: &mlua::Lua, name: &str, bridge: Arc<dyn LuauBridge>) -> mlua::Result<Option<mlua::Table>> {\n        match name {\n");
    for s in ir.services.iter().filter(|s| has_table(ir, s)) {
        let _ = writeln!(
            o,
            "            {:?} => {}_table(lua, bridge).map(Some),",
            s.name, s.key
        );
    }
    o.push_str("            _ => Ok(None),\n        }\n    }\n");
}
