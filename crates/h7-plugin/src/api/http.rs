//! `h7.http.request`: an HTTP request the server makes for the plugin.
//!
//! The URL is checked against the plugin's `net` grant before anything is sent. The request
//! then runs on the server runtime's blocking pool (`h7_server::http::send`), which checks
//! every redirect hop against the same grant. Per plugin: at most `HTTP_MAX_CONCURRENT` at once
//! (a slot is given back when the blocking job ends, not when the caller stops waiting, so a
//! plugin cannot pile up abandoned requests), at most `HTTP_PER_MINUTE` per minute.
//!
//! Not while `init.luau` runs: a load has a 2 s budget and must not depend on another
//! machine; a plugin makes its requests from a command, a hook, a timer or a task.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use h7_protocol::net::allows;
use h7_server::http::{self, HttpError, HttpLimits, HttpRequest, HttpResponse, METHODS, Target};
use mlua::{IntoLua, Lua, Table, Value};

use super::sessions::{field, text_arg, whole_number};
use super::{ApiContext, host_async_reply};
use crate::error::{ErrorCode, HostError};
use crate::limits::{
    HTTP_DEFAULT_TIMEOUT, HTTP_HEADER_BYTES, HTTP_MAX_CONCURRENT, HTTP_MAX_HEADERS,
    HTTP_MAX_REDIRECTS, HTTP_MAX_REQUEST_BYTES, HTTP_MAX_RESPONSE_BYTES, HTTP_MAX_TIMEOUT,
    HTTP_PER_MINUTE,
};

const LIMITS: HttpLimits = HttpLimits {
    max_response: HTTP_MAX_RESPONSE_BYTES,
    max_request: HTTP_MAX_REQUEST_BYTES,
    max_redirects: HTTP_MAX_REDIRECTS,
};

/// What `h7.http` keeps between calls of one plugin.
#[derive(Default)]
pub struct HttpState {
    /// Requests whose blocking job has not ended.
    running: Arc<AtomicUsize>,
    /// When the requests of the last minute started.
    recent: RefCell<VecDeque<Instant>>,
}

/// One of the `HTTP_MAX_CONCURRENT` slots, held by the blocking job.
pub(crate) struct Slot(Arc<AtomicUsize>);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::AcqRel);
    }
}

fn limit(message: String) -> HostError {
    HostError::new(ErrorCode::Limit, message)
}

impl HttpState {
    /// Only the plugin thread takes slots, so the check and the increment cannot race.
    pub(crate) fn try_slot(&self) -> Result<Slot, HostError> {
        if self.running.load(Ordering::Acquire) >= HTTP_MAX_CONCURRENT {
            return Err(limit(format!(
                "h7.http.request: at most {HTTP_MAX_CONCURRENT} requests at once"
            )));
        }
        self.running.fetch_add(1, Ordering::AcqRel);
        Ok(Slot(Arc::clone(&self.running)))
    }

    pub(crate) fn note_request(&self, now: Instant) -> Result<(), HostError> {
        let mut recent = self.recent.borrow_mut();
        while recent
            .front()
            .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60))
        {
            recent.pop_front();
        }
        if recent.len() >= HTTP_PER_MINUTE {
            return Err(limit(format!(
                "h7.http.request: at most {HTTP_PER_MINUTE} requests per minute"
            )));
        }
        recent.push_back(now);
        Ok(())
    }
}

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &["http"];

fn invalid(message: impl std::fmt::Display) -> HostError {
    HostError::invalid_argument(format!("h7.http.request: {message}"))
}

/// The response, as the plugin gets it: header names in lower case, repeats joined by ", ".
struct Reply(HttpResponse);

impl IntoLua for Reply {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        let response = self.0;
        let table = lua.create_table()?;
        table.set("status", response.status)?;
        let mut joined: BTreeMap<String, String> = BTreeMap::new();
        for (name, value) in response.headers {
            joined
                .entry(name.to_ascii_lowercase())
                .and_modify(|v| {
                    v.push_str(", ");
                    v.push_str(&value);
                })
                .or_insert(value);
        }
        let headers = lua.create_table()?;
        for (name, value) in joined {
            headers.set(name, value)?;
        }
        table.set("headers", headers)?;
        table.set("body", lua.create_string(&response.body)?)?;
        table.set("url", response.url)?;
        Ok(Value::Table(table))
    }
}

