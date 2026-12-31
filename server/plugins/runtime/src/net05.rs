//! `Net:Request{...}`, `Net:Get` and `Net:Post` as plugin API v2 had them
//! on 0.5, beside the generated positional `Net:Request`: a request table
//! (`Url`, `Method`, `Headers` as a name to value map, `Body` as text or
//! JSON, `TimeoutMs`, `MaxBytes`) and a Future of `{ Status, Headers,
//! Body, Url, Json }`. Each one becomes a positional call (secret header
//! values included) and its reply is turned into the 0.5 response, with
//! the 0.5 error codes.

use h7_errors::{Code, codes};
use mlua::{Lua, LuaSerdeExt, LuaString, Table, Value};

use crate::error::{INTERNAL, bad_argument};
use crate::future::{self, Failure, Future, h7_error};
use crate::glue::check_json_size;

// The 0.5 codes this layer keeps; they go in 0.7.0 with it.
#[allow(deprecated)]
const HOST_DENIED: Code = codes::NET_HOST_DENIED;
#[allow(deprecated)]
const TIMEOUT: Code = codes::NET_TIMEOUT;
#[allow(deprecated)]
const TOO_LARGE: Code = codes::NET_TOO_LARGE;

/// A request's time limit when it gives none, and the most it may ask.
pub const DEFAULT_TIMEOUT_MS: u32 = 30_000;
pub const MOST_TIMEOUT_MS: u32 = 60_000;
/// The largest body a response may have when the request gives no
/// `MaxBytes`, and the most it may ask (the net service's own limits).
pub const DEFAULT_MAX_BYTES: u64 = 8 << 20;
pub const MOST_MAX_BYTES: u64 = 32 << 20;

/// A 0.5 request table as the positional arguments (`self` left nil):
/// method, url, headers, body, timeout_ms, max_bytes. Also the URL, for
/// the response.
pub(crate) fn positional(lua: &Lua, spec: &Table) -> mlua::Result<(Vec<Value>, String)> {
    let url = match spec.raw_get::<Value>("Url")? {
        Value::String(s) => s.to_str()?.to_string(),
        _ => return Err(bad_argument("Net:Request needs Url, a string")),
    };
    let method = match spec.raw_get::<Value>("Method")? {
        Value::Nil => "GET".to_string(),
        Value::String(s) => s.to_str()?.to_ascii_uppercase(),
        _ => return Err(bad_argument("Method is a string such as \"POST\"")),
    };
    let mut headers: Vec<(String, Value)> = Vec::new();
    match spec.raw_get::<Value>("Headers")? {
        Value::Nil => {}
        Value::Table(t) => {
            for pair in t.pairs::<Value, Value>() {
                let (name, value) = pair?;
                let Value::String(name) = name else {
                    return Err(bad_argument(
                        "Headers maps header names (strings) to values",
                    ));
                };
                let name = name.to_str()?.to_string();
                if !matches!(value, Value::String(_) | Value::UserData(_)) {
                    return Err(bad_argument(format!(
                        "header {name}: a header's value is a string or a Secret"
                    )));
                }
                headers.push((name, value));
            }
        }
        _ => return Err(bad_argument("Headers is a table of header names to values")),
    }
    headers.sort_by_key(|(name, _)| name.to_ascii_lowercase());
    let body = match spec.raw_get::<Value>("Body")? {
        Value::Nil => Value::Nil,
        text @ Value::String(_) => text,
        table @ Value::Table(_) => {
            check_json_size(&table)?;
            let json: serde_json::Value = lua
                .from_value(table)
                .map_err(|e| bad_argument(format!("Body is not JSON: {e}")))?;
            if !headers
                .iter()
                .any(|(n, _)| n.eq_ignore_ascii_case("content-type"))
            {
                headers.push((
                    "Content-Type".into(),
                    Value::String(lua.create_string("application/json")?),
                ));
            }
            let bytes = serde_json::to_vec(&json)
                .map_err(|e| bad_argument(format!("Body is not JSON: {e}")))?;
            Value::String(lua.create_string(bytes)?)
        }
        _ => return Err(bad_argument("Body is a string or a JSON table")),
    };
    let timeout = match spec.raw_get::<Value>("TimeoutMs")? {
        Value::Nil => DEFAULT_TIMEOUT_MS,
        Value::Integer(n) if n > 0 => u32::try_from(n).unwrap_or(u32::MAX).min(MOST_TIMEOUT_MS),
        Value::Number(n) if n.is_finite() && n >= 1.0 => {
            if n >= f64::from(MOST_TIMEOUT_MS) {
                MOST_TIMEOUT_MS
            } else {
                n as u32
            }
        }
        _ => {
            return Err(bad_argument(
                "TimeoutMs is a number of milliseconds, at least 1",
            ));
        }
    };
    let max_bytes = match spec.raw_get::<Value>("MaxBytes")? {
        Value::Nil => DEFAULT_MAX_BYTES,
        Value::Integer(n) if n > 0 => u64::try_from(n).unwrap_or(u64::MAX).min(MOST_MAX_BYTES),
        Value::Number(n) if n.is_finite() && n >= 1.0 => {
            if n >= MOST_MAX_BYTES as f64 {
                MOST_MAX_BYTES
            } else {
                n as u64
            }
        }
        _ => return Err(bad_argument("MaxBytes is a number of bytes, at least 1")),
    };
    let list = lua.create_table()?;
    for (name, value) in headers {
        let h = lua.create_table()?;
        h.raw_set("Name", name)?;
        h.raw_set("Value", value)?;
        list.raw_push(h)?;
    }
    let args = vec![
        Value::Nil,
        Value::String(lua.create_string(&method)?),
        Value::String(lua.create_string(&url)?),
        Value::Table(list),
        body,
        Value::Integer(i64::from(timeout)),
        Value::Integer(i64::try_from(max_bytes).unwrap_or(i64::MAX)),
    ];
    Ok((args, url))
}

