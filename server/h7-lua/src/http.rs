//! `h7.http`: HTTP requests for a plugin whose manifest declares
//! `[permissions] network = { hosts = [...], why = "..." }`.
//!
//! `h7.http.request{url, method, headers, body, timeout_ms, max_bytes}`,
//! `h7.http.get(url, opts)` and `h7.http.post(url, body, opts)` each
//! return a future of `{status, headers, body, url, json}` or of an
//! `h7/net_*` error. A 4xx or 5xx is a response, not an error. H7 checks
//! every host before connecting (the server's `net.rs`), so the plugin
//! never reaches a host it did not declare.
//!
//! The first request asks the user once about every declared host; the
//! answer is kept as `network:<host>` grants. A host the user was not
//! asked about yet (an update added it) asks again for the new ones.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use h7_protocol::PickOption;
use mlua::{Lua, Table, Value};

use crate::error::{Code, H7Error, bad_argument};
use crate::secret::{self, Secret};
use crate::task::{FutureState, LuaFuture};
use crate::{PluginId, Registry, api, json, task};

/// The default and largest time a request may take, redirects included.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// A handler that awaits the request has 60 s in all (`task::WALL`).
pub const MAX_TIMEOUT: Duration = Duration::from_secs(60);
/// The default and largest body a response may have, after decoding.
pub const DEFAULT_MAX_BYTES: u64 = 8 << 20;
pub const MAX_BYTES: u64 = 32 << 20;

/// A request a plugin made, its arguments checked for type. H7 checks the
/// rest (hosts, headers it owns) before sending.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpRequest {
    /// Uppercase: GET, POST, PUT, PATCH, DELETE or HEAD.
    pub method: String,
    pub url: String,
    pub headers: Vec<HttpHeader>,
    pub body: Option<Vec<u8>>,
    pub timeout: Duration,
    pub max_bytes: u64,
}

/// One request header.
#[derive(Debug, Clone, PartialEq)]
pub struct HttpHeader {
    pub name: String,
    pub value: String,
    /// For a secret's value, the hosts it may go to.
    pub secret: Option<Vec<String>>,
}

/// What came back.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct HttpResponse {
    pub status: u16,
    /// Lowercase names.
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    /// The URL that answered, after redirects.
    pub url: String,
}

/// Starts request `id` for a plugin, whose declared hosts are given; the
/// result comes back through [`crate::Scripts::fetched`] with the same id.
/// An error means it never started (too many requests, a bad header).
pub type StartFetch = Arc<
    dyn Fn(u64, &PluginId, Vec<String>, HttpRequest) -> std::result::Result<(), H7Error>
        + Send
        + Sync,
>;

/// Whether the user let a plugin reach a host.
pub type HostAllowed = Arc<dyn Fn(&PluginId, &str) -> bool + Send + Sync>;
/// Lets a plugin reach these hosts, from now on.
pub type AllowHosts = Arc<dyn Fn(&PluginId, &[String]) + Send + Sync>;

/// What lets plugins reach the network: whether the user let a plugin
/// reach a host, letting it reach its declared ones, and starting a
/// request.
#[derive(Clone)]
pub struct NetAccess {
    pub allowed: HostAllowed,
    pub allow: AllowHosts,
    pub start: StartFetch,
}

/// A request waiting for its answer, or for the user's.
pub(crate) struct Waiting {
    pub owner: Rc<PluginId>,
    pub state: Rc<RefCell<FutureState>>,
}

