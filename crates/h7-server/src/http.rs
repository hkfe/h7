//! The HTTP client behind `h7.http.request`: blocking (callers run it with `spawn_blocking`),
//! rustls with bundled roots, no proxy, no cookies. H7 follows redirects itself, so every hop
//! passes the caller's `allow` check, an https request never continues over http, and
//! credentials never follow a redirect to another origin. Header values and bodies are never
//! logged, and no error message quotes them.
//!
//! The permission check (`allow`) and the per-plugin limits (concurrency, rate) are the
//! caller's: this module knows nothing of plugins.

use std::time::{Duration, Instant};

use ureq::http::{HeaderName, HeaderValue, Method, Request, Uri};

pub const USER_AGENT: &str = concat!("h7/", env!("CARGO_PKG_VERSION"));

/// The methods a plugin may use.
pub const METHODS: [&str; 7] = ["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE", "OPTIONS"];

/// Headers only H7 sets.
const FORBIDDEN_HEADERS: [&str; 4] = ["host", "content-length", "transfer-encoding", "connection"];

/// Headers dropped when a redirect leaves the origin (scheme, host and port).
const CREDENTIAL_HEADERS: [&str; 3] = ["authorization", "cookie", "proxy-authorization"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
    /// For the whole exchange, redirects included.
    pub timeout: Duration,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    /// Names in lower case, in the order received; a repeated header appears once per line.
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    /// The URL of the last hop.
    pub url: String,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum HttpError {
    /// The URL or a redirect is outside what `allow` accepts, or a redirect downgrades to http.
    #[error("{0}")]
    Refused(String),
    #[error("{0}")]
    Invalid(String),
    #[error("the request timed out")]
    Timeout,
    #[error("{0}")]
    TooLarge(String),
    /// Connection, TLS or protocol failure.
    #[error("{0}")]
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HttpLimits {
    pub max_response: usize,
    pub max_request: usize,
    pub max_redirects: usize,
}

/// Where one hop goes: what `allow` decides on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    /// `http` or `https`.
    pub scheme: String,
    /// Lower case; an IPv6 address without brackets.
    pub host: String,
    /// As written in the URL; `None`: the scheme's default.
    pub port: Option<u16>,
}

impl Target {
    pub fn text(&self) -> String {
        h7_protocol::net::target_text(&self.scheme, &self.host, self.port)
    }
}

fn strip_fragment(url: &str) -> &str {
    url.split_once('#').map_or(url, |(before, _)| before)
}

fn target_of(uri: &Uri) -> Result<Target, HttpError> {
    let scheme = uri
        .scheme_str()
        .map(str::to_ascii_lowercase)
        .ok_or_else(|| HttpError::Invalid("the URL needs a scheme (https://…)".into()))?;
    if scheme != "http" && scheme != "https" {
        return Err(HttpError::Invalid(format!(
            "only http and https URLs, not {scheme}"
        )));
    }
    let authority = uri
        .authority()
        .ok_or_else(|| HttpError::Invalid("the URL needs a host".into()))?;
    if authority.as_str().contains('@') {
        return Err(HttpError::Invalid(
            "credentials in the URL are not allowed; send them in a header".into(),
        ));
    }
    let host = authority
        .host()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if host.is_empty() {
        return Err(HttpError::Invalid("the URL needs a host".into()));
    }
    Ok(Target {
        scheme,
        host,
        port: authority.port_u16(),
    })
}

/// An absolute `http(s)` URL with a host, without user info. A fragment is dropped.
pub fn parse_url(url: &str) -> Result<(Uri, Target), HttpError> {
    let uri: Uri = strip_fragment(url)
        .parse()
        .map_err(|_| HttpError::Invalid("not a URL".into()))?;
    let target = target_of(&uri)?;
    Ok((uri, target))
}

/// A redirect's `Location` against the URL that answered it.
fn resolve(base: &Uri, location: &str) -> Result<Uri, HttpError> {
    let location = strip_fragment(location.trim());
    let scheme = base.scheme_str().unwrap_or("https");
    let authority = base.authority().map(|a| a.as_str()).unwrap_or_default();
    let absolute = if let Some(rest) = location.strip_prefix("//") {
        format!("{scheme}://{rest}")
    } else if location.starts_with('/') {
        format!("{scheme}://{authority}{location}")
    } else if location
        .find("://")
        .is_some_and(|i| !location[..i].contains(['/', '?']))
    {
        location.to_owned()
    } else if location.is_empty() {
        // An empty (or fragment-only) reference is the same resource.
        let path_and_query = base.path_and_query().map_or("/", |p| p.as_str());
        format!("{scheme}://{authority}{path_and_query}")
    } else if location.starts_with('?') {
        format!("{scheme}://{authority}{}{location}", base.path())
    } else {
        let path = base.path();
        let dir = path.rfind('/').map_or("/", |i| &path[..=i]);
        format!("{scheme}://{authority}{dir}{location}")
    };
    absolute.parse().map_err(|_| {
        HttpError::Failed("the server redirected to something that is not a URL".into())
    })
}

/// Scheme, host and port, with the port filled in: `https://h` and `https://h:443` are one origin.
fn same_origin(a: &Target, b: &Target) -> bool {
    let port = |t: &Target| t.port.or_else(|| h7_protocol::net::default_port(&t.scheme));
    a.scheme == b.scheme && a.host == b.host && port(a) == port(b)
}

fn check_downgrade(from: &Target, to: &Target) -> Result<(), HttpError> {
    if from.scheme == "https" && to.scheme == "http" {
        return Err(HttpError::Refused(format!(
            "redirect refused: {} would continue over plain http",
            to.text()
        )));
    }
    Ok(())
}

fn check_request(
    request: &HttpRequest,
    limits: HttpLimits,
) -> Result<(Method, Vec<(HeaderName, HeaderValue)>), HttpError> {
    let upper = request.method.to_ascii_uppercase();
    if !METHODS.contains(&upper.as_str()) {
        return Err(HttpError::Invalid(format!(
            "method {upper:?} is not one of {}",
            METHODS.join(", ")
        )));
    }
    let method = Method::from_bytes(upper.as_bytes())
        .map_err(|_| HttpError::Invalid(format!("method {upper:?} is not valid")))?;
    if let Some(body) = &request.body {
        if method == Method::GET || method == Method::HEAD {
            return Err(HttpError::Invalid(format!("a {upper} request has no body")));
        }
        if body.len() > limits.max_request {
            return Err(HttpError::TooLarge(format!(
                "the request body is larger than {} bytes",
                limits.max_request
            )));
        }
    }
    let mut headers = Vec::with_capacity(request.headers.len());
    for (name, value) in &request.headers {
        let lower = name.to_ascii_lowercase();
        if FORBIDDEN_HEADERS.contains(&lower.as_str()) {
            return Err(HttpError::Invalid(format!("header {lower} is set by H7")));
        }
        let header = HeaderName::from_bytes(lower.as_bytes())
            .map_err(|_| HttpError::Invalid(format!("{name:?} is not a header name")))?;
        // The value is never quoted back: it may be a token.
        let value = HeaderValue::from_str(value).map_err(|_| {
            HttpError::Invalid(format!("header {lower}: the value has a control character"))
        })?;
        headers.push((header, value));
    }
    Ok((method, headers))
}

fn agent(timeout: Duration) -> ureq::Agent {
    let config = ureq::Agent::config_builder()
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .timeout_global(Some(timeout))
        .proxy(None)
        .user_agent(USER_AGENT)
        .build();
    ureq::Agent::new_with_config(config)
}

fn map_error(error: ureq::Error) -> HttpError {
    match error {
        ureq::Error::Timeout(_) => HttpError::Timeout,
        ureq::Error::BodyExceedsLimit(limit) => {
            HttpError::TooLarge(format!("the response body is larger than {limit} bytes"))
        }
        ureq::Error::Io(e) if e.kind() == std::io::ErrorKind::TimedOut => HttpError::Timeout,
        other => HttpError::Failed(other.to_string()),
    }
}

fn is_redirect(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

struct Hop {
    status: u16,
    headers: Vec<(String, String)>,
    location: Option<String>,
    body: Vec<u8>,
}

fn hop(
    agent: &ureq::Agent,
    method: &Method,
    uri: &Uri,
    headers: &[(HeaderName, HeaderValue)],
    body: Option<&[u8]>,
    max_response: usize,
) -> Result<Hop, HttpError> {
    let mut builder = Request::builder().method(method.clone()).uri(uri.clone());
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    let invalid = |_| HttpError::Invalid("the request could not be built".into());
    let result = match body {
        Some(bytes) => agent.run(builder.body(bytes.to_vec()).map_err(invalid)?),
        None => agent.run(builder.body(()).map_err(invalid)?),
    };
    let response = result.map_err(map_error)?;
    let status = response.status().as_u16();
    let headers: Vec<(String, String)> = response
        .headers()
        .iter()
        .map(|(n, v)| {
            (
                n.as_str().to_owned(),
                String::from_utf8_lossy(v.as_bytes()).into_owned(),
            )
        })
        .collect();
    let location = response
        .headers()
        .get("location")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let declared = response
        .headers()
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > max_response as u64) {
        return Err(HttpError::TooLarge(format!(
            "the response body is larger than {max_response} bytes"
        )));
    }
    let body = if is_redirect(status) && location.is_some() {
        Vec::new()
    } else {
        let mut body = response.into_body();
        body.with_config()
            .limit(max_response as u64)
            .read_to_vec()
            .map_err(map_error)?
    };
    Ok(Hop {
        status,
        headers,
        location,
        body,
    })
}

/// Makes the request, following redirects that `allow` accepts. Blocking.
pub fn send(
    request: &HttpRequest,
    limits: HttpLimits,
    allow: &dyn Fn(&Target) -> Result<(), String>,
) -> Result<HttpResponse, HttpError> {
    let (mut method, mut headers) = check_request(request, limits)?;
    let (mut uri, mut target) = parse_url(&request.url)?;
    allow(&target).map_err(HttpError::Refused)?;
    let deadline = Instant::now() + request.timeout;
    let mut body = request.body.clone();
    let mut redirects = 0;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(HttpError::Timeout);
        }
        let answer = hop(
            &agent(left),
            &method,
            &uri,
            &headers,
            body.as_deref(),
            limits.max_response,
        )?;
        let location = match answer.location {
            Some(location) if is_redirect(answer.status) => location,
            _ => {
                return Ok(HttpResponse {
                    status: answer.status,
                    headers: answer.headers,
                    body: answer.body,
                    url: uri.to_string(),
                });
            }
        };
        if redirects == limits.max_redirects {
            return Err(HttpError::Failed(format!(
                "too many redirects (more than {})",
                limits.max_redirects
            )));
        }
        redirects += 1;
        let next = resolve(&uri, &location)?;
        let next_target =
            target_of(&next).map_err(|e| HttpError::Refused(format!("redirect refused: {e}")))?;
        check_downgrade(&target, &next_target)?;
        allow(&next_target)
            .map_err(|why| HttpError::Refused(format!("redirect refused: {why}")))?;
        if !same_origin(&next_target, &target) {
            headers.retain(|(name, _)| !CREDENTIAL_HEADERS.contains(&name.as_str()));
        }
        if matches!(answer.status, 301..=303) && method != Method::HEAD {
            method = Method::GET;
            body = None;
        }
        uri = next;
        target = next_target;
    }
}

