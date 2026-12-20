//! Plugins' HTTP requests (`h7.http`), off the plugin thread.
//!
//! Every request is checked here, in Rust, before a byte is sent:
//!
//! - its URL must be under one of the plugin's declared hosts
//!   (`[permissions] network`, normalized by `h7_manifest::hosts`), on
//!   the first request and on every redirect hop (at most [`MAX_HOPS`]);
//! - a bare or wildcard entry never reaches a loopback, private,
//!   link-local or metadata address: names are resolved here and the
//!   connection goes to the addresses that passed, so DNS rebinding cannot
//!   move it. Only a full origin entry (`http://localhost:8080`) reaches
//!   such an address;
//! - no proxy is used: `HTTPS_PROXY` and friends are ignored, since a
//!   proxy would connect to names this check never saw;
//! - a redirect to another origin drops `Authorization`, `Cookie` and
//!   every header that held a secret;
//! - a secret header goes only to the hosts its setting names;
//! - the body is cut at `max_bytes`, counted after gzip decoding, and the
//!   whole request, redirects included, has one deadline.
//!
//! A [`Net`] runs requests on a few worker threads behind a bounded
//! queue, with a cap on each plugin's requests in flight and per minute.

use std::collections::{BTreeMap, VecDeque};
use std::io::Read;
use std::net::IpAddr;
use std::panic::{self, AssertUnwindSafe};
use std::sync::mpsc::{self, Receiver, SyncSender, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use h7_lua::error::{Code, H7Error};
use ureq::config::Config;
use ureq::http;
use ureq::unversioned::resolver::{DefaultResolver, ResolvedSocketAddrs, Resolver};
use ureq::unversioned::transport::{DefaultConnector, NextTimeout};
use url::Url;

/// The most redirects one request follows.
pub const MAX_HOPS: usize = 5;
/// The largest time a request may take, redirects included.
pub const MAX_TIMEOUT: Duration = Duration::from_secs(120);
/// The largest body a response may have, after decoding.
pub const MAX_BYTES: u64 = 32 << 20;
/// The methods a plugin may use.
pub const METHODS: [&str; 6] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"];

/// Headers a plugin may not set: H7 or the connection owns them.
const FORBIDDEN: [&str; 8] = [
    "host",
    "content-length",
    "connection",
    "transfer-encoding",
    "keep-alive",
    "upgrade",
    "te",
    "trailer",
];
/// Headers dropped on a redirect to another origin.
const CREDENTIALS: [&str; 3] = ["authorization", "cookie", "proxy-authorization"];

/// A request a plugin asked for, its arguments already checked for type.
#[derive(Debug, Clone)]
pub struct Request {
    /// One of [`METHODS`].
    pub method: String,
    pub url: String,
    pub headers: Vec<Header>,
    pub body: Option<Vec<u8>>,
    /// The whole request, redirects included; at most [`MAX_TIMEOUT`].
    pub timeout: Duration,
    /// The most body bytes, after decoding; at most [`MAX_BYTES`].
    pub max_bytes: u64,
}

/// One request header.
#[derive(Debug, Clone)]
pub struct Header {
    pub name: String,
    pub value: String,
    /// For a secret's value, the (normalized) hosts it may go to. It is
    /// never sent anywhere else, and a redirect to another origin drops
    /// it.
    pub secret: Option<Vec<String>>,
}

#[cfg(test)]
impl Header {
    pub fn plain(name: impl Into<String>, value: impl Into<String>) -> Header {
        Header {
            name: name.into(),
            value: value.into(),
            secret: None,
        }
    }
}

/// What came back. A 4xx or 5xx is a response too.
#[derive(Debug, Clone)]
pub struct Response {
    pub status: u16,
    /// Lowercase names; a repeated header's values joined with `, `.
    pub headers: BTreeMap<String, String>,
    pub body: Vec<u8>,
    /// The URL that answered, after redirects.
    pub url: String,
}

/// The scheme, host and port a URL reaches; an IPv6 host in brackets.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Target {
    scheme: String,
    host: String,
    port: u16,
    /// The host is an IP literal.
    ip: bool,
}

