//! Fs, Secrets, Net, Model and History for v2 plugins: files, secret
//! settings, HTTP, one-off completions and the backends' stored chats.
//!
//! Each host checks the plugin's own declaration: Fs its `read` and
//! `write` paths, Net its `hosts`, Secrets its `secret = true` settings.
//! Net, Model and History work off the plugin's worker and settle a
//! Future.

use std::collections::BTreeMap;
use std::sync::{Arc, mpsc};
use std::time::Duration;

use h7_api::Grant;
use h7_api::error::bad_argument;
use h7_lua::error::H7Error;
use mlua::{Function, Lua, LuaSerdeExt, MetaMethod, Table, UserData, UserDataMethods, Value};

use super::system::{invoking_folder, later, live, raise};
use super::wired::{Core, method, stand_in, table};
use crate::services::api::HistoryHost as _;
use crate::services::fs::{FS_DENIED, FsHost, FsParams};
use crate::services::history::PluginLedger;
use crate::services::model::ledger::{self, Ledger};
use crate::services::model::{Answer, CompleteSpec, ModelInfo};
use crate::services::net::{Body, HeaderValue, Method, NetParams, Request, Response};
use crate::services::secrets::{SecretHandle, SecretSetting};
use crate::services::{Caller, error};

// ---- Fs ----

impl Core {
    fn fs_params(&self, plugin: &str) -> Option<FsParams> {
        let params = self.params_of(plugin, "fs");
        let empty = Vec::new();
        let read = params.get("read").unwrap_or(&empty);
        let write = params.get("write").unwrap_or(&empty);
        FsParams::new(read, write).ok()
    }

    fn net_params(&self, plugin: &str) -> Option<NetParams> {
        let hosts = self.params_of(plugin, "net").remove("hosts")?;
        NetParams::new(&hosts).ok()
    }

    /// Plugin `plugin`'s `secret = true` settings.
    fn secret_settings(&self, plugin: &str) -> Vec<SecretSetting> {
        let settings = self.secrets_of.lock().unwrap_or_else(|e| e.into_inner());
        settings.get(plugin).cloned().unwrap_or_default()
    }
}

/// The secret settings of a manifest's `settings`.
pub(super) fn secret_settings(manifest: &h7_manifest::Manifest) -> Vec<SecretSetting> {
    (manifest.settings.iter())
        .filter(|s| s.secret)
        .map(|s| SecretSetting {
            key: s.key.clone(),
            renamed_from: s.renamed_from.clone(),
            hosts: s.hosts.clone(),
        })
        .collect()
}

fn fs_denied(plugin: &str) -> H7Error {
    error(
        FS_DENIED,
        format!("{plugin} declares no paths: add read or write to [services] fs in plugin.toml"),
    )
}

/// Whether a plugin of tier `tier` may use `$home` in Fs paths, as
/// `token_tiers` in `apis/fs/service.toml` say (spec 9.2).
pub(super) fn home_allowed(tier: h7_api::registry::Tier) -> bool {
    let fs = h7_api::registry::by_key("fs");
    ["read", "write"].iter().all(|name| {
        (fs.and_then(|s| s.param(name)))
            .is_none_or(|param| h7_api::token_allowed(param, "$home", tier))
    })
}

pub(super) fn fs_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let plugin = grant.plugin().to_string();
    let host: FsHost = core.fs.clone();
    let home = home_allowed(grant.tier());
    let with = {
        let core = core.clone();
        let plugin = plugin.clone();
        move || {
            (core.fs_params(&plugin))
                .map(|params| params.home(home))
                .ok_or_else(|| fs_denied(&plugin))
        }
    };
    let (h1, w1, p1) = (host.clone(), with.clone(), plugin.clone());
    let (h2, w2, p2) = (host.clone(), with.clone(), plugin.clone());
    let (h3, w3, p3) = (host.clone(), with.clone(), plugin.clone());
    let (h4, w4, p4) = (host, with, plugin);
    let methods = vec![
        method(lua, "Fs", "Read", move |_, path: String| {
            let read = w1().and_then(|params| h1.read(&Caller::new(&p1), &params, &path));
            Ok(read.ok().flatten())
        })?,
        method(lua, "Fs", "Exists", move |_, path: String| {
            let found = w2().and_then(|params| h2.exists(&Caller::new(&p2), &params, &path));
            Ok(found.unwrap_or(false))
        })?,
        method(lua, "Fs", "List", move |lua, dir: String| {
            let listed = w3().and_then(|params| h3.list(&Caller::new(&p3), &params, &dir));
            let Ok(Some(entries)) = listed else {
                return Ok(Value::Nil);
            };
            let out = lua.create_table()?;
            for e in entries {
                let t = lua.create_table()?;
                t.raw_set("Name", e.name)?;
                t.raw_set("Dir", e.dir)?;
                t.raw_set("Size", e.size as f64)?;
                out.raw_push(t)?;
            }
            Ok(Value::Table(out))
        })?,
        method(
            lua,
            "Fs",
            "Write",
            move |lua, (path, text): (String, String)| {
                // A path outside `write` fails as a full disk does: (false, err).
                let written =
                    w4().and_then(|params| h4.write(&Caller::new(&p4), &params, &path, &text));
                match written.and_then(|inner| inner) {
                    Ok(()) => Ok((true, Value::Nil)),
                    Err(e) => Ok((false, error_table(lua, &e)?)),
                }
            },
        )?,
        method(lua, "Fs", "Join", |_, (dir, path): (String, String)| {
            Ok(FsHost::join(&dir, &path))
        })?,
        method(lua, "Fs", "Parent", |_, path: String| {
            Ok(FsHost::parent(&path))
        })?,
    ];
    table(lua, methods, Vec::new())
}

