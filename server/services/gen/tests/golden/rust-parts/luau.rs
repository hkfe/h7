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
        fn call(
            &self,
            lua: &mlua::Lua,
            info: &'static rt::MethodInfo,
            request: Vec<u8>,
            decode: DecodeFn,
        ) -> mlua::Result<mlua::Value>;
        /// Opens a stream call and returns its `Stream`.
        fn stream(
            &self,
            lua: &mlua::Lua,
            info: &'static rt::MethodInfo,
            request: Vec<u8>,
            decode: DecodeFn,
        ) -> mlua::Result<mlua::Value>;
        /// The `Signal` for an event.
        fn signal(
            &self,
            lua: &mlua::Lua,
            info: &'static rt::EventInfo,
            decode: DecodeFn,
        ) -> mlua::Result<mlua::Value>;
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
    pub fn arg<T: FromLua>(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<T> {
        T::from_lua(v, lua).map_err(|e| bad_argument(what, e))
    }
    /// A `boolean`: anything else (a string, a number, a table) is a bad argument, never `true`.
    pub fn bool_arg(v: mlua::Value, what: &str) -> mlua::Result<bool> {
        match v {
            mlua::Value::Boolean(b) => Ok(b),
            other => {
                Err(
                    bad_argument(
                        what,
                        format!("expected a boolean, got {}", other.type_name()),
                    ),
                )
            }
        }
    }
    /// A `string`: numbers are not coerced.
    pub fn string_arg(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<String> {
        match v {
            mlua::Value::String(_) => arg(lua, v, what),
            other => {
                Err(
                    bad_argument(
                        what,
                        format!("expected a string, got {}", other.type_name()),
                    ),
                )
            }
        }
    }
    /// A `number`: numeric strings are not coerced; integer types still check range and wholeness.
    pub fn number_arg<T: FromLua>(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<T> {
        match v {
            mlua::Value::Integer(_) | mlua::Value::Number(_) => arg(lua, v, what),
            other => {
                Err(
                    bad_argument(
                        what,
                        format!("expected a number, got {}", other.type_name()),
                    ),
                )
            }
        }
    }
    pub fn bytes_arg(v: mlua::Value, what: &str) -> mlua::Result<Vec<u8>> {
        match v {
            mlua::Value::Buffer(b) => Ok(b.to_vec()),
            mlua::Value::String(s) => Ok(s.as_bytes().to_vec()),
            other => {
                Err(
                    bad_argument(
                        what,
                        format!("expected a buffer, got {}", other.type_name()),
                    ),
                )
            }
        }
    }
    pub fn bytes_value(lua: &mlua::Lua, b: &[u8]) -> mlua::Result<mlua::Value> {
        lua.create_buffer(b).map(mlua::Value::Buffer)
    }
    pub fn table_arg(v: mlua::Value, what: &str) -> mlua::Result<mlua::Table> {
        match v {
            mlua::Value::Table(t) => Ok(t),
            other => {
                Err(
                    bad_argument(
                        what,
                        format!("expected a table, got {}", other.type_name()),
                    ),
                )
            }
        }
    }
    pub fn list_arg<T>(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
        each: impl Fn(&mlua::Lua, mlua::Value, &str) -> mlua::Result<T>,
    ) -> mlua::Result<Vec<T>> {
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
    pub fn map_arg<T>(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
        each: impl Fn(&mlua::Lua, mlua::Value, &str) -> mlua::Result<T>,
    ) -> mlua::Result<BTreeMap<String, T>> {
        if v.is_nil() {
            return Ok(BTreeMap::new());
        }
        let t = table_arg(v, what)?;
        let mut out = BTreeMap::new();
        for kv in t.pairs::<mlua::Value, mlua::Value>() {
            let (k, x) = kv?;
            let k: String = match k {
                mlua::Value::String(_) => arg(lua, k, what)?,
                other => {
                    return Err(
                        bad_argument(
                            what,
                            format!(
                                "expected a map with string keys, got a {} key", other
                                .type_name()
                            ),
                        ),
                    );
                }
            };
            let x = each(lua, x, &format!("{what}[{k:?}]"))?;
            out.insert(k, x);
        }
        Ok(out)
    }
    pub fn list_value<T>(
        lua: &mlua::Lua,
        xs: &[T],
        each: impl Fn(&mlua::Lua, &T) -> mlua::Result<mlua::Value>,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        for (i, x) in xs.iter().enumerate() {
            t.raw_set(i + 1, each(lua, x)?)?;
        }
        Ok(mlua::Value::Table(t))
    }
    pub fn map_value<T>(
        lua: &mlua::Lua,
        xs: &BTreeMap<String, T>,
        each: impl Fn(&mlua::Lua, &T) -> mlua::Result<mlua::Value>,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        for (k, x) in xs {
            t.raw_set(k.as_str(), each(lua, x)?)?;
        }
        Ok(mlua::Value::Table(t))
    }
    fn one(v: mlua::Value) -> mlua::MultiValue {
        mlua::MultiValue::from_vec(vec![v])
    }
    pub fn to_lua_other_blob(
        lua: &mlua::Lua,
        m: &pb::other::Blob,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Hash", bytes_value(lua, &m.hash)?)?;
        t.raw_set("Size", (*&m.size).into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_other_blob(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::other::Blob> {
        let t = table_arg(v, what)?;
        Ok(pb::other::Blob {
            hash: {
                let v = t.raw_get::<mlua::Value>("Hash")?;
                if v.is_nil() { Default::default() } else { bytes_arg(v, "Hash")? }
            },
            size: {
                let v = t.raw_get::<mlua::Value>("Size")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    number_arg::<u64>(lua, v, "Size")?
                }
            },
        })
    }
    pub fn enum_str_sample_phase(v: i32) -> &'static str {
        match v {
            1 => "idle",
            2 => "running",
            3 => "done",
            _ => "unspecified",
        }
    }
    pub fn enum_from_sample_phase(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<i32> {
        let s = string_arg(lua, v, what)?;
        match s.as_str() {
            "unspecified" => Ok(0),
            "idle" => Ok(1),
            "running" => Ok(2),
            "done" => Ok(3),
            other => {
                Err(
                    bad_argument(
                        what,
                        format!("`{other}` is not one of idle, running, done"),
                    ),
                )
            }
        }
    }
    pub fn to_lua_sample_item(
        lua: &mlua::Lua,
        m: &pb::sample::Item,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Id", (&m.id).as_str().into_lua(lua)?)?;
        t.raw_set("Flag", (*&m.flag).into_lua(lua)?)?;
        t.raw_set("Small", (*&m.small).into_lua(lua)?)?;
        t.raw_set("Big", (*&m.big).into_lua(lua)?)?;
        t.raw_set("Count", (*&m.count).into_lua(lua)?)?;
        t.raw_set("Total", (*&m.total).into_lua(lua)?)?;
        t.raw_set("Ratio", (*&m.ratio).into_lua(lua)?)?;
        t.raw_set("Data", bytes_value(lua, &m.data)?)?;
        t.raw_set("Owner", (&m.owner).as_str().into_lua(lua)?)?;
        t.raw_set("At", (*&m.at).into_lua(lua)?)?;
        t.raw_set("Phase", enum_str_sample_phase(*&m.phase).into_lua(lua)?)?;
        t.raw_set(
            "Note",
            match &m.note {
                Some(x) => (x).as_str().into_lua(lua)?,
                None => mlua::Value::Nil,
            },
        )?;
        t.raw_set(
            "Tags",
            list_value(lua, &m.tags, |lua, x| (x).as_str().into_lua(lua))?,
        )?;
        t.raw_set(
            "Labels",
            map_value(lua, &m.labels, |lua, x| (x).as_str().into_lua(lua))?,
        )?;
        t.raw_set(
            "Blob",
            match &m.blob {
                Some(x) => to_lua_other_blob(lua, x)?,
                None => mlua::Value::Nil,
            },
        )?;
        t.raw_set(
            "Children",
            list_value(lua, &m.children, |lua, x| to_lua_sample_item(lua, x))?,
        )?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_item(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::Item> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::Item {
            id: {
                let v = t.raw_get::<mlua::Value>("Id")?;
                if v.is_nil() { Default::default() } else { string_arg(lua, v, "Id")? }
            },
            flag: {
                let v = t.raw_get::<mlua::Value>("Flag")?;
                if v.is_nil() { Default::default() } else { bool_arg(v, "Flag")? }
            },
            small: {
                let v = t.raw_get::<mlua::Value>("Small")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    number_arg::<i32>(lua, v, "Small")?
                }
            },
            big: {
                let v = t.raw_get::<mlua::Value>("Big")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    number_arg::<i64>(lua, v, "Big")?
                }
            },
            count: {
                let v = t.raw_get::<mlua::Value>("Count")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    number_arg::<u32>(lua, v, "Count")?
                }
            },
            total: {
                let v = t.raw_get::<mlua::Value>("Total")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    number_arg::<u64>(lua, v, "Total")?
                }
            },
            ratio: {
                let v = t.raw_get::<mlua::Value>("Ratio")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    number_arg::<f64>(lua, v, "Ratio")?
                }
            },
            data: {
                let v = t.raw_get::<mlua::Value>("Data")?;
                if v.is_nil() { Default::default() } else { bytes_arg(v, "Data")? }
            },
            owner: {
                let v = t.raw_get::<mlua::Value>("Owner")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    string_arg(lua, v, "Owner")?
                }
            },
            at: {
                let v = t.raw_get::<mlua::Value>("At")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    number_arg::<u64>(lua, v, "At")?
                }
            },
            phase: {
                let v = t.raw_get::<mlua::Value>("Phase")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    enum_from_sample_phase(lua, v, "Phase")?
                }
            },
            note: {
                let v = t.raw_get::<mlua::Value>("Note")?;
                if v.is_nil() { None } else { Some(string_arg(lua, v, "Note")?) }
            },
            tags: {
                let v = t.raw_get::<mlua::Value>("Tags")?;
                list_arg(lua, v, "Tags", |lua, x, what| string_arg(lua, x, what))?
            },
            labels: {
                let v = t.raw_get::<mlua::Value>("Labels")?;
                map_arg(lua, v, "Labels", |lua, x, what| string_arg(lua, x, what))?
            },
            blob: {
                let v = t.raw_get::<mlua::Value>("Blob")?;
                if v.is_nil() {
                    None
                } else {
                    Some(from_lua_other_blob(lua, v, "Blob")?)
                }
            },
            children: {
                let v = t.raw_get::<mlua::Value>("Children")?;
                list_arg(
                    lua,
                    v,
                    "Children",
                    |lua, x, what| from_lua_sample_item(lua, x, what),
                )?
            },
        })
    }
    pub fn to_lua_sample_get_request(
        lua: &mlua::Lua,
        m: &pb::sample::GetRequest,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Id", (&m.id).as_str().into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_get_request(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::GetRequest> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::GetRequest {
            id: {
                let v = t.raw_get::<mlua::Value>("Id")?;
                if v.is_nil() { Default::default() } else { string_arg(lua, v, "Id")? }
            },
        })
    }
    pub fn to_lua_sample_get_reply(
        lua: &mlua::Lua,
        m: &pb::sample::GetReply,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set(
            "Item",
            match &m.item {
                Some(x) => to_lua_sample_item(lua, x)?,
                None => mlua::Value::Nil,
            },
        )?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_get_reply(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::GetReply> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::GetReply {
            item: {
                let v = t.raw_get::<mlua::Value>("Item")?;
                if v.is_nil() {
                    None
                } else {
                    Some(from_lua_sample_item(lua, v, "Item")?)
                }
            },
        })
    }
    pub fn to_lua_sample_rename_request(
        lua: &mlua::Lua,
        m: &pb::sample::RenameRequest,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Id", (&m.id).as_str().into_lua(lua)?)?;
        t.raw_set("Title", (&m.title).as_str().into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_rename_request(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::RenameRequest> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::RenameRequest {
            id: {
                let v = t.raw_get::<mlua::Value>("Id")?;
                if v.is_nil() { Default::default() } else { string_arg(lua, v, "Id")? }
            },
            title: {
                let v = t.raw_get::<mlua::Value>("Title")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    string_arg(lua, v, "Title")?
                }
            },
        })
    }
    pub fn to_lua_sample_rename_reply(
        lua: &mlua::Lua,
        m: &pb::sample::RenameReply,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_rename_reply(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::RenameReply> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::RenameReply {})
    }
    pub fn to_lua_sample_set_key_request(
        lua: &mlua::Lua,
        m: &pb::sample::SetKeyRequest,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Key", (&m.key).as_str().into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_set_key_request(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::SetKeyRequest> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::SetKeyRequest {
            key: {
                let v = t.raw_get::<mlua::Value>("Key")?;
                if v.is_nil() { Default::default() } else { string_arg(lua, v, "Key")? }
            },
        })
    }
    pub fn to_lua_sample_set_key_reply(
        lua: &mlua::Lua,
        m: &pb::sample::SetKeyReply,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_set_key_reply(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::SetKeyReply> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::SetKeyReply {})
    }
    pub fn to_lua_sample_watch_request(
        lua: &mlua::Lua,
        m: &pb::sample::WatchRequest,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set(
            "Prefix",
            match &m.prefix {
                Some(x) => (x).as_str().into_lua(lua)?,
                None => mlua::Value::Nil,
            },
        )?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_watch_request(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::WatchRequest> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::WatchRequest {
            prefix: {
                let v = t.raw_get::<mlua::Value>("Prefix")?;
                if v.is_nil() { None } else { Some(string_arg(lua, v, "Prefix")?) }
            },
        })
    }
    pub fn to_lua_sample_watch_reply(
        lua: &mlua::Lua,
        m: &pb::sample::WatchReply,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set(
            "Item",
            match &m.item {
                Some(x) => to_lua_sample_item(lua, x)?,
                None => mlua::Value::Nil,
            },
        )?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_watch_reply(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::WatchReply> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::WatchReply {
            item: {
                let v = t.raw_get::<mlua::Value>("Item")?;
                if v.is_nil() {
                    None
                } else {
                    Some(from_lua_sample_item(lua, v, "Item")?)
                }
            },
        })
    }
    pub fn to_lua_sample_key_rotated_event(
        lua: &mlua::Lua,
        m: &pb::sample::KeyRotatedEvent,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Fingerprint", (&m.fingerprint).as_str().into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_key_rotated_event(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::KeyRotatedEvent> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::KeyRotatedEvent {
            fingerprint: {
                let v = t.raw_get::<mlua::Value>("Fingerprint")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    string_arg(lua, v, "Fingerprint")?
                }
            },
        })
    }
    pub fn to_lua_sample_renamed_event(
        lua: &mlua::Lua,
        m: &pb::sample::RenamedEvent,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Id", (&m.id).as_str().into_lua(lua)?)?;
        t.raw_set("Title", (&m.title).as_str().into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_renamed_event(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::RenamedEvent> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::RenamedEvent {
            id: {
                let v = t.raw_get::<mlua::Value>("Id")?;
                if v.is_nil() { Default::default() } else { string_arg(lua, v, "Id")? }
            },
            title: {
                let v = t.raw_get::<mlua::Value>("Title")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    string_arg(lua, v, "Title")?
                }
            },
        })
    }
    pub fn to_lua_sample_flash_remote(
        lua: &mlua::Lua,
        m: &pb::sample::FlashRemote,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Thread", (&m.thread).as_str().into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_flash_remote(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::FlashRemote> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::FlashRemote {
            thread: {
                let v = t.raw_get::<mlua::Value>("Thread")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    string_arg(lua, v, "Thread")?
                }
            },
        })
    }
    pub fn to_lua_sample_measure_remote(
        lua: &mlua::Lua,
        m: &pb::sample::MeasureRemote,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Text", (&m.text).as_str().into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_measure_remote(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::MeasureRemote> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::MeasureRemote {
            text: {
                let v = t.raw_get::<mlua::Value>("Text")?;
                if v.is_nil() { Default::default() } else { string_arg(lua, v, "Text")? }
            },
        })
    }
    pub fn to_lua_sample_measure_remote_reply(
        lua: &mlua::Lua,
        m: &pb::sample::MeasureRemoteReply,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Width", (*&m.width).into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_measure_remote_reply(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::MeasureRemoteReply> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::MeasureRemoteReply {
            width: {
                let v = t.raw_get::<mlua::Value>("Width")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    number_arg::<u32>(lua, v, "Width")?
                }
            },
        })
    }
    pub fn to_lua_sample_ping_remote(
        lua: &mlua::Lua,
        m: &pb::sample::PingRemote,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Nonce", (*&m.nonce).into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_ping_remote(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::PingRemote> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::PingRemote {
            nonce: {
                let v = t.raw_get::<mlua::Value>("Nonce")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    number_arg::<u64>(lua, v, "Nonce")?
                }
            },
        })
    }
    pub fn to_lua_sample_typing_remote(
        lua: &mlua::Lua,
        m: &pb::sample::TypingRemote,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Thread", (&m.thread).as_str().into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_typing_remote(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::TypingRemote> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::TypingRemote {
            thread: {
                let v = t.raw_get::<mlua::Value>("Thread")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    string_arg(lua, v, "Thread")?
                }
            },
        })
    }
    pub fn to_lua_sample_board_node(
        lua: &mlua::Lua,
        m: &pb::sample::BoardNode,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Title", (&m.title).as_str().into_lua(lua)?)?;
        t.raw_set("Phase", enum_str_sample_phase(*&m.phase).into_lua(lua)?)?;
        t.raw_set("Tokens", (*&m.tokens).into_lua(lua)?)?;
        t.raw_set("Grant", bytes_value(lua, &m.grant)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_board_node(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::BoardNode> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::BoardNode {
            title: {
                let v = t.raw_get::<mlua::Value>("Title")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    string_arg(lua, v, "Title")?
                }
            },
            phase: {
                let v = t.raw_get::<mlua::Value>("Phase")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    enum_from_sample_phase(lua, v, "Phase")?
                }
            },
            tokens: {
                let v = t.raw_get::<mlua::Value>("Tokens")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    number_arg::<u64>(lua, v, "Tokens")?
                }
            },
            grant: {
                let v = t.raw_get::<mlua::Value>("Grant")?;
                if v.is_nil() { Default::default() } else { bytes_arg(v, "Grant")? }
            },
        })
    }
    pub fn to_lua_sample_board_view(
        lua: &mlua::Lua,
        m: &pb::sample::BoardView,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Title", (&m.title).as_str().into_lua(lua)?)?;
        t.raw_set("Phase", enum_str_sample_phase(*&m.phase).into_lua(lua)?)?;
        t.raw_set("Tokens", (*&m.tokens).into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_board_view(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::BoardView> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::BoardView {
            title: {
                let v = t.raw_get::<mlua::Value>("Title")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    string_arg(lua, v, "Title")?
                }
            },
            phase: {
                let v = t.raw_get::<mlua::Value>("Phase")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    enum_from_sample_phase(lua, v, "Phase")?
                }
            },
            tokens: {
                let v = t.raw_get::<mlua::Value>("Tokens")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    number_arg::<u64>(lua, v, "Tokens")?
                }
            },
        })
    }
    pub fn to_lua_sample_card_node(
        lua: &mlua::Lua,
        m: &pb::sample::CardNode,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set(
            "Item",
            match &m.item {
                Some(x) => to_lua_sample_item(lua, x)?,
                None => mlua::Value::Nil,
            },
        )?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_card_node(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::CardNode> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::CardNode {
            item: {
                let v = t.raw_get::<mlua::Value>("Item")?;
                if v.is_nil() {
                    None
                } else {
                    Some(from_lua_sample_item(lua, v, "Item")?)
                }
            },
        })
    }
    pub fn to_lua_sample_card_view(
        lua: &mlua::Lua,
        m: &pb::sample::CardView,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set(
            "Item",
            match &m.item {
                Some(x) => to_lua_sample_item(lua, x)?,
                None => mlua::Value::Nil,
            },
        )?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_card_view(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::CardView> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::CardView {
            item: {
                let v = t.raw_get::<mlua::Value>("Item")?;
                if v.is_nil() {
                    None
                } else {
                    Some(from_lua_sample_item(lua, v, "Item")?)
                }
            },
        })
    }
    pub fn to_lua_sample_vault_node(
        lua: &mlua::Lua,
        m: &pb::sample::VaultNode,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Fingerprint", (&m.fingerprint).as_str().into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_vault_node(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::VaultNode> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::VaultNode {
            fingerprint: {
                let v = t.raw_get::<mlua::Value>("Fingerprint")?;
                if v.is_nil() {
                    Default::default()
                } else {
                    string_arg(lua, v, "Fingerprint")?
                }
            },
        })
    }
    pub fn to_lua_sample_sample_missing_details(
        lua: &mlua::Lua,
        m: &pb::sample::SampleMissingDetails,
    ) -> mlua::Result<mlua::Value> {
        let t = lua.create_table()?;
        t.raw_set("Id", (&m.id).as_str().into_lua(lua)?)?;
        Ok(mlua::Value::Table(t))
    }
    pub fn from_lua_sample_sample_missing_details(
        lua: &mlua::Lua,
        v: mlua::Value,
        what: &str,
    ) -> mlua::Result<pb::sample::SampleMissingDetails> {
        let t = table_arg(v, what)?;
        Ok(pb::sample::SampleMissingDetails {
            id: {
                let v = t.raw_get::<mlua::Value>("Id")?;
                if v.is_nil() { Default::default() } else { string_arg(lua, v, "Id")? }
            },
        })
    }
    pub fn decode_sample_get_reply(
        lua: &mlua::Lua,
        bytes: &[u8],
    ) -> mlua::Result<mlua::MultiValue> {
        let m = <pb::sample::GetReply as prost::Message>::decode(bytes)
            .map_err(bad_reply)?;
        Ok(
            one(
                match &m.item {
                    Some(x) => to_lua_sample_item(lua, x)?,
                    None => mlua::Value::Nil,
                },
            ),
        )
    }
    pub fn decode_sample_rename_reply(
        lua: &mlua::Lua,
        bytes: &[u8],
    ) -> mlua::Result<mlua::MultiValue> {
        let m = <pb::sample::RenameReply as prost::Message>::decode(bytes)
            .map_err(bad_reply)?;
        Ok(mlua::MultiValue::new())
    }
    pub fn decode_sample_set_key_reply(
        lua: &mlua::Lua,
        bytes: &[u8],
    ) -> mlua::Result<mlua::MultiValue> {
        let m = <pb::sample::SetKeyReply as prost::Message>::decode(bytes)
            .map_err(bad_reply)?;
        Ok(mlua::MultiValue::new())
    }
    pub fn decode_sample_watch_reply(
        lua: &mlua::Lua,
        bytes: &[u8],
    ) -> mlua::Result<mlua::MultiValue> {
        let m = <pb::sample::WatchReply as prost::Message>::decode(bytes)
            .map_err(bad_reply)?;
        Ok(
            one(
                match &m.item {
                    Some(x) => to_lua_sample_item(lua, x)?,
                    None => mlua::Value::Nil,
                },
            ),
        )
    }
    pub fn decode_sample_key_rotated_event(
        lua: &mlua::Lua,
        bytes: &[u8],
    ) -> mlua::Result<mlua::MultiValue> {
        let m = <pb::sample::KeyRotatedEvent as prost::Message>::decode(bytes)
            .map_err(bad_event)?;
        Ok(mlua::MultiValue::from_vec(vec![(& m.fingerprint).as_str().into_lua(lua) ?]))
    }
    pub fn decode_sample_renamed_event(
        lua: &mlua::Lua,
        bytes: &[u8],
    ) -> mlua::Result<mlua::MultiValue> {
        let m = <pb::sample::RenamedEvent as prost::Message>::decode(bytes)
            .map_err(bad_event)?;
        Ok(
            mlua::MultiValue::from_vec(
                vec![
                    (& m.id).as_str().into_lua(lua) ?, (& m.title).as_str().into_lua(lua)
                    ?
                ],
            ),
        )
    }
    /// The table `h7:GetService("Sample")` returns.
    pub fn sample_table(
        lua: &mlua::Lua,
        bridge: Arc<dyn LuauBridge>,
    ) -> mlua::Result<mlua::Table> {
        let t = lua.create_table()?;
        {
            let bridge = Arc::clone(&bridge);
            let f = lua
                .create_function(move |lua, args: mlua::MultiValue| {
                    let mut args = args.into_iter();
                    if !matches!(args.next(), Some(mlua::Value::Table(_))) {
                        return Err(
                            bad_argument("self", "call it with a colon: Sample:Get(..)"),
                        );
                    }
                    let req = pb::sample::GetRequest {
                        id: {
                            let v = args.next().unwrap_or(mlua::Value::Nil);
                            if v.is_nil() {
                                Default::default()
                            } else {
                                string_arg(lua, v, "id")?
                            }
                        },
                    };
                    if args.any(|x| !x.is_nil()) {
                        return Err(
                            bad_argument("args", "expected at most 1 argument(s)"),
                        );
                    }
                    bridge
                        .call(
                            lua,
                            &registry::SAMPLE_GET,
                            prost::Message::encode_to_vec(&req),
                            decode_sample_get_reply,
                        )
                })?;
            t.raw_set("Get", f)?;
        }
        {
            let bridge = Arc::clone(&bridge);
            let f = lua
                .create_function(move |lua, args: mlua::MultiValue| {
                    let mut args = args.into_iter();
                    if !matches!(args.next(), Some(mlua::Value::Table(_))) {
                        return Err(
                            bad_argument(
                                "self",
                                "call it with a colon: Sample:Rename(..)",
                            ),
                        );
                    }
                    let req = pb::sample::RenameRequest {
                        id: {
                            let v = args.next().unwrap_or(mlua::Value::Nil);
                            if v.is_nil() {
                                Default::default()
                            } else {
                                string_arg(lua, v, "id")?
                            }
                        },
                        title: {
                            let v = args.next().unwrap_or(mlua::Value::Nil);
                            if v.is_nil() {
                                Default::default()
                            } else {
                                string_arg(lua, v, "title")?
                            }
                        },
                    };
                    if args.any(|x| !x.is_nil()) {
                        return Err(
                            bad_argument("args", "expected at most 2 argument(s)"),
                        );
                    }
                    bridge
                        .call(
                            lua,
                            &registry::SAMPLE_RENAME,
                            prost::Message::encode_to_vec(&req),
                            decode_sample_rename_reply,
                        )
                })?;
            t.raw_set("Rename", f)?;
        }
        {
            let bridge = Arc::clone(&bridge);
            let f = lua
                .create_function(move |lua, args: mlua::MultiValue| {
                    let mut args = args.into_iter();
                    if !matches!(args.next(), Some(mlua::Value::Table(_))) {
                        return Err(
                            bad_argument(
                                "self",
                                "call it with a colon: Sample:SetKey(..)",
                            ),
                        );
                    }
                    let req = pb::sample::SetKeyRequest {
                        key: {
                            let v = args.next().unwrap_or(mlua::Value::Nil);
                            if v.is_nil() {
                                Default::default()
                            } else {
                                string_arg(lua, v, "key")?
                            }
                        },
                    };
                    if args.any(|x| !x.is_nil()) {
                        return Err(
                            bad_argument("args", "expected at most 1 argument(s)"),
                        );
                    }
                    bridge
                        .call(
                            lua,
                            &registry::SAMPLE_SET_KEY,
                            prost::Message::encode_to_vec(&req),
                            decode_sample_set_key_reply,
                        )
                })?;
            t.raw_set("SetKey", f)?;
        }
        {
            let bridge = Arc::clone(&bridge);
            let f = lua
                .create_function(move |lua, args: mlua::MultiValue| {
                    let mut args = args.into_iter();
                    if !matches!(args.next(), Some(mlua::Value::Table(_))) {
                        return Err(
                            bad_argument(
                                "self",
                                "call it with a colon: Sample:Watch(..)",
                            ),
                        );
                    }
                    let req = pb::sample::WatchRequest {
                        prefix: {
                            let v = args.next().unwrap_or(mlua::Value::Nil);
                            if v.is_nil() {
                                None
                            } else {
                                Some(string_arg(lua, v, "prefix")?)
                            }
                        },
                    };
                    if args.any(|x| !x.is_nil()) {
                        return Err(
                            bad_argument("args", "expected at most 1 argument(s)"),
                        );
                    }
                    bridge
                        .stream(
                            lua,
                            &registry::SAMPLE_WATCH,
                            prost::Message::encode_to_vec(&req),
                            decode_sample_watch_reply,
                        )
                })?;
            t.raw_set("Watch", f)?;
        }
        t.raw_set(
            "KeyRotated",
            bridge
                .signal(
                    lua,
                    &registry::SAMPLE_EVENT_KEY_ROTATED,
                    decode_sample_key_rotated_event,
                )?,
        )?;
        t.raw_set(
            "Renamed",
            bridge
                .signal(
                    lua,
                    &registry::SAMPLE_EVENT_RENAMED,
                    decode_sample_renamed_event,
                )?,
        )?;
        t.set_readonly(true);
        Ok(t)
    }
    /// `h7:GetService(name)`: the service's table, or None when no service has that name.
    pub fn service_table(
        lua: &mlua::Lua,
        name: &str,
        bridge: Arc<dyn LuauBridge>,
    ) -> mlua::Result<Option<mlua::Table>> {
        match name {
            "Sample" => sample_table(lua, bridge).map(Some),
            _ => Ok(None),
        }
    }
}
