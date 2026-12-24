//! Net: HTTP to the hosts a plugin declares
//! (`net = { version = "^2.0", hosts = [...] }`), and only those.
//!
//! The checks are the server's `net.rs`, unchanged: every hop's host, no
//! private address for a bare or wildcard host, no proxy, credentials
//! dropped on a redirect to another origin, a secret only to its hosts.
//! This file turns a v2 request into one of those and maps the errors to
//! the v2 codes: `h7/net_host_denied`, `h7/net_timeout`,
//! `h7/net_too_large`, `h7/perm_denied` (a secret on its way to a host
//! its setting does not list), `h7/net_failed` (with the finer v1 code
//! under `details.cause`) and `h7/too_many`.

use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Duration;

use h7_lua::error::{Code, H7Error};

use super::secrets::{SecretHandle, SecretsHost};
use super::{Caller, TOO_MANY, bad_argument, error, time_limit};
use crate::net::{self, MAX_TIMEOUT};

pub use crate::net::MAX_BYTES as MOST_BYTES;

pub const HOST_DENIED: &str = "h7/net_host_denied";
pub const TIMEOUT: &str = "h7/net_timeout";
pub const FAILED: &str = "h7/net_failed";
pub const TOO_LARGE: &str = "h7/net_too_large";
pub const PERM_DENIED: &str = "h7/perm_denied";

/// A request's limit when it gives none.
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);
/// The most body a response may have, after decoding, when the request
/// gives no `MaxBytes`. A request may ask for up to [`MOST_BYTES`].
pub const MAX_BYTES: u64 = 8 << 20;

/// The `hosts` parameter, normalized.
#[derive(Debug, Clone, PartialEq)]
pub struct NetParams {
    hosts: Vec<String>,
}

impl NetParams {
    /// The manifest's `hosts`: at least one, each a valid entry.
    pub fn new(hosts: &[String]) -> Result<NetParams, String> {
        if hosts.is_empty() {
            return Err("net needs hosts = [...]".into());
        }
        let hosts = hosts
            .iter()
            .map(|h| h7_manifest::hosts::normalize_host(h))
            .collect::<Result<_, _>>()?;
        Ok(NetParams { hosts })
    }
}

/// `Request.Method`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Method {
    #[default]
    Get,
    Post,
    Put,
    Patch,
    Delete,
    /// Its response has an empty body.
    Head,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Put => "PUT",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
            Method::Head => "HEAD",
        }
    }
}

/// A header's value: text, or a secret H7 fills in when it sends.
#[derive(Debug, Clone, PartialEq)]
pub enum HeaderValue {
    Text(String),
    Secret(SecretHandle),
}

/// `Request.Body`: text, or a table sent as JSON.
#[derive(Debug, Clone, PartialEq)]
pub enum Body {
    Text(String),
    Json(serde_json::Value),
}

/// `Net:Request{...}`.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Request {
    pub url: String,
    pub method: Method,
    pub headers: Vec<(String, HeaderValue)>,
    pub body: Option<Body>,
    pub timeout_ms: Option<f64>,
    /// `MaxBytes`: the largest body to accept. Default [`MAX_BYTES`]; a
    /// larger value is cut to [`MOST_BYTES`].
    pub max_bytes: Option<f64>,
}

/// What came back. A 4xx or 5xx is a response too.
#[derive(Debug, Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    /// Lowercase names.
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    /// The URL that answered, after redirects.
    pub url: String,
}

/// Gets a request's result, on a network worker.
pub type Done = Box<dyn FnOnce(Result<Response, H7Error>) + Send>;

/// The Net host.
#[derive(Clone)]
pub struct NetHost {
    net: Arc<net::Net>,
    secrets: SecretsHost,
}

impl NetHost {
    pub fn new(net: Arc<net::Net>, secrets: SecretsHost) -> NetHost {
        NetHost { net, secrets }
    }

    /// `Net:Request(req)`: `done` gets the response or the error, unless
    /// this returns an error (then the request never started).
    pub fn request(
        &self,
        caller: &Caller,
        params: &NetParams,
        request: Request,
        done: Done,
    ) -> Result<(), H7Error> {
        let request = self.prepare(caller, request)?;
        let finish: net::Done = Box::new(move |result| {
            done(result.map(response).map_err(v2_error));
        });
        (self.net)
            .submit(
                &caller.id().key(),
                &caller.plugin,
                params.hosts.clone(),
                request,
                finish,
            )
            .map_err(v2_error)
    }