/// A tiny HTTP/1.1 server on `127.0.0.1:0` for tests: one thread per connection, `Connection:
/// close`, canned routes. Never bound to another address.
#[cfg(any(test, feature = "test-support"))]
#[allow(clippy::unwrap_used, clippy::expect_used)]
pub mod test_server {
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::{TcpListener, TcpStream};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::time::Duration;

    /// The size of `/big`: more than `h7_plugin::limits::HTTP_MAX_RESPONSE_BYTES` (8 MiB).
    pub const BIG_BYTES: usize = 9 * 1024 * 1024;

    /// Routes:
    /// - `/hello`: 200, body `hi`, two `X-Test` headers (`a`, `b`).
    /// - `/echo`: 200, body `<METHOD> <target>\n`, then `name: value` lines of the request's
    ///   `x-*`, `authorization` and `user-agent` headers (sorted), a blank line, and the body.
    /// - `/redirect-ok`: 302 to `/hello`. `/see-other`: 303 to `/echo`. `/loop`: 302 to `/loop`.
    /// - `/redirect-away?port=N&path=/p`: 302 to `http://127.0.0.1:N/p` (`/hello` by default).
    /// - `/big`: 200 with `BIG_BYTES` zero bytes. `/slow`: 200 `late` after 3 s.
    /// - anything else: 404.
    pub struct TestServer {
        pub port: u16,
        hits: Arc<AtomicUsize>,
        stop: Arc<AtomicBool>,
    }