fn host_error(error: HttpError) -> HostError {
    let code = match &error {
        HttpError::Refused(_) => ErrorCode::PermissionDenied,
        HttpError::Invalid(_) => ErrorCode::InvalidArgument,
        HttpError::Timeout => ErrorCode::Timeout,
        HttpError::TooLarge(_) => ErrorCode::Limit,
        HttpError::Failed(_) => ErrorCode::Failed,
    };
    HostError::new(code, format!("h7.http.request: {error}"))
}

/// The request from its Luau table, checked; nothing is sent here.
fn request_of(value: &Value) -> Result<HttpRequest, HostError> {
    let Value::Table(table) = value else {
        return Err(invalid(
            "request is a table { method, url, headers, body, timeout }",
        ));
    };
    let t = Some(table.clone());
    let method = match field(&t, "method") {
        Value::Nil => "GET".to_owned(),
        v => text_arg(&v, "h7.http.request: method")?.to_ascii_uppercase(),
    };
    if !METHODS.contains(&method.as_str()) {
        return Err(invalid(format!(
            "method must be one of {}",
            METHODS.join(", ")
        )));
    }
    let url = match field(&t, "url") {
        Value::Nil => return Err(invalid("url is required")),
        v => text_arg(&v, "h7.http.request: url")?,
    };
    let headers = match field(&t, "headers") {
        Value::Nil => Vec::new(),
        Value::Table(h) => {
            let mut list = Vec::new();
            let mut bytes = 0;
            for pair in h.pairs::<Value, Value>() {
                let (name, value) = pair.map_err(invalid)?;
                let name = text_arg(&name, "h7.http.request: a header name")?;
                let value = text_arg(&value, &format!("h7.http.request: header {name}"))?;
                bytes += name.len() + value.len();
                list.push((name, value));
            }
            if list.len() > HTTP_MAX_HEADERS || bytes > HTTP_HEADER_BYTES {
                return Err(limit(format!(
                    "h7.http.request: at most {HTTP_MAX_HEADERS} headers and {HTTP_HEADER_BYTES} bytes of them"
                )));
            }
            list.sort();
            list
        }
        _ => return Err(invalid("headers is a table of name = value strings")),
    };
    let body = match field(&t, "body") {
        Value::Nil => None,
        Value::String(s) => {
            let bytes = s.as_bytes().to_vec();
            if bytes.len() > HTTP_MAX_REQUEST_BYTES {
                return Err(limit(format!(
                    "h7.http.request: the body is at most {HTTP_MAX_REQUEST_BYTES} bytes"
                )));
            }
            Some(bytes)
        }
        _ => return Err(invalid("body is a string")),
    };
    if body.is_some() && (method == "GET" || method == "HEAD") {
        return Err(invalid(format!("a {method} request has no body")));
    }
    let timeout = match field(&t, "timeout") {
        Value::Nil => HTTP_DEFAULT_TIMEOUT,
        v => whole_number(&v)
            .map(Duration::from_millis)
            .filter(|d| !d.is_zero() && *d <= HTTP_MAX_TIMEOUT)
            .ok_or_else(|| {
                invalid(format!(
                    "timeout is a number of milliseconds, 1 to {}",
                    HTTP_MAX_TIMEOUT.as_millis()
                ))
            })?,
    };
    Ok(HttpRequest {
        method,
        url,
        headers,
        body,
        timeout,
    })
}