/// `h7.http`.
pub(crate) fn table(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    access: Option<NetAccess>,
) -> mlua::Result<Table> {
    let http = lua.create_table()?;
    let (r, owner, a) = (Rc::clone(registry), Rc::clone(id), access.clone());
    http.set(
        "request",
        lua.create_function(move |lua, spec: Table| {
            let request = parse(lua, &r, &owner, &spec, None, None)?;
            fetch(lua, &r, &owner, a.as_ref(), request)
        })?,
    )?;
    let (r, owner, a) = (Rc::clone(registry), Rc::clone(id), access.clone());
    http.set(
        "get",
        lua.create_function(move |lua, (url, opts): (String, Option<Table>)| {
            let spec = opts.map_or_else(|| lua.create_table(), Ok)?;
            let request = parse(lua, &r, &owner, &spec, Some(url), Some(("GET", None)))?;
            fetch(lua, &r, &owner, a.as_ref(), request)
        })?,
    )?;
    let (r, owner, a) = (Rc::clone(registry), Rc::clone(id), access);
    http.set(
        "post",
        lua.create_function(
            move |lua, (url, body, opts): (String, Value, Option<Table>)| {
                let spec = opts.map_or_else(|| lua.create_table(), Ok)?;
                let request = parse(
                    lua,
                    &r,
                    &owner,
                    &spec,
                    Some(url),
                    Some(("POST", Some(body))),
                )?;
                fetch(lua, &r, &owner, a.as_ref(), request)
            },
        )?,
    )?;
    Ok(http)
}

/// The request a Lua table describes. `url` and `fixed` (the method and
/// the body) come from `get` and `post`, which take them as arguments.
fn parse(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &PluginId,
    spec: &Table,
    url: Option<String>,
    fixed: Option<(&str, Option<Value>)>,
) -> mlua::Result<HttpRequest> {
    let url = match url {
        Some(url) => url,
        None => spec
            .get::<Option<String>>("url")?
            .ok_or_else(|| bad_argument("h7.http.request needs a url"))?,
    };
    let (method, body) = match fixed {
        Some((method, body)) => (method.to_string(), body.unwrap_or(Value::Nil)),
        None => {
            let method = spec.get::<Option<String>>("method")?;
            let method = method.unwrap_or_else(|| "GET".into()).to_ascii_uppercase();
            (method, spec.get::<Value>("body")?)
        }
    };
    let mut headers = Vec::new();
    if let Some(table) = spec.get::<Option<Table>>("headers")? {
        for pair in table.pairs::<String, Value>() {
            let (name, value) = pair?;
            headers.push(header(&registry.borrow(), id, name, value)?);
        }
    }
    // Headers in a stable order, as the table gave them in none.
    headers.sort_by(|a, b| {
        a.name
            .to_ascii_lowercase()
            .cmp(&b.name.to_ascii_lowercase())
    });
    let body = match body {
        Value::Nil => None,
        Value::String(text) => Some(text.as_bytes().to_vec()),
        Value::Table(_) => {
            let data =
                json::encode(lua, &body).map_err(|e| bad_argument(format!("h7.http body: {e}")))?;
            let has_type = (headers.iter()).any(|h| h.name.eq_ignore_ascii_case("content-type"));
            if !has_type {
                headers.push(HttpHeader {
                    name: "Content-Type".into(),
                    value: "application/json".into(),
                    secret: None,
                });
            }
            Some(serde_json::to_vec(&data).map_err(|e| bad_argument(e.to_string()))?)
        }
        _ => return Err(bad_argument("h7.http body is a string or a table")),
    };
    let timeout = spec
        .get::<Option<f64>>("timeout_ms")?
        .filter(|ms| ms.is_finite() && *ms > 0.0)
        .map(|ms| Duration::from_secs_f64(ms.min(MAX_TIMEOUT.as_millis() as f64) / 1000.0))
        .unwrap_or(DEFAULT_TIMEOUT);
    let max_bytes = spec
        .get::<Option<f64>>("max_bytes")?
        .filter(|n| n.is_finite() && *n >= 0.0)
        .map(|n| (n as u64).min(MAX_BYTES))
        .unwrap_or(DEFAULT_MAX_BYTES);
    Ok(HttpRequest {
        method,
        url,
        headers,
        body,
        timeout,
        max_bytes,
    })
}