fn error_table(lua: &Lua, e: &H7Error) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("code", e.code.as_str())?;
    t.raw_set("message", e.message.as_str())?;
    Ok(Value::Table(t))
}

// ---- Secrets ----

/// A `Secret`: the plugin holds the handle, never the value.
#[derive(Clone)]
pub(super) struct Secret(pub SecretHandle);

impl UserData for Secret {
    fn add_methods<M: UserDataMethods<Self>>(methods: &mut M) {
        methods.add_method("Format", |_, this, pattern: String| {
            this.0.format(&pattern).map(Secret).map_err(raise)
        });
        methods.add_meta_method(MetaMethod::ToString, |_, this, ()| {
            Ok(format!("Secret({})", this.0.key))
        });
    }
}

pub(super) fn secrets_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let plugin = grant.plugin().to_string();
    let (c1, p1) = (core.clone(), plugin);
    let (s2, s3) = (core.secrets.clone(), core.secrets.clone());
    let methods = vec![
        method(lua, "Secrets", "Get", move |lua, key: String| {
            let settings = c1.secret_settings(&p1);
            let handle = c1
                .secrets
                .get(&Caller::new(&p1), &settings, &key)
                .map_err(raise)?;
            match handle {
                Some(handle) => Ok(Value::UserData(lua.create_userdata(Secret(handle))?)),
                None => Ok(Value::Nil),
            }
        })?,
        method(
            lua,
            "Secrets",
            "Redact",
            move |_, (text, extra): (String, Option<Vec<String>>)| {
                s2.redact(&text, &extra.unwrap_or_default()).map_err(raise)
            },
        )?,
        method(lua, "Secrets", "NamesIn", move |_, text: String| {
            s3.names_in(&text).map_err(raise)
        })?,
    ];
    table(lua, methods, Vec::new())
}

// ---- Net ----

/// Net's members, wired by hand below: what apis/net/Net.d.luau declares
/// (a test checks it). There is no generated host trait for Net yet.
const NET_METHODS: [&str; 3] = ["Request", "Get", "Post"];

/// The `Request` fields [`request_of`] reads: Net.d.luau's, all of them.
const REQUEST_FIELDS: [&str; 6] = ["Url", "Method", "Headers", "Body", "TimeoutMs", "MaxBytes"];

/// `Net:Request`'s table as a request.
fn request_of(lua: &Lua, spec: &Table) -> mlua::Result<Request> {
    let [url, method, headers, body, timeout_ms, max_bytes] = REQUEST_FIELDS;
    Ok(Request {
        url: spec.raw_get(url)?,
        method: method_of(spec.raw_get(method)?)?,
        headers: headers_of(spec.raw_get(headers)?)?,
        body: body_of(lua, spec.raw_get(body)?)?,
        timeout_ms: spec.raw_get(timeout_ms)?,
        max_bytes: spec.raw_get(max_bytes)?,
    })
}

fn headers_of(value: Option<Table>) -> mlua::Result<Vec<(String, HeaderValue)>> {
    let Some(table) = value else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for pair in table.pairs::<String, Value>() {
        let (name, value) = pair?;
        let value = match value {
            Value::String(s) => HeaderValue::Text(s.to_str()?.to_string()),
            Value::UserData(ud) => match ud.borrow::<Secret>() {
                Ok(secret) => HeaderValue::Secret(secret.0.clone()),
                Err(_) => {
                    return Err(bad_argument(format!(
                        "header {name} is a string or a Secret"
                    )));
                }
            },
            _ => {
                return Err(bad_argument(format!(
                    "header {name} is a string or a Secret"
                )));
            }
        };
        out.push((name, value));
    }
    out.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(out)
}