impl Target {
    fn of(url: &Url) -> Result<Target, H7Error> {
        let scheme = url.scheme().to_string();
        if scheme != "http" && scheme != "https" {
            return Err(H7Error::new(
                Code::NetSchemeDenied,
                format!("only http and https URLs, not {scheme}:"),
            ));
        }
        let (host, ip) = match url.host() {
            Some(url::Host::Domain(name)) => (name.trim_end_matches('.').to_string(), false),
            Some(url::Host::Ipv4(ip)) => (ip.to_string(), true),
            Some(url::Host::Ipv6(ip)) => (format!("[{ip}]"), true),
            None => return Err(bad("the URL has no host")),
        };
        let port = url
            .port_or_known_default()
            .ok_or_else(|| bad("the URL has no port"))?;
        Ok(Target {
            scheme,
            host,
            port,
            ip,
        })
    }

    /// `https://host:port`, as errors and the log name it.
    fn origin(&self) -> String {
        format!("{}://{}:{}", self.scheme, self.host, self.port)
    }
}

/// Whether `entry` (a normalized `hosts` entry) covers `target`:
/// `Some(true)` for a full origin, which may reach a private address too,
/// `Some(false)` for a bare host or wildcard, which may not.
fn covers(entry: &str, target: &Target) -> Option<bool> {
    if let Some((scheme, rest)) = entry.split_once("://") {
        let (host, port) = split_port(rest);
        let port = port.unwrap_or(if scheme == "http" { 80 } else { 443 });
        let same = scheme == target.scheme && host == target.host && port == target.port;
        return same.then_some(true);
    }
    if target.scheme != "https" || target.port != 443 || target.ip {
        return None;
    }
    let same = match entry.strip_prefix("*.") {
        Some(domain) => {
            target.host.len() > domain.len() + 1 && target.host.ends_with(&format!(".{domain}"))
        }
        None => target.host == entry,
    };
    same.then_some(false)
}

/// `host` and `port` of `host:port`, `[v6]:port` or a bare host.
fn split_port(rest: &str) -> (&str, Option<u16>) {
    if rest.starts_with('[') {
        return match rest.find(']') {
            Some(end) => {
                let port = rest[end + 1..]
                    .strip_prefix(':')
                    .and_then(|p| p.parse().ok());
                (&rest[..=end], port)
            }
            None => (rest, None),
        };
    }
    match rest.rsplit_once(':') {
        Some((host, port)) => match port.parse() {
            Ok(port) => (host, Some(port)),
            Err(_) => (rest, None),
        },
        None => (rest, None),
    }
}

/// Whether the plugin's `hosts` reach `target`, and whether a private
/// address is allowed there.
fn allowed(hosts: &[String], target: &Target) -> Result<bool, H7Error> {
    let found: Vec<bool> = hosts.iter().filter_map(|h| covers(h, target)).collect();
    if found.is_empty() {
        let origin = target.origin();
        return Err(H7Error::new(
            Code::NetHostDenied,
            format!("{origin} is not under the plugin's [permissions] network hosts"),
        )
        .detail("host", origin));
    }
    Ok(found.contains(&true))
}

/// Whether an address is on the public internet: not loopback, private,
/// link-local (cloud metadata lives there), shared, multicast, reserved or
/// unspecified, in IPv4 or IPv6, including IPv4 inside IPv6.
pub fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_unspecified()
                || v4.is_documentation()
                || a == 0
                || (a == 100 && (64..128).contains(&b)) // shared (CGNAT)
                || (a == 192 && b == 0 && c == 0) // IETF protocol assignments
                || (a == 198 && (b == 18 || b == 19)) // benchmarking
                || a >= 240) // reserved
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return public(IpAddr::V4(v4));
            }
            let s = v6.segments();
            // NAT64 (64:ff9b::/96) and IPv4-compatible (::a.b.c.d).
            if (s[0] == 0x64 && s[1] == 0xff9b && s[2..6] == [0; 4]) || s[..6] == [0; 6] {
                let ([a, b], [c, d]) = (s[6].to_be_bytes(), s[7].to_be_bytes());
                let v4 = std::net::Ipv4Addr::new(a, b, c, d);
                return public(IpAddr::V4(v4));
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link-local
                || (s[0] & 0xffc0) == 0xfec0 // site-local
                || (s[0] == 0x2001 && s[1] == 0x0db8)) // documentation
        }
    }
}

/// Resolves names as the system does, then keeps only public addresses
/// unless `private` is allowed. ureq connects only to what it returns, so
/// the address checked is the address used.
#[derive(Debug)]
struct Pinned {
    private: bool,
    /// The first address refused, for the error.
    refused: Arc<Mutex<Option<IpAddr>>>,
}