    /// `Net:Get(url, headers)`.
    pub fn get(
        &self,
        caller: &Caller,
        params: &NetParams,
        url: String,
        headers: Vec<(String, HeaderValue)>,
        done: Done,
    ) -> Result<(), H7Error> {
        let request = Request {
            url,
            headers,
            ..Request::default()
        };
        self.request(caller, params, request, done)
    }

    /// `Net:Post(url, body, headers)`.
    pub fn post(
        &self,
        caller: &Caller,
        params: &NetParams,
        url: String,
        body: Body,
        headers: Vec<(String, HeaderValue)>,
        done: Done,
    ) -> Result<(), H7Error> {
        let request = Request {
            url,
            method: Method::Post,
            headers,
            body: Some(body),
            ..Request::default()
        };
        self.request(caller, params, request, done)
    }

    /// The server's request for a v2 one: secrets filled in, a table body
    /// as JSON, the limits set.
    fn prepare(&self, caller: &Caller, request: Request) -> Result<net::Request, H7Error> {
        let mut headers = Vec::with_capacity(request.headers.len() + 1);
        for (name, value) in request.headers {
            headers.push(self.header(caller, name, value)?);
        }
        headers.sort_by_key(|h| h.name.to_ascii_lowercase());
        let body = match request.body {
            None => None,
            Some(Body::Text(text)) => Some(text.into_bytes()),
            Some(Body::Json(value)) => {
                let typed = (headers.iter()).any(|h| h.name.eq_ignore_ascii_case("content-type"));
                if !typed {
                    headers.push(net::Header {
                        name: "Content-Type".into(),
                        value: "application/json".into(),
                        secret: None,
                    });
                }
                Some(serde_json::to_vec(&value).map_err(|e| bad_argument(e.to_string()))?)
            }
        };
        Ok(net::Request {
            method: request.method.as_str().to_string(),
            url: request.url,
            headers,
            body,
            timeout: time_limit(request.timeout_ms, DEFAULT_TIMEOUT, MAX_TIMEOUT)?,
            max_bytes: max_bytes(request.max_bytes)?,
        })
    }

    fn header(
        &self,
        caller: &Caller,
        name: String,
        value: HeaderValue,
    ) -> Result<net::Header, H7Error> {
        let secret = match value {
            HeaderValue::Text(value) => {
                return Ok(net::Header {
                    name,
                    value,
                    secret: None,
                });
            }
            HeaderValue::Secret(secret) => secret,
        };
        // A project folder's plugin of the same name is not the owner.
        if secret.owner != caller.plugin || caller.folder_view() {
            return Err(bad_argument(format!(
                "header {name}: the secret is the {} plugin's",
                secret.owner
            )));
        }
        if secret.hosts.is_empty() {
            return Err(bad_argument(format!(
                "header {name}: the setting {} lists no hosts, so its value is never sent",
                secret.key
            )));
        }
        let value = self.secrets.value(&secret).ok_or_else(|| {
            bad_argument(format!(
                "header {name}: the secret {} is not set",
                secret.key
            ))
        })?;
        Ok(net::Header {
            name,
            value: secret.fill(&value),
            secret: Some(secret.hosts),
        })
    }
}

/// `MaxBytes` in bytes: [`MAX_BYTES`] when nil, at most [`MOST_BYTES`].
fn max_bytes(asked: Option<f64>) -> Result<u64, H7Error> {
    let Some(n) = asked else {
        return Ok(MAX_BYTES);
    };
    if !n.is_finite() || n < 1.0 {
        return Err(bad_argument(format!(
            "MaxBytes is a number of bytes, at least 1, not {n}"
        )));
    }
    // Compared as floats first: a huge value must not overflow the cast.
    Ok(if n >= MOST_BYTES as f64 {
        MOST_BYTES
    } else {
        n as u64
    })
}

fn response(r: net::Response) -> Response {
    Response {
        status: r.status,
        headers: r.headers,
        body: r.body,
        url: r.url,
    }
}

