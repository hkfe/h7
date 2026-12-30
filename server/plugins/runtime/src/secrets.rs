//! Secret settings, as plugin API v2 has them: `Secrets:Get(key)` hands
//! the plugin a [`Secret`] handle for one of its own `secret = true`
//! settings, never the value, and only `Net:Request` accepts one, as a
//! header value, for a host that setting lists. The value stays in the
//! person's `secrets.toml`: the net service reads it for the calling
//! plugin when it sends the request.
//!
//! The host says what the plugin's secret settings are and whether each
//! is set ([`SecretSettings`]); this module has no file access.

use std::rc::Rc;
use std::sync::Arc;

use h7_errors::codes;
use mlua::{Lua, MultiValue, Table, UserData, UserDataMethods, Value};

use crate::bridge::LocalFn;
use crate::error::{SERVICE_UNDECLARED, bad_argument, thrown};

// 0.5's code for a Secret sent to a host its setting does not list; it
// goes in 0.7.0 with the 0.5 net calls.
#[allow(deprecated)]
const PERM_DENIED: &str = codes::PERM_DENIED.as_str();

/// `key` is not one of `plugin`'s `secret = true` settings.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{plugin} has no secret setting {key:?}: declare it with secret = true in plugin.toml")]
pub struct NotSecret {
    pub plugin: String,
    pub key: String,
}

/// Finds a secret setting's stored name (see [`SecretSettings::stored`]).
pub type StoredFn = Arc<dyn Fn(&str) -> Result<Option<String>, NotSecret> + Send + Sync>;

/// Whether a secret setting may go to a URL (see [`SecretSettings::allows`]).
pub type AllowsFn = Arc<dyn Fn(&str, &str) -> bool + Send + Sync>;

/// What the host tells about a plugin's secret settings.
#[derive(Clone)]
pub struct SecretSettings {
    /// `key`'s stored name (the key, or its `renamed_from` key when only
    /// that one is set) when it is set; `None` while unset (and always for
    /// a plugin that gets no secrets). `Err` (a message) when `key` is not
    /// one of the plugin's secret settings.
    pub stored: StoredFn,
    /// Whether secret setting `key` may go to `url` (its `hosts`).
    pub allows: AllowsFn,
}

/// A secret setting's handle. Holds no value: its setting's key, the name
/// the value is stored under, and what goes before and after the value.
/// Only [`secrets_local`]'s `Get` makes one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Secret {
    pub key: String,
    pub stored: String,
    pub before: String,
    pub after: String,
}

impl UserData for Secret {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Format", |_, this, pattern: String| {
            if pattern.matches("{}").count() != 1 {
                return Err(bad_argument(
                    "Secret:Format takes a pattern with one {} for the value, such as \"Bearer {}\"",
                ));
            }
            let (before, after) = pattern.split_once("{}").unwrap_or_default();
            Ok(Secret {
                before: format!("{before}{}", this.before),
                after: format!("{}{after}", this.after),
                ..this.clone()
            })
        });
        methods.add_meta_method(mlua::MetaMethod::ToString, |_, this, ()| {
            Ok(format!("<secret {}>", this.key))
        });
    }
}

/// The `Secrets` table: `Get(key)`, `Redact` and `NamesIn`
/// ([`crate::scrub`]), and through `__index` the generated
/// `Secrets` service table when the manifest declares `secrets`.
pub fn secrets_local(settings: SecretSettings) -> LocalFn {
    Arc::new(move |lua: &Lua, generated: Option<Table>| {
        let table = lua.create_table()?;
        let stored = Arc::clone(&settings.stored);
        let get = lua.create_function(move |lua, (this, key): (Value, Value)| {
            if !this.is_table() {
                return Err(crate::glue::colon("Secrets", "Get"));
            }
            let Value::String(key) = key else {
                return Err(bad_argument("Secrets:Get takes a setting key"));
            };
            let key = key.to_str()?.to_string();
            match stored(&key) {
                Err(why) => Err(bad_argument(why.to_string())),
                Ok(None) => Ok(Value::Nil),
                Ok(Some(stored)) => lua
                    .create_userdata(Secret {
                        key,
                        stored,
                        before: String::new(),
                        after: String::new(),
                    })
                    .map(Value::UserData),
            }
        })?;
        table.raw_set("Get", get)?;
        // Redaction is pure: every plugin has it, `secrets` declared or not.
        crate::scrub::add_redact(lua, &table)?;
        if let Some(generated) = generated {
            let meta = lua.create_table()?;
            meta.raw_set("__index", generated)?;
            table.set_metatable(Some(meta))?;
        }
        Ok(table)
    })
}