impl Resolver for Pinned {
    fn resolve(
        &self,
        uri: &http::Uri,
        config: &Config,
        timeout: NextTimeout,
    ) -> Result<ResolvedSocketAddrs, ureq::Error> {
        // The system's lookup fails with an I/O error for an unknown name.
        let all =
            (DefaultResolver::default().resolve(uri, config, timeout)).map_err(|e| match e {
                ureq::Error::Io(_) => ureq::Error::HostNotFound,
                other => other,
            })?;
        let mut kept = self.empty();
        for addr in all.iter() {
            if self.private || public(addr.ip()) {
                kept.push(*addr);
            } else {
                let mut refused = self.refused.lock().unwrap_or_else(|e| e.into_inner());
                if refused.is_none() {
                    *refused = Some(addr.ip());
                }
            }
        }
        if kept.is_empty() {
            return Err(ureq::Error::HostNotFound);
        }
        Ok(kept)
    }
}

/// The TLS library's cryptography, chosen once. rustls deprecates ring's
/// provider for lacking post-quantum key exchange; aws-lc-rs has it but
/// needs a heavier C toolchain on every platform H7 builds for.
#[allow(deprecated)]
fn crypto() -> Arc<rustls::crypto::CryptoProvider> {
    static PROVIDER: std::sync::OnceLock<Arc<rustls::crypto::CryptoProvider>> =
        std::sync::OnceLock::new();
    Arc::clone(PROVIDER.get_or_init(|| Arc::new(rustls::crypto::ring::default_provider())))
}

/// An agent for one hop: no proxy, no redirects of its own, no pooled
/// connections, statuses as responses, and `timeout` for all of it.
fn agent(private: bool, refused: &Arc<Mutex<Option<IpAddr>>>, timeout: Duration) -> ureq::Agent {
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(crypto())
        .build();
    let config = Config::builder()
        .proxy(None)
        .max_redirects(0)
        .max_redirects_will_error(false)
        .http_status_as_error(false)
        .max_idle_connections(0)
        .max_idle_connections_per_host(0)
        .timeout_global(Some(timeout))
        .tls_config(tls)
        .build();
    let resolver = Pinned {
        private,
        refused: Arc::clone(refused),
    };
    ureq::Agent::with_parts(config, DefaultConnector::default(), resolver)
}

fn bad(message: impl Into<String>) -> H7Error {
    H7Error::new(Code::BadArgument, message)
}

/// Checks what does not depend on the URL: the method, the headers' names
/// and values, and the limits.
fn check(request: &Request) -> Result<(), H7Error> {
    if !METHODS.contains(&request.method.as_str()) {
        return Err(bad(format!(
            "method {:?} is not one of {}",
            request.method,
            METHODS.join(", ")
        )));
    }
    for header in &request.headers {
        let name = header.name.to_ascii_lowercase();
        if FORBIDDEN.contains(&name.as_str()) || name.starts_with("proxy-") {
            return Err(bad(format!("the {} header is set by H7", header.name)));
        }
        if http::HeaderName::from_bytes(header.name.as_bytes()).is_err() {
            return Err(bad(format!("{:?} is not a header name", header.name)));
        }
        if http::HeaderValue::from_str(&header.value).is_err() {
            return Err(bad(format!(
                "the {} header's value has a character a header cannot hold",
                header.name
            )));
        }
    }
    Ok(())
}

/// The `User-Agent`: H7's and the plugin's names, then what the plugin
/// added.
fn user_agent(plugin: &str, headers: &[Header]) -> String {
    let mut agent = format!("h7/{} plugin/{plugin}", env!("CARGO_PKG_VERSION"));
    for header in headers {
        if header.name.eq_ignore_ascii_case("user-agent") && !header.value.trim().is_empty() {
            agent.push(' ');
            agent.push_str(header.value.trim());
        }
    }
    agent
}

/// Runs `request` for plugin `plugin`, whose `[permissions] network`
/// hosts are `hosts`, on this thread (the tests'; plugins go through
/// [`Net`]).
#[cfg(test)]
pub fn fetch(plugin: &str, hosts: &[String], request: Request) -> Result<Response, H7Error> {
    let deadline = Instant::now() + request.timeout.min(MAX_TIMEOUT);
    fetch_by(plugin, hosts, request, deadline)
}