/// One header from the table: a string, or a secret of plugin `id`
/// (`h7.settings.<key>`), whose value H7 reads now and sends only to its
/// hosts.
fn header(r: &Registry, id: &PluginId, name: String, value: Value) -> mlua::Result<HttpHeader> {
    let secret = match value {
        Value::String(text) => {
            return Ok(HttpHeader {
                name,
                value: text.to_str()?.to_string(),
                secret: None,
            });
        }
        Value::UserData(data) => data.borrow::<Secret>().map(|s| Secret::clone(&s)).ok(),
        _ => None,
    };
    let Some(secret) = secret else {
        return Err(bad_argument(format!(
            "h7.http header {name}: a header's value is a string or a secret"
        )));
    };
    if secret.owner != *id {
        return Err(bad_argument(format!(
            "h7.http header {name}: the secret is the {} plugin's",
            secret.owner.label()
        )));
    }
    if secret.hosts.is_empty() {
        return Err(bad_argument(format!(
            "h7.http header {name}: the setting {} lists no hosts, so its value is never sent",
            secret.key
        )));
    }
    let value = (r.setup.core.as_ref())
        .and_then(|core| secret::value(core.h7_home(), &secret.owner.name, &secret.key))
        .ok_or_else(|| {
            bad_argument(format!(
                "h7.http header {name}: the secret {} is not set",
                secret.key
            ))
        })?;
    Ok(HttpHeader {
        name,
        value: secret.fill(&value),
        secret: Some(secret.hosts),
    })
}

/// The hosts plugin `id` declares in its manifest, or the error for one
/// that declares none.
fn declared(r: &Registry, id: &PluginId) -> mlua::Result<Vec<String>> {
    let hosts = (r.settings.plugins.get(&id.name))
        .filter(|(m, _)| m.schema >= 2)
        .and_then(|(m, _)| m.permissions.network.as_ref())
        .map(|listed| listed.items.clone())
        .unwrap_or_default();
    if hosts.is_empty() {
        return Err(bad_argument(format!(
            "h7.http is only for plugins that ask for it: add `network = {{ hosts = [\"api.example.com\"], why = \"...\" }}` under [permissions] in {}'s plugin.toml",
            id.name
        )));
    }
    Ok(hosts)
}

/// Starts `request` for plugin `id` once the user lets it reach its
/// hosts, and returns the future of its response.
fn fetch(
    lua: &Lua,
    registry: &Rc<RefCell<Registry>>,
    id: &Rc<PluginId>,
    access: Option<&NetAccess>,
    request: HttpRequest,
) -> mlua::Result<LuaFuture> {
    let hosts = declared(&registry.borrow(), id)?;
    api::acting_owner(&registry.borrow(), id, "h7.http")?;
    let state = FutureState::new();
    let future = LuaFuture {
        state: Rc::clone(&state),
        registry: Rc::clone(registry),
    };
    registry.borrow_mut().track(id, &state);
    let waiting = Waiting {
        owner: Rc::clone(id),
        state,
    };
    let Some(access) = access.cloned() else {
        let error = H7Error::new(Code::Unavailable, "no network here");
        fail(lua, &mut registry.borrow_mut(), &waiting, &error)?;
        return Ok(future);
    };
    let mut r = registry.borrow_mut();
    let unasked: Vec<String> = (hosts.iter())
        .filter(|h| !(access.allowed)(id, h))
        .cloned()
        .collect();
    if unasked.is_empty() {
        start(lua, &mut r, &access, hosts, request, waiting)?;
        return Ok(future);
    }
    if r.consent.denied(id, "network") {
        refuse(lua, &mut r, &waiting)?;
        return Ok(future);
    }
    if let Some(queue) = r.net_asking.get_mut(&id.name) {
        queue.push((request, waiting));
        api::ask_again(&mut r, id, "network");
        return Ok(future);
    }
    let title = format!(
        "Let the {} plugin reach {} over the network?",
        id.label(),
        api::and_list(&unasked)
    );
    let options = vec![
        PickOption {
            label: "Allow".into(),
            description: Some(
                "it may send requests to these hosts from now on (saved in config.toml)".into(),
            ),
            current: None,
        },
        PickOption {
            label: "Don't allow".into(),
            description: Some("until H7 restarts".into()),
            current: None,
        },
    ];
    let session = r.session.clone();
    let script = api::script_of(&r, id);
    r.net_asking
        .insert(id.name.clone(), vec![(request, waiting)]);
    let grants = unasked.iter().map(|h| format!("network:{h}")).collect();
    let ui_id = api::ask(&mut r, id, "network", grants, title, options);
    let (reg, owner, asked) = (Rc::clone(registry), Rc::clone(id), ui_id.clone());
    let answered = lua.create_function(move |lua, (index, _ctx): (Option<u64>, Table)| {
        reg.borrow().consent.settle(&asked);
        let queue = (reg.borrow_mut().net_asking.remove(&owner.name)).unwrap_or_default();
        let mut r = reg.borrow_mut();
        if index == Some(1) {
            (access.allow)(&owner, &unasked);
            for (request, waiting) in queue {
                // One the plugin cancelled meanwhile is not sent.
                if waiting.state.borrow().result.is_some() {
                    continue;
                }
                start(lua, &mut r, &access, hosts.clone(), request, waiting)?;
            }
            return Ok(());
        }
        r.consent.deny(&owner, "network");
        for (_, waiting) in queue {
            refuse(lua, &mut r, &waiting)?;
        }
        Ok(())
    })?;
    r.picks.insert(
        ui_id,
        crate::Pick {
            script,
            owner: Rc::clone(id),
            function: answered,
            session,
        },
    );
    Ok(future)
}