/// A table body as H7's JSON codec reads it: `h7:Array()` is `[]`,
/// `h7.null` is `null`, and a value JSON cannot hold fails with its path.
fn body_of(lua: &Lua, value: Value) -> mlua::Result<Option<Body>> {
    Ok(match value {
        Value::Nil => None,
        Value::String(s) => Some(Body::Text(s.to_str()?.to_string())),
        Value::Table(_) => {
            h7_api::glue::check_json_size(&value)?;
            match h7_lua::json::encode(lua, &value) {
                Ok(json) => Some(Body::Json(json)),
                Err(e) => {
                    let mut e = e.to_h7(h7_lua::error::Code::BadArgument);
                    e.message = format!("Body: {}", e.message);
                    return Err(raise(e));
                }
            }
        }
        _ => return Err(bad_argument("Body is a string or a table")),
    })
}

fn method_of(text: Option<String>) -> mlua::Result<Method> {
    Ok(match text.as_deref() {
        None | Some("GET") => Method::Get,
        Some("POST") => Method::Post,
        Some("PUT") => Method::Put,
        Some("PATCH") => Method::Patch,
        Some("DELETE") => Method::Delete,
        Some("HEAD") => Method::Head,
        Some(other) => {
            return Err(bad_argument(format!(
                "Method is GET, POST, PUT, PATCH, DELETE or HEAD, not {other:?}"
            )));
        }
    })
}

/// The JSON parse a Response's `Json` gives.
fn json_function(lua: &Lua) -> mlua::Result<Function> {
    lua.create_function(|lua, this: Table| {
        let body: mlua::LuaString = this.raw_get("Body")?;
        match serde_json::from_slice::<serde_json::Value>(&body.as_bytes()) {
            Ok(json) => Ok((lua.to_value(&json)?, Value::Nil)),
            Err(e) => {
                let err = error("h7/json", format!("the body is not JSON: {e}"));
                Ok((Value::Nil, error_table(lua, &err)?))
            }
        }
    })
}

fn response_value(lua: &Lua, r: Response) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("Status", r.status)?;
    let headers = lua.create_table()?;
    for (k, v) in r.headers {
        headers.raw_set(k, v)?;
    }
    t.raw_set("Headers", headers)?;
    t.raw_set("Body", lua.create_string(&r.body)?)?;
    t.raw_set("Url", r.url)?;
    t.raw_set("Json", json_function(lua)?)?;
    Ok(Value::Table(t))
}

/// Sends `request` for the plugin, as a Future of its Response.
fn send(lua: &Lua, core: &Core, plugin: &str, request: Request) -> mlua::Result<Value> {
    let params = core.net_params(plugin).ok_or_else(|| {
        raise(error(
            crate::services::net::HOST_DENIED,
            format!("{plugin} declares no hosts: add net = {{ hosts = [...] }} to [services]"),
        ))
    })?;
    let (host, caller) = (core.net.clone(), Caller::new(plugin));
    later(
        lua,
        &core.me,
        plugin,
        move || {
            let (tx, rx) = mpsc::channel();
            host.request(
                &caller,
                &params,
                request,
                Box::new(move |result| {
                    let _ = tx.send(result);
                }),
            )?;
            rx.recv_timeout(Duration::from_secs(120))
                .unwrap_or_else(|_| Err(error("h7/net_timeout", "no answer in time")))
        },
        response_value,
    )
}

pub(super) fn net_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let plugin = grant.plugin().to_string();
    let (c1, p1) = (core.clone(), plugin.clone());
    let (c2, p2) = (core.clone(), plugin.clone());
    let (c3, p3) = (core.clone(), plugin);
    let methods = vec![
        method(lua, "Net", NET_METHODS[0], move |lua, spec: Table| {
            send(lua, &c1, &p1, request_of(lua, &spec)?)
        })?,
        method(
            lua,
            "Net",
            NET_METHODS[1],
            move |lua, (url, headers): (String, Option<Table>)| {
                let request = Request {
                    url,
                    headers: headers_of(headers)?,
                    ..Request::default()
                };
                send(lua, &c2, &p2, request)
            },
        )?,
        method(
            lua,
            "Net",
            NET_METHODS[2],
            move |lua, (url, body, headers): (String, Value, Option<Table>)| {
                let request = Request {
                    url,
                    method: Method::Post,
                    headers: headers_of(headers)?,
                    body: body_of(lua, body)?,
                    ..Request::default()
                };
                send(lua, &c3, &p3, request)
            },
        )?,
    ];
    table(lua, methods, Vec::new())
}