/// Runs `request` as `fetch` does, but must be done by `deadline`: a request that waited in
/// the queue has that much less time.
fn fetch_by(
    plugin: &str,
    hosts: &[String],
    mut request: Request,
    deadline: Instant,
) -> Result<Response, H7Error> {
    check(&request)?;
    let timeout = request.timeout.min(MAX_TIMEOUT);
    let max_bytes = request.max_bytes.min(MAX_BYTES);
    let agent_name = user_agent(plugin, &request.headers);
    let mut url = Url::parse(&request.url).map_err(|e| bad(format!("{:?}: {e}", request.url)))?;
    for hop in 0..=MAX_HOPS {
        if !url.username().is_empty() || url.password().is_some() {
            return Err(bad("a URL cannot carry a user or password; use a header"));
        }
        let target = Target::of(&url)?;
        let private = allowed(hosts, &target)?;
        for header in &request.headers {
            if let Some(to) = &header.secret
                && covers_any(to, &target).is_none()
            {
                return Err(H7Error::new(
                    Code::PermDenied,
                    format!(
                        "the secret in the {} header may not go to {}",
                        header.name,
                        target.origin()
                    ),
                )
                .detail("host", target.origin()));
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(timed_out(timeout));
        }
        let refused = Arc::new(Mutex::new(None));
        let agent = agent(private, &refused, left);
        let mut builder = http::Request::builder()
            .method(request.method.as_str())
            .uri(without_trailing_dot(&url).as_str())
            .header("user-agent", agent_name.as_str());
        for header in &request.headers {
            if !header.name.eq_ignore_ascii_case("user-agent") {
                builder = builder.header(header.name.as_str(), header.value.as_str());
            }
        }
        // No body at all, not an empty one, for a request without.
        let sent = match request.body.clone() {
            Some(body) => builder.body(body).map(|r| agent.run(r)),
            None => builder.body(()).map(|r| agent.run(r)),
        };
        let response = sent
            .map_err(|e| bad(e.to_string()))?
            .map_err(|e| failed(e, &target, &refused, timeout))?;
        let status = response.status().as_u16();
        let location = response
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        if let (true, Some(location)) = (matches!(status, 301 | 302 | 303 | 307 | 308), location) {
            if hop == MAX_HOPS {
                return Err(H7Error::new(
                    Code::NetConnect,
                    format!("more than {MAX_HOPS} redirects"),
                ));
            }
            let next = url
                .join(&location)
                .map_err(|e| H7Error::new(Code::NetConnect, format!("a bad redirect: {e}")))?;
            let cross = Target::of(&next).map(|t| t != target).unwrap_or(true);
            if cross {
                request.headers.retain(|h| {
                    h.secret.is_none()
                        && !CREDENTIALS.contains(&h.name.to_ascii_lowercase().as_str())
                });
            }
            let to_get = (status == 303 && request.method != "HEAD")
                || (matches!(status, 301 | 302) && request.method == "POST");
            if to_get {
                request.method = "GET".to_string();
                request.body = None;
                request
                    .headers
                    .retain(|h| !h.name.eq_ignore_ascii_case("content-type"));
            }
            url = next;
            continue;
        }
        let mut headers = BTreeMap::new();
        for (name, value) in response.headers() {
            let value = String::from_utf8_lossy(value.as_bytes()).into_owned();
            headers
                .entry(name.as_str().to_string())
                .and_modify(|v: &mut String| {
                    v.push_str(", ");
                    v.push_str(&value);
                })
                .or_insert(value);
        }
        let mut body = Vec::new();
        // These have no body, whatever their headers say.
        let bodyless = request.method == "HEAD" || matches!(status, 100..=199 | 204 | 304);
        if !bodyless {
            let reader = response.into_body().into_reader();
            reader
                .take(max_bytes + 1)
                .read_to_end(&mut body)
                .map_err(|e| read_failed(&e, timeout))?;
            if body.len() as u64 > max_bytes {
                return Err(H7Error::new(
                    Code::NetTooLarge,
                    format!("the response is over {max_bytes} bytes"),
                ));
            }
        }
        return Ok(Response {
            status,
            headers,
            body,
            url: url.to_string(),
        });
    }
    Err(H7Error::new(
        Code::NetConnect,
        format!("more than {MAX_HOPS} redirects"),
    ))
}

/// Whether any of a secret's hosts covers `target`.
fn covers_any(hosts: &[String], target: &Target) -> Option<bool> {
    hosts.iter().find_map(|h| covers(h, target))
}

/// The URL with a trailing dot taken off its name (TLS names have none).
fn without_trailing_dot(url: &Url) -> Url {
    let mut url = url.clone();
    let bare = match url.host() {
        Some(url::Host::Domain(name)) => name.strip_suffix('.').map(str::to_string),
        _ => None,
    };
    if let Some(bare) = bare {
        let _ = url.set_host(Some(&bare));
    }
    url
}

fn timed_out(timeout: Duration) -> H7Error {
    H7Error::new(
        Code::NetTimeout,
        format!("no answer in {} ms", timeout.as_millis()),
    )
    .retry(None)
}

/// What went wrong sending a request or receiving its head.
fn failed(
    error: ureq::Error,
    target: &Target,
    refused: &Arc<Mutex<Option<IpAddr>>>,
    timeout: Duration,
) -> H7Error {
    let refused = *refused.lock().unwrap_or_else(|e| e.into_inner());
    if let (Some(ip), ureq::Error::HostNotFound) = (refused, &error) {
        return H7Error::new(
            Code::NetPrivateAddress,
            format!(
                "{} resolves to {ip}, a private address; only a full origin entry such as http://{}:{} may reach one",
                target.host, target.host, target.port
            ),
        )
        .detail("host", target.origin());
    }
    match error {
        ureq::Error::Timeout(_) => timed_out(timeout),
        ureq::Error::Io(e) if e.kind() == std::io::ErrorKind::TimedOut => timed_out(timeout),
        // rustls reports a failed handshake (a bad certificate) as I/O.
        ureq::Error::Io(e) if tls_failure(&e) => H7Error::new(
            Code::NetTls,
            format!("TLS with {} failed: {e}", target.host),
        ),
        ureq::Error::HostNotFound => H7Error::new(
            Code::NetDns,
            format!("cannot find the address of {}", target.host),
        )
        .retry(None),
        e @ (ureq::Error::Tls(_) | ureq::Error::Rustls(_) | ureq::Error::TlsRequired) => {
            H7Error::new(
                Code::NetTls,
                format!("TLS with {} failed: {e}", target.host),
            )
        }
        ureq::Error::BodyExceedsLimit(_) => {
            H7Error::new(Code::NetTooLarge, "the response is too large")
        }
        other => H7Error::new(
            Code::NetConnect,
            format!("talking to {} failed: {other}", target.origin()),
        )
        .retry(None),
    }
}

/// Whether an I/O error is the TLS library's.
fn tls_failure(error: &std::io::Error) -> bool {
    error
        .get_ref()
        .is_some_and(|inner| inner.downcast_ref::<rustls::Error>().is_some())
}

/// What went wrong reading a body.
fn read_failed(error: &std::io::Error, timeout: Duration) -> H7Error {
    if error.kind() == std::io::ErrorKind::TimedOut || error.to_string().contains("timeout") {
        return timed_out(timeout);
    }
    H7Error::new(
        Code::NetConnect,
        format!("reading the response failed: {error}"),
    )
    .retry(None)
}

/// Calls back with a request's result, on a worker thread.
pub type Done = Box<dyn FnOnce(Result<Response, H7Error>) + Send>;

/// The caps of a [`Net`].
#[derive(Debug, Clone, Copy)]
pub struct Limits {
    pub workers: usize,
    /// Requests waiting for a worker.
    pub queue: usize,
    /// One plugin's requests queued or running.
    pub in_flight: usize,
    /// One plugin's requests started in the last minute.
    pub per_minute: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Limits {
            workers: 4,
            queue: 64,
            in_flight: 8,
            per_minute: 64,
        }
    }
}