/// A server error with its v2 code. Only `h7/bad_argument` keeps its own.
fn v2_error(e: H7Error) -> H7Error {
    let code = match e.code.as_str() {
        c if c == Code::BadArgument.as_str() => return e,
        c if c == Code::NetHostDenied.as_str()
            || c == Code::NetSchemeDenied.as_str()
            || c == Code::NetPrivateAddress.as_str() =>
        {
            HOST_DENIED
        }
        // A secret on its way to a host its setting does not list.
        c if c == Code::PermDenied.as_str() => PERM_DENIED,
        c if c == Code::NetTimeout.as_str() => TIMEOUT,
        c if c == Code::NetTooLarge.as_str() => TOO_LARGE,
        c if c == Code::NetTooMany.as_str() => TOO_MANY,
        _ => FAILED,
    };
    let cause = e.code.clone();
    let mut out = error(code, e.message);
    out.retry = e.retry;
    out.after_ms = e.after_ms;
    out.details = e.details;
    if cause != code {
        out = out.detail("cause", cause);
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    use super::*;
    use crate::services::BAD_ARGUMENT;

    /// A server answering one request with `body`, reporting its head.
    fn serve(body: &'static str) -> (u16, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            let Ok((stream, _)) = listener.accept() else {
                return;
            };
            let mut reader = BufReader::new(&stream);
            let (mut head, mut length) = (String::new(), 0);
            loop {
                let mut line = String::new();
                if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                    break;
                }
                let lower = line.to_ascii_lowercase();
                if let Some(n) = lower.strip_prefix("content-length:") {
                    length = n.trim().parse().unwrap_or(0);
                }
                head.push_str(&lower);
            }
            let mut sent = vec![0; length];
            let _ = reader.read_exact(&mut sent);
            head.push_str(&String::from_utf8_lossy(&sent));
            let _ = tx.send(head);
            let mut stream = &stream;
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: {}\r\n\r\n{body}",
                body.len()
            );
        });
        (port, rx)
    }

    fn host(home: &std::path::Path) -> NetHost {
        NetHost::new(Arc::new(net::Net::start()), SecretsHost::new(home))
    }

    fn params(hosts: &[&str]) -> NetParams {
        NetParams::new(&hosts.iter().map(|h| h.to_string()).collect::<Vec<_>>()).unwrap()
    }

    /// Runs `request` and waits for its result.
    fn send(
        host: &NetHost,
        caller: &Caller,
        params: &NetParams,
        request: Request,
    ) -> Result<Response, H7Error> {
        let (tx, rx) = mpsc::channel();
        host.request(
            caller,
            params,
            request,
            Box::new(move |r| {
                let _ = tx.send(r);
            }),
        )?;
        rx.recv_timeout(Duration::from_secs(20)).unwrap()
    }

    #[test]
    fn hosts_are_required_and_checked() {
        assert!(NetParams::new(&[]).is_err());
        assert!(NetParams::new(&["*".to_string()]).is_err());
        assert_eq!(
            params(&["API.github.com."]).hosts,
            vec!["api.github.com".to_string()]
        );
    }

    #[test]
    fn a_declared_host_answers() {
        let home = tempfile::tempdir().unwrap();
        let (port, seen) = serve("hello");
        let url = format!("http://127.0.0.1:{port}/x");
        let request = Request {
            url,
            ..Request::default()
        };
        let p = params(&[&format!("http://127.0.0.1:{port}")]);
        let response = send(&host(home.path()), &Caller::new("w"), &p, request).unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hello");
        assert!(seen.recv().unwrap().starts_with("get /x "));
    }

    #[test]
    fn an_undeclared_host_is_denied_before_connecting() {
        let home = tempfile::tempdir().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let request = Request {
            url: format!("http://127.0.0.1:{port}/"),
            ..Request::default()
        };
        let p = params(&["api.example.com"]);
        let err = send(&host(home.path()), &Caller::new("w"), &p, request).unwrap_err();
        assert_eq!(err.code, HOST_DENIED, "{err:?}");
        let details = err.details.clone().unwrap();
        let denied = details["host"].as_str().unwrap_or_default();
        assert!(denied.contains(&format!("127.0.0.1:{port}")), "{err:?}");
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err(), "it connected");
    }

    #[test]
    fn a_table_body_is_json_and_a_secret_goes_to_its_host() {
        let home = tempfile::tempdir().unwrap();
        let (port, seen) = serve("{}");
        let origin = format!("http://127.0.0.1:{port}");
        std::fs::write(
            h7_lua::secret::path(home.path()),
            "[plugins.w]\ntoken = \"s3cret\"\n",
        )
        .unwrap();
        let token = SecretHandle {
            owner: "w".into(),
            key: "token".into(),
            renamed_from: None,
            hosts: vec![origin.clone()],
            wrap: Default::default(),
        }
        .format("Bearer {}")
        .unwrap();
        let request = Request {
            url: format!("{origin}/post"),
            method: Method::Post,
            headers: vec![("Authorization".into(), HeaderValue::Secret(token))],
            body: Some(Body::Json(serde_json::json!({"a": 1}))),
            timeout_ms: Some(10_000.0),
            max_bytes: None,
        };
        let response = send(
            &host(home.path()),
            &Caller::new("w"),
            &params(&[&origin]),
            request,
        );
        assert_eq!(response.unwrap().status, 200);
        let head = seen.recv().unwrap();
        assert!(head.contains("authorization: bearer s3cret"), "{head}");
        assert!(head.contains("content-type: application/json"), "{head}");
        assert!(head.ends_with("{\"a\":1}"), "{head}");
    }

    #[test]
    fn a_secret_to_a_host_it_does_not_list_is_perm_denied() {
        let home = tempfile::tempdir().unwrap();
        std::fs::write(
            h7_lua::secret::path(home.path()),
            "[plugins.w]\ntoken = \"s3cret\"\n",
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (own, other) = (
            "http://127.0.0.1:1".to_string(),
            format!("http://127.0.0.1:{port}"),
        );
        let token = SecretHandle {
            owner: "w".into(),
            key: "token".into(),
            renamed_from: None,
            hosts: vec![own.clone()],
            wrap: Default::default(),
        };
        let request = Request {
            url: format!("{other}/"),
            headers: vec![("X-Key".into(), HeaderValue::Secret(token))],
            ..Request::default()
        };
        let p = params(&[&own, &other]);
        let err = send(&host(home.path()), &Caller::new("w"), &p, request).unwrap_err();
        assert_eq!(err.code, PERM_DENIED, "{err:?}");
        listener.set_nonblocking(true).unwrap();
        assert!(listener.accept().is_err(), "it connected");
    }

    #[test]
    fn a_secret_is_only_its_owners_and_needs_hosts_and_a_value() {
        let home = tempfile::tempdir().unwrap();
        let host = host(home.path());
        let p = params(&["api.example.com"]);
        let secret = |owner: &str, hosts: Vec<String>| SecretHandle {
            owner: owner.into(),
            key: "token".into(),
            renamed_from: None,
            hosts,
            wrap: Default::default(),
        };
        let one = vec!["api.example.com".to_string()];
        for (handle, says) in [
            (secret("other", one.clone()), "other plugin's"),
            (secret("w", Vec::new()), "lists no hosts"),
            (secret("w", one), "is not set"),
        ] {
            let request = Request {
                url: "https://api.example.com/".into(),
                headers: vec![("X-Key".into(), HeaderValue::Secret(handle))],
                ..Request::default()
            };
            let err = host
                .request(&Caller::new("w"), &p, request, Box::new(|_| {}))
                .unwrap_err();
            assert_eq!(err.code, BAD_ARGUMENT);
            assert!(err.message.contains(says), "{}", err.message);
        }
    }

    #[test]
    fn a_bad_timeout_is_a_wrong_argument() {
        let home = tempfile::tempdir().unwrap();
        let request = Request {
            url: "https://api.example.com/".into(),
            timeout_ms: Some(-1.0),
            ..Request::default()
        };
        let err = host(home.path())
            .request(
                &Caller::new("w"),
                &params(&["api.example.com"]),
                request,
                Box::new(|_| {}),
            )
            .unwrap_err();
        assert_eq!(err.code, BAD_ARGUMENT);
    }

    #[test]
    fn a_folder_plugin_has_its_own_rate_limit() {
        let home = tempfile::tempdir().unwrap();
        let limits = net::Limits {
            per_minute: 1,
            ..net::Limits::default()
        };
        let host = NetHost::new(
            Arc::new(net::Net::with_limits(limits)),
            SecretsHost::new(home.path()),
        );
        let p = params(&["api.example.com"]);
        let request = || Request {
            url: "https://api.example.com/".into(),
            timeout_ms: Some(1.0),
            ..Request::default()
        };
        let folder = Caller {
            origin: h7_lua::Origin::Folder("/repo".into()),
            ..Caller::new("w")
        };
        let go = |caller: &Caller| host.request(caller, &p, request(), Box::new(|_| {}));
        go(&Caller::new("w")).unwrap();
        go(&folder).unwrap();
        assert_eq!(go(&Caller::new("w")).unwrap_err().code, TOO_MANY);
    }

    #[test]
    fn server_errors_map_to_the_v2_codes() {
        let cases = [
            (Code::NetPrivateAddress, HOST_DENIED),
            (Code::NetSchemeDenied, HOST_DENIED),
            (Code::PermDenied, PERM_DENIED),
            (Code::NetTimeout, TIMEOUT),
            (Code::NetTooLarge, TOO_LARGE),
            (Code::NetTooMany, TOO_MANY),
            (Code::NetDns, FAILED),
            (Code::NetTls, FAILED),
            (Code::BadArgument, BAD_ARGUMENT),
        ];
        for (from, to) in cases {
            let mapped = v2_error(H7Error::new(from, "x"));
            assert_eq!(mapped.code, to, "{from}");
        }
        let failed = v2_error(H7Error::new(Code::NetDns, "x"));
        assert_eq!(failed.details.unwrap()["cause"], "h7/net_dns");
        let large = v2_error(H7Error::new(Code::NetTooLarge, "x"));
        assert_eq!(large.code, TOO_LARGE);
        assert!(large.details.is_none(), "{large:?}");
        let secret = v2_error(H7Error::new(Code::PermDenied, "x").detail("host", "https://a.b"));
        let details = secret.details.unwrap();
        assert_eq!(details["host"], "https://a.b");
        assert!(details.get("cause").is_none(), "{details}");
    }

    /// A server answering one connection after another with `answers`,
    /// each a whole HTTP response (`{port}` is its port): the heads.
    fn serve_raw(answers: Vec<String>) -> (u16, mpsc::Receiver<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for answer in answers {
                let Ok((stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(&stream);
                let mut head = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    head.push_str(&line.to_ascii_lowercase());
                }
                let _ = tx.send(head);
                let mut stream = &stream;
                let _ = stream.write_all(answer.replace("{port}", &port.to_string()).as_bytes());
            }
        });
        (port, rx)
    }

    fn get(port: u16, method: Method, path: &str, max_bytes: Option<f64>) -> Request {
        Request {
            url: format!("http://127.0.0.1:{port}{path}"),
            method,
            max_bytes,
            ..Request::default()
        }
    }

    fn local(port: u16) -> NetParams {
        params(&[&format!("http://127.0.0.1:{port}")])
    }

    #[test]
    fn a_head_request_has_an_empty_body() {
        let home = tempfile::tempdir().unwrap();
        let answer = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 5\r\n\r\n";
        let (port, seen) = serve_raw(vec![answer.to_string()]);
        let request = get(port, Method::Head, "/x", None);
        let response = send(&host(home.path()), &Caller::new("w"), &local(port), request);
        let response = response.unwrap();
        assert_eq!(response.status, 200);
        assert!(response.body.is_empty(), "{response:?}");
        assert!(seen.recv().unwrap().starts_with("head /x "));
    }

    #[test]
    fn max_bytes_caps_the_body() {
        let home = tempfile::tempdir().unwrap();
        let answer = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 10\r\n\r\n0123456789";
        let (port, _seen) = serve_raw(vec![answer.to_string(), answer.to_string()]);
        let host = host(home.path());
        let small = get(port, Method::Get, "/", Some(4.0));
        let err = send(&host, &Caller::new("w"), &local(port), small).unwrap_err();
        assert_eq!(err.code, TOO_LARGE, "{err:?}");
        let enough = get(port, Method::Get, "/", Some(10.0));
        let response = send(&host, &Caller::new("w"), &local(port), enough).unwrap();
        assert_eq!(response.body, b"0123456789");
    }

    #[test]
    fn max_bytes_is_checked_and_cut_to_the_most() {
        assert_eq!(max_bytes(None).unwrap(), MAX_BYTES);
        assert_eq!(max_bytes(Some(1.0)).unwrap(), 1);
        assert_eq!(max_bytes(Some(1e300)).unwrap(), MOST_BYTES);
        assert_eq!(
            max_bytes(Some(f64::INFINITY)).unwrap_err().code,
            BAD_ARGUMENT
        );
        for bad in [0.0, -1.0, 0.5, f64::NAN] {
            assert_eq!(
                max_bytes(Some(bad)).unwrap_err().code,
                BAD_ARGUMENT,
                "{bad}"
            );
        }
    }

    #[test]
    fn the_response_url_is_the_one_after_redirects() {
        let home = tempfile::tempdir().unwrap();
        let moved = "HTTP/1.1 302 Found\r\nconnection: close\r\nlocation: http://127.0.0.1:{port}/final\r\ncontent-length: 0\r\n\r\n";
        let ok = "HTTP/1.1 200 OK\r\nconnection: close\r\ncontent-length: 2\r\n\r\nok";
        let (port, seen) = serve_raw(vec![moved.to_string(), ok.to_string()]);
        let request = get(port, Method::Get, "/start", None);
        let response = send(&host(home.path()), &Caller::new("w"), &local(port), request);
        let response = response.unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.url, format!("http://127.0.0.1:{port}/final"));
        assert!(seen.recv().unwrap().starts_with("get /start "));
        assert!(seen.recv().unwrap().starts_with("get /final "));
    }
}