/// The `Net` table: the generated one's functions, with `Request` taking a
/// [`Secret`] as a header value. Each secret header goes out as a
/// `secret_headers` entry (its name, stored key, before and after), never
/// as text; the plugin cannot give `secret_headers` itself. Building it
/// when `net` is not declared raises `h7/service_undeclared`, as the
/// generated table would.
pub fn net_local(settings: SecretSettings) -> LocalFn {
    Arc::new(move |lua: &Lua, generated: Option<Table>| {
        let Some(generated) = generated else {
            return Err(thrown(
                SERVICE_UNDECLARED,
                "Net is not declared: add it under [services] in plugin.toml",
            ));
        };
        let table = lua.create_table()?;
        // A copy, with no way back to the generated table: its Request
        // would take secret_headers from the plugin.
        for pair in generated.clone().pairs::<Value, Value>() {
            let (k, v) = pair?;
            if !matches!(&k, Value::String(s) if s.to_str().is_ok_and(|s| &*s == "Request")) {
                table.raw_set(k, v)?;
            }
        }
        let request: mlua::Function = generated.raw_get("Request")?;
        let allows = Arc::clone(&settings.allows);
        // The positional call (self, method, url, headers, body,
        // timeout_ms, max_bytes), its Secret header values turned into
        // secret_headers; `denied` is the code for a Secret to a host its
        // setting does not list.
        let send = {
            let generated = generated.clone();
            Rc::new(
                move |lua: &Lua,
                      mut args: Vec<Value>,
                      denied: &'static str|
                      -> mlua::Result<Value> {
                    args.truncate(7);
                    args.resize(8, Value::Nil);
                    let url = match &args[2] {
                        Value::String(s) => s.to_str()?.to_string(),
                        _ => String::new(),
                    };
                    let (plain, secret) =
                        split_headers(lua, &args[3], &url, allows.as_ref(), denied)?;
                    args[0] = Value::Table(generated.clone());
                    args[3] = plain;
                    args[7] = secret;
                    request.call::<Value>(MultiValue::from_vec(args))
                },
            )
        };
        let positional = Rc::clone(&send);
        let wrapped = lua.create_function(move |lua, args: MultiValue| {
            let args: Vec<Value> = args.into_iter().collect();
            if !args.first().is_some_and(Value::is_table) {
                return Err(crate::glue::colon("Net", "Request"));
            }
            // 0.5's form: one request table, a Future of the 0.5 response.
            if let Some(Value::Table(spec)) = args.get(1) {
                if args.iter().skip(2).any(|v| !v.is_nil()) {
                    return Err(bad_argument(
                        "Net:Request takes one request table, or method, url, headers, ...",
                    ));
                }
                let (call, url) = crate::net05::positional(lua, spec)?;
                let call = positional(lua, call, PERM_DENIED)?;
                return crate::net05::respond(lua, call, url);
            }
            // self, method, url, headers, body, timeout_ms, max_bytes: a
            // 7th argument would be secret_headers, which only this
            // wrapper fills.
            if args.iter().skip(7).any(|v| !v.is_nil()) {
                return Err(bad_argument(
                    "Net:Request takes at most 6 arguments; send a secret as a Secret header value",
                ));
            }
            positional(lua, args, codes::DENIED.as_str())
        })?;
        // 0.5's Net:Get(url, headers) and Net:Post(url, body, headers).
        let get_send = Rc::clone(&send);
        let get =
            lua.create_function(move |lua, (this, url, headers): (Value, Value, Value)| {
                if !this.is_table() {
                    return Err(crate::glue::colon("Net", "Get"));
                }
                let spec = crate::net05::spec(lua, "GET", url, Value::Nil, headers)?;
                let (call, url) = crate::net05::positional(lua, &spec)?;
                let call = get_send(lua, call, PERM_DENIED)?;
                crate::net05::respond(lua, call, url)
            })?;
        let post_send = Rc::clone(&send);
        let post = lua.create_function(
            move |lua, (this, url, body, headers): (Value, Value, Value, Value)| {
                if !this.is_table() {
                    return Err(crate::glue::colon("Net", "Post"));
                }
                if body.is_nil() {
                    return Err(bad_argument(
                        "Net:Post takes a body, a string or a JSON table",
                    ));
                }
                let spec = crate::net05::spec(lua, "POST", url, body, headers)?;
                let (call, url) = crate::net05::positional(lua, &spec)?;
                let call = post_send(lua, call, PERM_DENIED)?;
                crate::net05::respond(lua, call, url)
            },
        )?;
        table.raw_set("Get", get)?;
        table.raw_set("Post", post)?;
        table.raw_set("Request", wrapped)?;
        Ok(table)
    })
}

/// Splits a `headers` argument into the plain headers and a
/// `secret_headers` list. A header whose `Value` is a [`Secret`] becomes
/// `{ Name, Key, Before, After }`, after its host check: a Secret sent to
/// a host its setting does not list is refused (`h7/denied`) before
/// anything is sent. Anything else is passed on for the generated code to
/// check.
fn split_headers(
    lua: &Lua,
    headers: &Value,
    url: &str,
    allows: &(dyn Fn(&str, &str) -> bool + Send + Sync),
    denied: &'static str,
) -> mlua::Result<(Value, Value)> {
    let Value::Table(list) = headers else {
        return Ok((headers.clone(), Value::Nil));
    };
    let plain = lua.create_table()?;
    let secret = lua.create_table()?;
    for item in list.clone().sequence_values::<Value>() {
        let item = item?;
        let handle = match &item {
            Value::Table(h) => match h.raw_get::<Value>("Value")? {
                Value::UserData(ud) => ud
                    .borrow::<Secret>()
                    .ok()
                    .map(|s| (h.clone(), Secret::clone(&s))),
                _ => None,
            },
            _ => None,
        };
        let Some((h, s)) = handle else {
            plain.raw_push(item)?;
            continue;
        };
        if !allows(&s.key, url) {
            return Err(thrown(
                h7_errors::Code::new(denied),
                format!(
                    "the secret setting {} may not be sent to this URL: it is not in the setting's hosts",
                    s.key
                ),
            ));
        }
        let entry = lua.create_table()?;
        entry.raw_set("Name", h.raw_get::<Value>("Name")?)?;
        entry.raw_set("Key", s.stored)?;
        entry.raw_set("Before", s.before)?;
        entry.raw_set("After", s.after)?;
        secret.raw_push(entry)?;
    }
    Ok((Value::Table(plain), Value::Table(secret)))
}