    impl TestServer {
        pub fn start() -> TestServer {
            let listener = TcpListener::bind("127.0.0.1:0").expect("bind 127.0.0.1:0");
            let port = listener.local_addr().unwrap().port();
            let hits = Arc::new(AtomicUsize::new(0));
            let stop = Arc::new(AtomicBool::new(false));
            let (h, s) = (Arc::clone(&hits), Arc::clone(&stop));
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if s.load(Ordering::SeqCst) {
                        break;
                    }
                    let Ok(stream) = stream else { continue };
                    h.fetch_add(1, Ordering::SeqCst);
                    std::thread::spawn(move || serve(stream));
                }
            });
            TestServer { port, hits, stop }
        }

        pub fn url(&self, path: &str) -> String {
            format!("http://127.0.0.1:{}{path}", self.port)
        }

        /// Connections accepted so far.
        pub fn hits(&self) -> usize {
            self.hits.load(Ordering::SeqCst)
        }
    }

    impl Drop for TestServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            // Wakes the accept loop so it sees `stop`. Not counted: the loop breaks first.
            let _ = TcpStream::connect(("127.0.0.1", self.port));
        }
    }

    fn respond(out: &mut TcpStream, status: &str, headers: &[(&str, String)], body: &[u8]) {
        let mut head = format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n",
            body.len()
        );
        for (name, value) in headers {
            head.push_str(&format!("{name}: {value}\r\n"));
        }
        head.push_str("\r\n");
        let _ = out.write_all(head.as_bytes());
        let _ = out.write_all(body);
    }

    fn serve(stream: TcpStream) {
        let mut out = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let mut first = String::new();
        if reader.read_line(&mut first).is_err() {
            return;
        }
        let mut words = first.split_whitespace();
        let (Some(method), Some(target)) = (words.next(), words.next()) else {
            return;
        };
        let (method, target) = (method.to_owned(), target.to_owned());
        let mut headers: Vec<(String, String)> = Vec::new();
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                break;
            }
            if let Some((name, value)) = line.trim_end().split_once(':') {
                headers.push((name.trim().to_ascii_lowercase(), value.trim().to_owned()));
            }
        }
        let length: usize = headers
            .iter()
            .find(|(n, _)| n == "content-length")
            .and_then(|(_, v)| v.parse().ok())
            .unwrap_or(0);
        let mut body = vec![0u8; length];
        if reader.read_exact(&mut body).is_err() {
            return;
        }
        let (path, query) = target.split_once('?').unwrap_or((target.as_str(), ""));
        let param = |key: &str| {
            query
                .split('&')
                .find_map(|kv| kv.strip_prefix(&format!("{key}=")))
                .map(str::to_owned)
        };
        match path {
            "/hello" => respond(
                &mut out,
                "200 OK",
                &[("X-Test", "a".into()), ("X-Test", "b".into())],
                b"hi",
            ),
            "/echo" => {
                let mut shown: Vec<&(String, String)> = headers
                    .iter()
                    .filter(|(n, _)| {
                        n.starts_with("x-") || n == "authorization" || n == "user-agent"
                    })
                    .collect();
                shown.sort();
                let mut text = format!("{method} {target}\n");
                for (name, value) in shown {
                    text.push_str(&format!("{name}: {value}\n"));
                }
                text.push('\n');
                let mut bytes = text.into_bytes();
                bytes.extend_from_slice(&body);
                respond(&mut out, "200 OK", &[], &bytes);
            }
            "/redirect-ok" => respond(&mut out, "302 Found", &[("Location", "/hello".into())], b""),
            "/see-other" => respond(
                &mut out,
                "303 See Other",
                &[("Location", "/echo".into())],
                b"",
            ),
            "/loop" => respond(&mut out, "302 Found", &[("Location", "/loop".into())], b""),
            "/redirect-away" => {
                let port = param("port").unwrap_or_default();
                let to = param("path").unwrap_or_else(|| "/hello".into());
                respond(
                    &mut out,
                    "302 Found",
                    &[("Location", format!("http://127.0.0.1:{port}{to}"))],
                    b"",
                );
            }
            "/big" => {
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {BIG_BYTES}\r\nConnection: close\r\n\r\n"
                );
                if out.write_all(head.as_bytes()).is_err() {
                    return;
                }
                let chunk = vec![0u8; 64 * 1024];
                let mut sent = 0;
                while sent < BIG_BYTES {
                    let n = chunk.len().min(BIG_BYTES - sent);
                    if out.write_all(&chunk[..n]).is_err() {
                        return; // the client stopped reading at its limit
                    }
                    sent += n;
                }
            }
            "/slow" => {
                std::thread::sleep(Duration::from_secs(3));
                respond(&mut out, "200 OK", &[], b"late");
            }
            _ => respond(&mut out, "404 Not Found", &[], b"no such route"),
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::test_server::TestServer;
    use super::*;
    use h7_protocol::net::{HostRule, allows};

    const LIMITS: HttpLimits = HttpLimits {
        max_response: 8 * 1024 * 1024,
        max_request: 8 * 1024 * 1024,
        max_redirects: 5,
    };

    fn request(method: &str, url: String) -> HttpRequest {
        HttpRequest {
            method: method.into(),
            url,
            headers: Vec::new(),
            body: None,
            timeout: Duration::from_secs(10),
        }
    }

    /// Allows exactly these local ports, as `net = ["127.0.0.1:<port>", …]` would.
    fn only(ports: &[u16]) -> impl Fn(&Target) -> Result<(), String> + use<> {
        let rules: Vec<HostRule> = ports
            .iter()
            .map(|p| HostRule::parse(&format!("127.0.0.1:{p}")).unwrap())
            .collect();
        move |t: &Target| allows(&rules, &t.scheme, &t.host, t.port).map_err(|r| r.to_string())
    }

    #[test]
    fn a_get_returns_status_headers_body_and_the_final_url() {
        let server = TestServer::start();
        let response = send(
            &request("GET", server.url("/hello")),
            LIMITS,
            &only(&[server.port]),
        )
        .unwrap();
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hi");
        let tests: Vec<&str> = response
            .headers
            .iter()
            .filter(|(n, _)| n == "x-test")
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(tests, ["a", "b"]);
        assert_eq!(response.url, server.url("/hello"));
    }

    #[test]
    fn method_headers_and_body_are_sent() {
        let server = TestServer::start();
        let mut req = request("post", server.url("/echo?q=1"));
        req.headers = vec![("X-A".into(), "1".into())];
        req.body = Some(b"data".to_vec());
        let response = send(&req, LIMITS, &only(&[server.port])).unwrap();
        let text = String::from_utf8(response.body).unwrap();
        assert!(text.starts_with("POST /echo?q=1\n"), "{text}");
        assert!(text.contains("x-a: 1\n"), "{text}");
        assert!(
            text.contains(&format!("user-agent: {USER_AGENT}\n")),
            "{text}"
        );
        assert!(text.ends_with("\n\ndata"), "{text}");
    }

    #[test]
    fn redirects_are_followed_inside_the_list_only() {
        let server = TestServer::start();
        let other = TestServer::start();
        let ok = send(
            &request("GET", server.url("/redirect-ok")),
            LIMITS,
            &only(&[server.port]),
        )
        .unwrap();
        assert_eq!((ok.status, ok.body.as_slice()), (200, b"hi".as_slice()));
        assert_eq!(ok.url, server.url("/hello"));

        let away = server.url(&format!("/redirect-away?port={}", other.port));
        let refused =
            send(&request("GET", away.clone()), LIMITS, &only(&[server.port])).unwrap_err();
        assert!(
            matches!(&refused, HttpError::Refused(m) if m.starts_with("redirect refused: http://127.0.0.1:")),
            "{refused:?}"
        );
        assert_eq!(other.hits(), 0, "the refused hop is never contacted");
        let both = send(
            &request("GET", away),
            LIMITS,
            &only(&[server.port, other.port]),
        )
        .unwrap();
        assert_eq!(both.body, b"hi");
    }

    #[test]
    fn see_other_turns_a_post_into_a_get_without_body() {
        let server = TestServer::start();
        let mut req = request("POST", server.url("/see-other"));
        req.body = Some(b"data".to_vec());
        let response = send(&req, LIMITS, &only(&[server.port])).unwrap();
        let text = String::from_utf8(response.body).unwrap();
        assert!(text.starts_with("GET /echo\n"), "{text}");
        assert!(text.ends_with("\n\n"), "{text}");
    }

    #[test]
    fn credentials_do_not_follow_a_redirect_to_another_host() {
        let server = TestServer::start();
        let other = TestServer::start();
        let mut req = request(
            "GET",
            server.url(&format!("/redirect-away?port={}&path=/echo", other.port)),
        );
        req.headers = vec![
            ("Authorization".into(), "Bearer t0ken".into()),
            ("X-Keep".into(), "1".into()),
        ];
        let response = send(&req, LIMITS, &only(&[server.port, other.port])).unwrap();
        let text = String::from_utf8(response.body).unwrap();
        assert!(!text.contains("authorization"), "{text}");
        assert!(text.contains("x-keep: 1"), "{text}");
    }

    #[test]
    fn a_redirect_loop_ends() {
        let server = TestServer::start();
        let error = send(
            &request("GET", server.url("/loop")),
            LIMITS,
            &only(&[server.port]),
        )
        .unwrap_err();
        assert_eq!(
            error,
            HttpError::Failed("too many redirects (more than 5)".into())
        );
    }

    #[test]
    fn a_big_response_is_refused() {
        let server = TestServer::start();
        let small = HttpLimits {
            max_response: 1024,
            ..LIMITS
        };
        let error = send(
            &request("GET", server.url("/big")),
            small,
            &only(&[server.port]),
        )
        .unwrap_err();
        assert!(matches!(error, HttpError::TooLarge(_)), "{error:?}");
    }

    #[test]
    fn a_slow_server_times_out() {
        let server = TestServer::start();
        let mut req = request("GET", server.url("/slow"));
        req.timeout = Duration::from_millis(300);
        let started = std::time::Instant::now();
        assert_eq!(
            send(&req, LIMITS, &only(&[server.port])).unwrap_err(),
            HttpError::Timeout
        );
        assert!(started.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn a_refused_url_is_never_contacted() {
        let server = TestServer::start();
        let error = send(&request("GET", server.url("/hello")), LIMITS, &only(&[1])).unwrap_err();
        assert!(matches!(error, HttpError::Refused(_)), "{error:?}");
        assert_eq!(server.hits(), 0);
    }

    #[test]
    fn bad_requests_are_invalid_before_anything_is_sent() {
        let server = TestServer::start();
        let allow = only(&[server.port]);
        let with_header = |name: &str, value: &str| {
            let mut req = request("GET", server.url("/echo"));
            req.headers = vec![(name.into(), value.into())];
            send(&req, LIMITS, &allow).unwrap_err()
        };
        for name in ["Host", "content-length", "Transfer-Encoding", "CONNECTION"] {
            assert!(
                matches!(with_header(name, "x"), HttpError::Invalid(m) if m.contains("set by H7"))
            );
        }
        let bad_value = with_header("X-A", "a\r\nX-B: b");
        assert!(
            matches!(&bad_value, HttpError::Invalid(m) if !m.contains("X-B")),
            "{bad_value:?}"
        );
        assert!(matches!(
            with_header("bad name", "x"),
            HttpError::Invalid(_)
        ));
        let mut get_body = request("GET", server.url("/echo"));
        get_body.body = Some(b"x".to_vec());
        assert!(matches!(
            send(&get_body, LIMITS, &allow).unwrap_err(),
            HttpError::Invalid(_)
        ));
        assert!(matches!(
            send(&request("TRACE", server.url("/echo")), LIMITS, &allow).unwrap_err(),
            HttpError::Invalid(_)
        ));
        let mut big = request("POST", server.url("/echo"));
        big.body = Some(vec![0; 5]);
        let tight = HttpLimits {
            max_request: 4,
            ..LIMITS
        };
        assert!(matches!(
            send(&big, tight, &allow).unwrap_err(),
            HttpError::TooLarge(_)
        ));
        assert_eq!(server.hits(), 0);
    }

    #[test]
    fn urls_are_parsed_and_checked() {
        let (_, t) = parse_url("https://API.Example.com/x?y#frag").unwrap();
        assert_eq!(
            t,
            Target {
                scheme: "https".into(),
                host: "api.example.com".into(),
                port: None
            }
        );
        let (_, t) = parse_url("http://[::1]:8443/").unwrap();
        assert_eq!((t.host.as_str(), t.port), ("::1", Some(8443)));
        assert_eq!(t.text(), "http://[::1]:8443");
        for bad in [
            "ftp://example.com/",
            "/relative",
            "https://",
            "not a url",
            "https://u:p@example.com/",
        ] {
            assert!(
                matches!(parse_url(bad), Err(HttpError::Invalid(_))),
                "{bad}"
            );
        }
        assert!(
            matches!(parse_url("https://u:p@example.com/"), Err(HttpError::Invalid(m)) if m.contains("credentials"))
        );
    }

    #[test]
    fn redirect_locations_resolve_and_never_downgrade() {
        let (base, _) = parse_url("https://a.example.com/dir/page?x=1").unwrap();
        let at = |loc: &str| resolve(&base, loc).unwrap().to_string();
        assert_eq!(at("https://b.example.com/z"), "https://b.example.com/z");
        assert_eq!(at("//c.example.com/z"), "https://c.example.com/z");
        assert_eq!(at("/root?q"), "https://a.example.com/root?q");
        assert_eq!(at("other"), "https://a.example.com/dir/other");
        assert_eq!(at("/frag#part"), "https://a.example.com/frag");
        assert_eq!(
            at("/login?next=https://b.example.com/"),
            "https://a.example.com/login?next=https://b.example.com/"
        );
        assert_eq!(at("?y=2"), "https://a.example.com/dir/page?y=2");
        assert_eq!(at(""), "https://a.example.com/dir/page?x=1");
        assert_eq!(at("#top"), "https://a.example.com/dir/page?x=1");
        let bare = Target {
            scheme: "https".into(),
            host: "a.example.com".into(),
            port: None,
        };
        assert!(same_origin(
            &bare,
            &Target {
                port: Some(443),
                ..bare.clone()
            }
        ));
        assert!(!same_origin(
            &bare,
            &Target {
                port: Some(8443),
                ..bare.clone()
            }
        ));
        let https = Target {
            scheme: "https".into(),
            host: "a.example.com".into(),
            port: None,
        };
        let http = Target {
            scheme: "http".into(),
            ..https.clone()
        };
        assert!(matches!(
            check_downgrade(&https, &http),
            Err(HttpError::Refused(_))
        ));
        assert!(check_downgrade(&http, &https).is_ok());
        assert!(check_downgrade(&http, &http).is_ok());
    }
}