// ---- Model ----

fn answer_value(lua: &Lua, a: Answer) -> mlua::Result<Value> {
    let t = lua.create_table()?;
    t.raw_set("Text", a.text)?;
    t.raw_set("Model", a.model)?;
    t.raw_set("InputTokens", a.input_tokens as f64)?;
    t.raw_set("OutputTokens", a.output_tokens as f64)?;
    t.raw_set("CostUsd", a.cost_usd)?;
    Ok(Value::Table(t))
}

fn models_value(lua: &Lua, list: &[ModelInfo]) -> mlua::Result<Value> {
    let out = lua.create_table()?;
    for m in list {
        let t = lua.create_table()?;
        t.raw_set("Id", m.id.as_str())?;
        t.raw_set("Alias", m.alias.as_deref())?;
        t.raw_set("Label", m.label.as_str())?;
        t.raw_set("Backend", m.backend.as_str())?;
        out.raw_push(t)?;
    }
    Ok(Value::Table(out))
}

/// The thread id of the Session handle a command or key runs for.
fn invoking_session(lua: &Lua) -> mlua::Result<Option<String>> {
    let session: Value = lua.named_registry_value(super::views::INVOKING)?;
    Ok(crate::services::sessions::SessionsService::id_of(
        lua, &session,
    ))
}

pub(super) fn model_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let plugin = grant.plugin().to_string();
    let (c1, p1) = (core.clone(), plugin.clone());
    let (c2, p2) = (core.clone(), plugin);
    let methods = vec![
        method(lua, "Model", "Complete", move |lua, spec: Table| {
            let host = c1
                .model()
                .map_err(|why| raise(error("h7/unavailable", why)))?;
            let spec = CompleteSpec {
                prompt: spec
                    .raw_get::<Option<String>>("Prompt")?
                    .unwrap_or_default(),
                system: spec.raw_get("System")?,
                model: spec.raw_get("Model")?,
                backend: spec.raw_get("Backend")?,
                max_tokens: spec.raw_get("MaxTokens")?,
                timeout_ms: spec.raw_get("TimeoutMs")?,
            };
            let mut caller = Caller::new(&p1);
            caller.thread = invoking_folder(lua, &c1)?;
            let session = invoking_session(lua)?;
            later(
                lua,
                &c1.me,
                &p1,
                move || host.complete(&caller, session.as_deref(), spec),
                answer_value,
            )
        })?,
        method(lua, "Model", "List", move |lua, ()| {
            let host = c2
                .model()
                .map_err(|why| raise(error("h7/unavailable", why)))?;
            live(lua, &c2, &p2, host.list(), |lua, list| {
                models_value(lua, list)
            })
        })?,
    ];
    table(lua, methods, Vec::new())
}

/// Model's ledger, as History's PluginUsage reads it.
pub(super) struct ModelLedger(pub Ledger);

impl PluginLedger for ModelLedger {
    fn rows(&self, since_ms: Option<u64>) -> Vec<crate::services::history::PluginUsageRow> {
        let since = since_ms.map(|ms| ledger::day(ms / 1000));
        let rows = self.0.read().unwrap_or_default();
        // One row a day, plugin and model, whatever the backend or origin.
        let mut sums: BTreeMap<(String, String, String), crate::services::history::PluginUsageRow> =
            BTreeMap::new();
        for row in rows {
            if since.as_ref().is_some_and(|since| row.day < *since) {
                continue;
            }
            let key = (row.day.clone(), row.plugin.clone(), row.model.clone());
            let sum = sums
                .entry(key)
                .or_insert_with(|| crate::services::history::PluginUsageRow {
                    day: row.day.clone(),
                    plugin: row.plugin.clone(),
                    model: row.model.clone(),
                    calls: 0,
                    input_tokens: 0,
                    output_tokens: 0,
                    cost_usd: 0.0,
                });
            sum.calls += row.calls;
            sum.input_tokens += row.input_tokens;
            sum.output_tokens += row.output_tokens;
            sum.cost_usd += row.cost_usd.unwrap_or(0.0);
        }
        sums.into_values().collect()
    }
}

// ---- History ----