/// The request table `Net:Get(url, headers)` or `Net:Post(url, body,
/// headers)` stands for.
pub(crate) fn spec(
    lua: &Lua,
    method: &str,
    url: Value,
    body: Value,
    headers: Value,
) -> mlua::Result<Table> {
    let t = lua.create_table()?;
    t.raw_set("Url", url)?;
    t.raw_set("Method", method)?;
    t.raw_set("Body", body)?;
    t.raw_set("Headers", headers)?;
    Ok(t)
}

/// The Future of the 0.5 response for `call`, the positional call's
/// Future.
pub(crate) fn respond(lua: &Lua, call: Value, url: String) -> mlua::Result<Value> {
    let source = match &call {
        Value::UserData(ud) => ud.borrow::<Future>()?.handle(),
        _ => return Ok(call),
    };
    let mapped = future::mapped(
        lua,
        &source,
        Box::new(move |lua, answer| match answer {
            Ok(reply) => response(lua, reply, &url).unwrap_or_else(|e| {
                Err(Failure {
                    code: INTERNAL.to_string(),
                    message: format!("the reply does not fit the response: {e}"),
                    next: String::new(),
                })
            }),
            Err(failure) => Err(code_05(failure)),
        }),
    )?;
    lua.create_userdata(mapped).map(Value::UserData)
}

/// A failure with its plugin API v2 code (0.5's), as plugins check them.
pub fn code_05(mut failure: Failure) -> Failure {
    let now = failure.code.as_str();
    let code = if codes::NET_HOST_NOT_ALLOWED == now || codes::NET_PRIVATE_ADDRESS == now {
        HOST_DENIED
    } else if codes::NET_BAD_URL == now {
        codes::BAD_ARGUMENT
    } else if codes::NET_FAILED == now && failure.message.contains("no answer in") {
        TIMEOUT
    } else {
        return failure;
    };
    failure.code = code.to_string();
    failure
}

/// The 0.5 response for a `net.request` reply: lowercase header names
/// (repeats joined with ", "), the body as a string, the URL that
/// answered (after redirects; the URL asked for when the reply names none)
/// and `Json`. A body cut at
/// `MaxBytes` fails with `h7/net_too_large`, as on 0.5.
fn response(lua: &Lua, reply: Value, url: &str) -> mlua::Result<Result<Value, Failure>> {
    let Value::Table(r) = reply else {
        return Ok(Err(Failure {
            code: INTERNAL.to_string(),
            message: "the reply is not a table".into(),
            next: String::new(),
        }));
    };
    if r.raw_get::<Option<bool>>("Truncated")?.unwrap_or(false) {
        return Ok(Err(Failure {
            code: TOO_LARGE.to_string(),
            message: format!("{url}: the body is larger than MaxBytes"),
            next: "update the plugin, or tell its author: /plugin log shows what it did".into(),
        }));
    }
    let out = lua.create_table()?;
    out.raw_set("Status", r.raw_get::<Value>("Status")?)?;
    let headers = lua.create_table()?;
    if let Some(list) = r.raw_get::<Option<Table>>("Headers")? {
        for h in list.sequence_values::<Table>() {
            let h = h?;
            let name = h.raw_get::<String>("Name")?.to_ascii_lowercase();
            let value: String = h.raw_get("Value")?;
            let joined = match headers.raw_get::<Option<String>>(name.as_str())? {
                Some(old) => format!("{old}, {value}"),
                None => value,
            };
            headers.raw_set(name, joined)?;
        }
    }
    out.raw_set("Headers", headers)?;
    let body = match r.raw_get::<Value>("Body")? {
        Value::Buffer(b) => lua.create_string(b.to_vec())?,
        Value::String(s) => s,
        _ => lua.create_string("")?,
    };
    out.raw_set("Body", body)?;
    match r.raw_get::<Option<String>>("Url")? {
        Some(answered) if !answered.is_empty() => out.raw_set("Url", answered)?,
        _ => out.raw_set("Url", url)?,
    }
    out.raw_set("Json", lua.create_function(json)?)?;
    Ok(Ok(Value::Table(out)))
}

/// `Response:Json()`: the body parsed as JSON, or nil and `h7/json`.
fn json(lua: &Lua, this: Value) -> mlua::Result<(Value, Value)> {
    let Value::Table(this) = this else {
        return Err(crate::glue::colon("Response", "Json"));
    };
    let body: LuaString = this.raw_get("Body")?;
    match serde_json::from_slice::<serde_json::Value>(&body.as_bytes()) {
        Ok(v) => Ok((lua.to_value(&v)?, Value::Nil)),
        Err(e) => {
            let failure = Failure {
                code: codes::PLUGIN_JSON_INVALID.to_string(),
                message: format!("the body is not JSON: {e}"),
                next: String::new(),
            };
            Ok((Value::Nil, h7_error(lua, &failure)?))
        }
    }
}