/// One plugin's use of the network lately.
#[derive(Default)]
struct Usage {
    in_flight: usize,
    started: VecDeque<Instant>,
}

impl Usage {
    /// Counts a new request, or says why it may not start.
    fn admit(&mut self, now: Instant, limits: &Limits) -> Result<(), H7Error> {
        while self
            .started
            .front()
            .is_some_and(|t| now.duration_since(*t) >= Duration::from_secs(60))
        {
            self.started.pop_front();
        }
        if self.in_flight >= limits.in_flight {
            return Err(H7Error::new(
                Code::NetTooMany,
                format!(
                    "{} requests of this plugin are still going",
                    limits.in_flight
                ),
            )
            .retry(Some(1000)));
        }
        if self.started.len() >= limits.per_minute {
            let after = self
                .started
                .front()
                .map(|t| 60_000 - now.duration_since(*t).as_millis().min(60_000) as u64);
            return Err(H7Error::new(
                Code::NetTooMany,
                format!("more than {} requests in a minute", limits.per_minute),
            )
            .retry(after));
        }
        self.in_flight += 1;
        self.started.push_back(now);
        Ok(())
    }

    /// Takes back the last [`Self::admit`]: the request never started.
    fn unadmit(&mut self) {
        self.in_flight = self.in_flight.saturating_sub(1);
        self.started.pop_back();
    }
}