fn start(
    lua: &Lua,
    r: &mut Registry,
    access: &NetAccess,
    hosts: Vec<String>,
    request: HttpRequest,
    waiting: Waiting,
) -> mlua::Result<()> {
    let call = crate::next_call_id();
    let owner = Rc::clone(&waiting.owner);
    r.fetches.insert(call, waiting);
    if let Err(error) = (access.start)(call, &owner, hosts, request)
        && let Some(waiting) = r.fetches.remove(&call)
    {
        fail(lua, r, &waiting, &error)?;
    }
    Ok(())
}

fn refuse(lua: &Lua, r: &mut Registry, waiting: &Waiting) -> mlua::Result<()> {
    let error = H7Error::new(
        Code::PermDenied,
        format!(
            "the user did not let {} reach the network",
            waiting.owner.label()
        ),
    );
    fail(lua, r, waiting, &error)
}

fn fail(lua: &Lua, r: &mut Registry, waiting: &Waiting, error: &H7Error) -> mlua::Result<()> {
    let (value, error) = task::failure(lua, error)?;
    task::resolve(r, &waiting.state, value, error);
    Ok(())
}

/// The response as Lua sees it: `{status, headers, body, url}` and a
/// `:json()` method that decodes the body (`(value, nil)` or `(nil,
/// error)`), JSON null as `h7.null`.
pub(crate) fn response(lua: &Lua, response: HttpResponse) -> mlua::Result<Table> {
    let table = lua.create_table()?;
    table.set("status", response.status)?;
    let headers = lua.create_table()?;
    for (name, value) in response.headers {
        headers.set(name, value)?;
    }
    table.set("headers", headers)?;
    table.set("body", lua.create_string(&response.body)?)?;
    table.set("url", response.url)?;
    table.set(
        "json",
        lua.create_function(|lua, this: Table| {
            let body: mlua::LuaString = this.get("body")?;
            let parsed = serde_json::from_slice::<serde_json::Value>(&body.as_bytes());
            match parsed {
                Ok(data) => Ok((json::decode(lua, &data)?, Value::Nil)),
                Err(e) => {
                    let error =
                        H7Error::new(Code::BadArgument, format!("the body is not JSON: {e}"));
                    task::failure(lua, &error)
                }
            }
        })?,
    )?;
    Ok(table)
}