/// Everything checked on the plugin thread, in this order: the load, the arguments, the
/// grant, the rate, a slot.
fn prepare(cx: &ApiContext, value: &Value) -> Result<(HttpRequest, Slot), HostError> {
    if cx.registry.borrow().open {
        return Err(invalid(
            "cannot run while init.luau runs; call it from a command, a hook, a timer or a task",
        ));
    }
    let request = request_of(value)?;
    let (_, target) = http::parse_url(&request.url).map_err(host_error)?;
    cx.grants.net(&target.scheme, &target.host, target.port)?;
    cx.ext.http.note_request(Instant::now())?;
    let slot = cx.ext.http.try_slot()?;
    Ok((request, slot))
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let c = Rc::clone(cx);
    raw.set(
        "http_request",
        host_async_reply(lua, move |_lua, value: Value| {
            let prepared = prepare(&c, &value);
            let rules = c.grants.net_host_rules();
            let runtime = c.link.as_ref().map(|link| link.runtime.clone());
            async move {
                let (request, slot) = prepared?;
                let job = move || {
                    let _slot = slot; // given back when this job ends
                    let allow = |t: &Target| {
                        allows(&rules, &t.scheme, &t.host, t.port)
                            .map_err(|refusal| refusal.to_string())
                    };
                    http::send(&request, LIMITS, &allow)
                };
                // The server runtime's pool: a stopping plugin thread never waits for a request.
                // Without a server (unit tests), the plugin thread's own pool.
                let joined = match runtime {
                    Some(runtime) => runtime.spawn_blocking(job).await,
                    None => tokio::task::spawn_blocking(job).await,
                };
                match joined {
                    Ok(Ok(response)) => Ok(Reply(response)),
                    Ok(Err(error)) => Err(host_error(error)),
                    Err(error) => Err(HostError::new(ErrorCode::Internal, error.to_string())),
                }
            }
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::Path;
    use std::time::{Duration, Instant};

    use h7_protocol::plugin::PermissionSet;
    use h7_server::http::test_server::TestServer;

    use super::*;
    use crate::permissions::Grants;
    use crate::test_util::{TestState, on_plugin_thread};

    fn grants(net: &[String]) -> Grants {
        Grants::new(
            "test-plugin",
            Path::new("/p"),
            PermissionSet {
                net: net.to_vec(),
                ..Default::default()
            },
        )
    }

    fn texts(values: mlua::MultiValue) -> Vec<String> {
        values.into_iter().map(|v| v.to_string().unwrap()).collect()
    }

    #[test]
    fn a_request_to_a_listed_host() {
        let server = TestServer::start();
        let (rule, url) = (format!("127.0.0.1:{}", server.port), server.url("/hello"));
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants(&[rule]), None);
            let out = st
                .run(
                    &format!(
                        r#"local r = h7.http.request{{ url = "{url}" }}
                           return r.status, r.body, r.headers["x-test"], r.url, h7.has("http")"#
                    ),
                    Duration::from_secs(10),
                )
                .await
                .unwrap();
            assert_eq!(texts(out), ["200", "hi", "a, b", url.as_str(), "true"]);
        });
    }

    #[test]
    fn method_headers_body_and_timeout_are_passed_on() {
        let server = TestServer::start();
        let (rule, url) = (format!("127.0.0.1:{}", server.port), server.url("/echo"));
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants(&[rule]), None);
            let out = st
                .run(
                    &format!(
                        r#"local r = h7.http.request{{ method = "put", url = "{url}",
                               headers = {{ ["X-Token"] = "t" }}, body = "b\0y", timeout = 5000 }}
                           return r.body"#
                    ),
                    Duration::from_secs(10),
                )
                .await
                .unwrap();
            let body = texts(out).remove(0);
            assert!(
                body.starts_with("PUT /echo\n") && body.contains("x-token: t\n"),
                "{body:?}"
            );
            assert!(
                body.ends_with("\n\nb\0y"),
                "binary bodies pass unchanged: {body:?}"
            );
        });
    }

    #[test]
    fn unlisted_hosts_and_plain_http_are_refused_before_connecting() {
        let server = TestServer::start();
        let url = server.url("/hello");
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants(&["example.com".into()]), None);
            let out = st
                .run(
                    &format!(
                        r#"local _, a = pcall(h7.http.request, {{ url = "{url}" }})
                           local _, b = pcall(h7.http.request, {{ url = "http://example.com/" }})
                           return a.code, a.message, b.code, b.message"#
                    ),
                    Duration::from_secs(10),
                )
                .await
                .unwrap();
            let t = texts(out);
            assert_eq!(t[0], "permission_denied");
            assert!(
                t[1].starts_with("plugin test-plugin may not connect to http://127.0.0.1:"),
                "{}",
                t[1]
            );
            assert!(t[1].contains("not in the plugin's net list"), "{}", t[1]);
            assert_eq!(t[2], "permission_denied");
            assert!(t[3].contains("needs https"), "{}", t[3]);
        });
        assert_eq!(server.hits(), 0);
    }

    #[test]
    fn bad_arguments_are_invalid() {
        on_plugin_thread(|| async {
            let st = TestState::with_parts(grants(&["example.com".into()]), None);
            for (call, needle) in [
                ("h7.http.request()", "request is a table"),
                ("h7.http.request{}", "url is required"),
                (
                    r#"h7.http.request{ url = "https://example.com", method = "TRACE" }"#,
                    "method must be one of",
                ),
                (
                    r#"h7.http.request{ url = "https://example.com", headers = { a = 1 } }"#,
                    "header",
                ),
                (
                    r#"h7.http.request{ url = "https://example.com", headers = "x" }"#,
                    "headers is a table",
                ),
                (
                    r#"h7.http.request{ url = "https://example.com", body = 3, method = "POST" }"#,
                    "body is a string",
                ),
                (
                    r#"h7.http.request{ url = "https://example.com", timeout = 0 }"#,
                    "timeout",
                ),
                (
                    r#"h7.http.request{ url = "https://example.com", timeout = 120001 }"#,
                    "timeout",
                ),
                (
                    r#"h7.http.request{ url = "https://example.com", body = "x" }"#,
                    "has no body",
                ),
                (
                    r#"h7.http.request{ url = "ftp://example.com" }"#,
                    "only http and https",
                ),
            ] {
                let out = st
                    .run(&format!("local _, e = pcall(function() return {call} end) return e.code, e.message"), Duration::from_secs(5))
                    .await
                    .unwrap();
                let t = texts(out);
                assert_eq!(t[0], "invalid_argument", "{call}: {t:?}");
                assert!(t[1].contains(needle), "{call}: {t:?}");
            }
        });
    }

    #[test]
    fn no_request_while_the_plugin_loads() {
        on_plugin_thread(|| async {
            let st = TestState::with_parts(grants(&["example.com".into()]), None);
            st.open_registry();
            let out = st
                .run(
                    r#"local _, e = pcall(h7.http.request, { url = "https://example.com/" }) return e.code, e.message"#,
                    Duration::from_secs(5),
                )
                .await
                .unwrap();
            let t = texts(out);
            assert_eq!(t[0], "invalid_argument");
            assert!(t[1].contains("while init.luau runs"), "{t:?}");
        });
    }

    #[test]
    fn concurrency_slots_come_back_when_the_job_ends() {
        let state = HttpState::default();
        let slots: Vec<Slot> = (0..HTTP_MAX_CONCURRENT)
            .map(|_| state.try_slot().unwrap())
            .collect();
        let full = state.try_slot().err().unwrap();
        assert_eq!(full.code, ErrorCode::Limit);
        assert_eq!(
            full.message,
            format!("h7.http.request: at most {HTTP_MAX_CONCURRENT} requests at once")
        );
        drop(slots);
        assert!(state.try_slot().is_ok());
    }

    #[test]
    fn requests_per_minute_are_limited() {
        let state = HttpState::default();
        let start = Instant::now();
        for _ in 0..HTTP_PER_MINUTE {
            state.note_request(start).unwrap();
        }
        assert_eq!(
            state.note_request(start).unwrap_err().code,
            ErrorCode::Limit
        );
        assert!(state.note_request(start + Duration::from_secs(61)).is_ok());
    }
}