struct Job {
    key: String,
    /// The request's deadline counts from when it was queued.
    deadline: Instant,
    plugin: String,
    hosts: Vec<String>,
    request: Request,
    done: Done,
}

/// The server's HTTP workers.
pub struct Net {
    queue: SyncSender<Job>,
    /// Kept so the queue stays open even with no worker.
    _jobs: Arc<Mutex<Receiver<Job>>>,
    usage: Arc<Mutex<BTreeMap<String, Usage>>>,
    limits: Limits,
}

impl Net {
    pub fn start() -> Net {
        Net::with_limits(Limits::default())
    }

    pub fn with_limits(limits: Limits) -> Net {
        let (queue, jobs) = mpsc::sync_channel::<Job>(limits.queue);
        let jobs = Arc::new(Mutex::new(jobs));
        let usage: Arc<Mutex<BTreeMap<String, Usage>>> = Arc::default();
        for n in 0..limits.workers {
            let (jobs, usage) = (Arc::clone(&jobs), Arc::clone(&usage));
            // A worker that cannot start leaves the others; with none,
            // requests wait in the queue until it is full.
            let _ = thread::Builder::new()
                .name(format!("h7-net-{n}"))
                .spawn(move || work(&jobs, &usage));
        }
        Net {
            queue,
            _jobs: jobs,
            usage,
            limits,
        }
    }

    /// Queues `request` for the plugin whose [`h7_lua::PluginId::key`] is
    /// `key`. `done` gets the result on a worker thread; it is not
    /// called when this returns an error.
    pub fn submit(
        &self,
        key: &str,
        plugin: &str,
        hosts: Vec<String>,
        request: Request,
        done: Done,
    ) -> Result<(), H7Error> {
        check(&request)?;
        let mut usage = self.usage.lock().unwrap_or_else(|e| e.into_inner());
        usage
            .entry(key.to_string())
            .or_default()
            .admit(Instant::now(), &self.limits)?;
        let job = Job {
            key: key.to_string(),
            deadline: Instant::now() + request.timeout.min(MAX_TIMEOUT),
            plugin: plugin.to_string(),
            hosts,
            request,
            done,
        };
        match self.queue.try_send(job) {
            Ok(()) => Ok(()),
            Err(TrySendError::Full(job) | TrySendError::Disconnected(job)) => {
                if let Some(u) = usage.get_mut(&job.key) {
                    u.unadmit();
                }
                Err(H7Error::new(
                    Code::NetTooMany,
                    "H7 has too many requests waiting; try again shortly",
                )
                .retry(Some(1000)))
            }
        }
    }
}

fn release(usage: &mut BTreeMap<String, Usage>, key: &str) {
    if let Some(u) = usage.get_mut(key) {
        u.in_flight = u.in_flight.saturating_sub(1);
    }
}

fn work(jobs: &Mutex<Receiver<Job>>, usage: &Mutex<BTreeMap<String, Usage>>) {
    loop {
        let job = {
            let jobs = jobs.lock().unwrap_or_else(|e| e.into_inner());
            jobs.recv()
        };
        let Ok(job) = job else { return };
        let Job {
            key,
            deadline,
            plugin,
            hosts,
            request,
            done,
        } = job;
        // A panic in a request or its callback must not take the worker.
        let result = panic::catch_unwind(AssertUnwindSafe(|| {
            fetch_by(&plugin, &hosts, request, deadline)
        }));
        release(&mut usage.lock().unwrap_or_else(|e| e.into_inner()), &key);
        let result = result
            .unwrap_or_else(|_| Err(H7Error::new(Code::Internal, "the request failed inside H7")));
        if panic::catch_unwind(AssertUnwindSafe(|| done(result))).is_err() {
            crate::log::write(format!("{plugin}: a request's callback panicked"));
        }
    }
}

#[cfg(test)]
mod tests;