pub(super) fn history_table(lua: &Lua, grant: &Arc<Grant>, core: &Core) -> mlua::Result<Table> {
    let g = stand_in(grant);
    let h = core.history.clone();
    let (h1, g1) = (h.clone(), g.clone());
    let (h2, g2) = (h.clone(), g.clone());
    let (h3, g3) = (h.clone(), g.clone());
    let (h4, g4) = (h, g);
    let methods = vec![
        method(lua, "History", "Usage", move |lua, opts: Option<Table>| {
            h1.usage(lua, &g1, opts)
        })?,
        method(
            lua,
            "History",
            "PluginUsage",
            move |lua, opts: Option<Table>| h2.plugin_usage(lua, &g2, opts),
        )?,
        method(
            lua,
            "History",
            "Scan",
            move |lua, cursor: Option<String>| h3.scan(lua, &g3, cursor),
        )?,
        method(
            lua,
            "History",
            "Read",
            move |lua, (chat, limit): (String, Option<f64>)| h4.read(lua, &g4, chat, limit),
        )?,
    ];
    table(lua, methods, Vec::new())
}

impl Core {
    /// The Model host, made on first use with the Backends host.
    pub(super) fn model(&self) -> Result<crate::services::model::ModelHost, String> {
        let mut kept = self.model.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(host) = kept.as_ref() {
            return Ok(host.clone());
        }
        let backends = self.backends()?;
        let hub = (self.me.upgrade())
            .and_then(|inner| inner.hub.upgrade())
            .ok_or("the server is stopping")?;
        let program = hub.core.claude_program();
        let home = hub.core.h7_home().to_path_buf();
        let completers: crate::services::model::Completers = Arc::new(move |id: &str| {
            (id == h7_core::backends::DEFAULT).then(|| {
                Arc::new(crate::services::model::ClaudeCompleter {
                    program: program.clone(),
                }) as Arc<dyn crate::services::model::Completer>
            })
        });
        let host = crate::services::model::ModelHost::new(
            &home,
            backends,
            completers,
            self.plan_limits.check(),
        );
        *kept = Some(host.clone());
        Ok(host)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::collections::BTreeSet;

    use super::*;

    fn net_idl() -> String {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../apis/net/Net.d.luau");
        std::fs::read_to_string(path).unwrap()
    }

    /// The names at one tab's depth between `start` and the next `end`.
    fn names(text: &str, start: &str, end: &str) -> BTreeSet<String> {
        let mut inside = false;
        let mut out = BTreeSet::new();
        for line in text.lines() {
            if line == start {
                inside = true;
            } else if inside && line == end {
                break;
            } else if inside && line.starts_with('\t') && !line.starts_with("\t\t") {
                let code = line.trim();
                if code.starts_with("--") {
                    continue;
                }
                let code = code.strip_prefix("function ").unwrap_or(code);
                let stop = code
                    .find(|c: char| !c.is_alphanumeric() && c != '_')
                    .unwrap_or(code.len());
                out.insert(code[..stop].to_string());
            }
        }
        out
    }

    #[test]
    fn the_net_glue_has_the_idls_members_and_request_fields() {
        let idl = net_idl();
        let methods = names(&idl, "declare extern type Net with", "end");
        let wired: BTreeSet<String> = NET_METHODS.iter().map(|m| m.to_string()).collect();
        assert_eq!(methods, wired);
        let fields = names(&idl, "export type Request = {", "}");
        let read: BTreeSet<String> = REQUEST_FIELDS.iter().map(|f| f.to_string()).collect();
        assert_eq!(fields, read);
    }

    #[test]
    fn every_contract_method_is_accepted() {
        for name in ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"] {
            assert_eq!(method_of(Some(name.into())).unwrap().as_str(), name);
        }
        assert_eq!(method_of(None).unwrap(), Method::Get);
        assert!(method_of(Some("BREW".into())).is_err());
    }

    #[test]
    fn a_table_body_goes_through_h7s_json_codec() {
        let lua = Lua::new();
        let empty = lua.create_table().unwrap();
        h7_lua::json::mark_array(&lua, &empty).unwrap();
        let body = body_of(&lua, Value::Table(empty)).unwrap();
        assert_eq!(body, Some(Body::Json(serde_json::json!([]))));
        let object = lua.create_table().unwrap();
        object.raw_set("a", lua.null()).unwrap();
        let body = body_of(&lua, Value::Table(object)).unwrap();
        assert_eq!(body, Some(Body::Json(serde_json::json!({"a": null}))));
        let bad = lua.create_table().unwrap();
        bad.raw_set("f", lua.create_function(|_, ()| Ok(())).unwrap())
            .unwrap();
        let err = body_of(&lua, Value::Table(bad)).unwrap_err().to_string();
        assert!(
            err.contains("h7/bad_argument") && err.contains(" at f"),
            "{err}"
        );
    }
}
