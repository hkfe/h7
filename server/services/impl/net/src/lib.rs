//! The net service: HTTP to hosts the caller's grant names. The address
//! rules are 0.5's (`server/h7-server/src/net.rs`).
//!
//! Every refusal happens before a socket opens. A plugin's request
//! follows redirects as on 0.5 (at most [`MAX_HOPS`]); every hop passes the
//! same host and address checks before anything is sent to it, and a hop
//! to another origin drops `Authorization`, `Cookie` and every secret
//! header. Any other caller gets a redirect back as the reply. No proxy is
//! used: `HTTP(S)_PROXY` would connect to names this check never saw.
//!
//! A plugin's secret settings go out as `secret_headers` (0.5's Secret
//! handles): the call names a key, and the value is read here from the
//! `[plugins.<caller>]` table of `secrets.toml`, for the calling plugin
//! only (its name comes from its address, never from the call). The
//! plugin runtime has already checked the URL's host against the
//! setting's `hosts`; a redirect keeps the header only within that
//! origin. The value is never logged or returned; its header is marked
//! sensitive.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use h7_identity::Tools;
use h7_services_api::errors::NetError;
use h7_services_api::net::{self, NetService};
use h7_services_api::pb::net as n;
use h7_services_api::rt;
use h7_services_host::{CallCtx, Hosted, bad_argument, internal};
use reqwest::header::{HeaderName, HeaderValue};
use zeroize::Zeroizing;

/// The body a reply carries when the call names no `max_bytes`, and the
/// most it may name (0.5's limits: 8 MiB, at most 32 MiB).
pub const DEFAULT_BODY: u64 = 8 << 20;
pub const MAX_BODY: u64 = 32 << 20;

/// `timeout_ms` when the call names none, and the most it may name.
const DEFAULT_TIMEOUT_MS: u32 = 30_000;
const MAX_TIMEOUT_MS: u32 = 120_000;

/// The time a call gets: `timeout_ms` or the default, at most
/// `MAX_TIMEOUT_MS` and at least 1 ms (0 would fail every call at once).
fn timeout_of(asked: Option<u32>) -> u32 {
    asked.unwrap_or(DEFAULT_TIMEOUT_MS).clamp(1, MAX_TIMEOUT_MS)
}

/// The body a call keeps: `max_bytes` or the default, at most `MAX_BODY`.
fn body_limit(asked: Option<u64>) -> u64 {
    asked.unwrap_or(DEFAULT_BODY).min(MAX_BODY)
}

/// Runs `fut` for at most `ms`; `None` when the time ran out.
async fn within<T>(ms: u64, fut: impl Future<Output = T>) -> Option<T> {
    tokio::time::timeout(Duration::from_millis(ms), fut)
        .await
        .ok()
}

/// Headers a caller may not set: H7 or the connection owns them. Any
/// `proxy-` header is refused as well (no proxy is ever used).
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

/// The methods a call may use (0.5's list: no `TRACE`, no `CONNECT`).
const METHODS: [&str; 6] = ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"];

/// Whether an address is on the public internet: not loopback, private,
/// link-local (cloud metadata lives there), shared, multicast, reserved or
/// unspecified, in IPv4 or IPv6, including IPv4 inside IPv6. Copied from 0.5.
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
            // 6to4 (2002::/16) carries an IPv4 in its next 32 bits.
            if s[0] == 0x2002 {
                let ([a, b], [c, d]) = (s[1].to_be_bytes(), s[2].to_be_bytes());
                let v4 = std::net::Ipv4Addr::new(a, b, c, d);
                return public(IpAddr::V4(v4));
            }
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (s[0] & 0xfe00) == 0xfc00 // unique local
                || (s[0] & 0xffc0) == 0xfe80 // link-local
                || (s[0] & 0xffc0) == 0xfec0 // site-local
                || (s[0] == 0x2001 && s[1] == 0x0db8) // documentation
                || (s[0] == 0x2001 && s[1] == 0) // Teredo (hides an IPv4)
                || (s[0] == 0x64 && s[1] == 0xff9b && s[2] == 1)) // local NAT64
        }
    }
}

/// Resolves names as the system does and keeps only public addresses.
/// reqwest connects only to what it returns, so the address checked is the
/// address used (no DNS rebinding). reqwest never asks a resolver about an
/// IP literal, which is why `request` checks literals itself.
struct Pinned;

/// A name `Pinned` found no public address for.
#[derive(Debug)]
struct NoPublicAddress {
    host: String,
}

impl std::fmt::Display for NoPublicAddress {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} has no public address", self.host)
    }
}

impl std::error::Error for NoPublicAddress {}

impl reqwest::dns::Resolve for Pinned {
    fn resolve(&self, name: reqwest::dns::Name) -> reqwest::dns::Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let kept: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 0))
                .await?
                .filter(|a| public(a.ip()))
                .collect();
            if kept.is_empty() {
                return Err(
                    Box::new(NoPublicAddress { host }) as Box<dyn std::error::Error + Send + Sync>
                );
            }
            Ok(Box::new(kept.into_iter()) as reqwest::dns::Addrs)
        })
    }
}

/// The net service. Holds two HTTP clients and no state.
pub struct Net {
    /// For hosts the grant allows only through all tools: public addresses only.
    public_only: Result<reqwest::Client, reqwest::Error>,
    /// For hosts the grant names itself (`net:<host>`).
    named: Result<reqwest::Client, reqwest::Error>,
    /// `<home>/secrets.toml`, for plugins' secret headers; `None`: every
    /// secret header is refused.
    secrets: Option<PathBuf>,
}

impl Default for Net {
    fn default() -> Self {
        Net::new()
    }
}

/// A client that never follows a redirect, never uses a proxy and keeps no
/// idle connection. A client that cannot start is kept as its error: every
/// call then fails as `internal`, never with a looser default client.
fn client(pinned: bool) -> Result<reqwest::Client, reqwest::Error> {
    let builder = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .pool_max_idle_per_host(0);
    let builder = if pinned {
        builder.dns_resolver(Arc::new(Pinned))
    } else {
        builder
    };
    builder.build()
}

impl Net {
    pub fn new() -> Net {
        Net {
            public_only: client(true),
            named: client(false),
            secrets: None,
        }
    }

    /// The service reading plugins' secret headers from `file`
    /// (`<home>/secrets.toml`).
    pub fn with_secrets(mut self, file: PathBuf) -> Net {
        self.secrets = Some(file);
        self
    }

    /// The value of `secret_headers` entry `h`, for the calling plugin.
    async fn secret_header(
        &self,
        ctx: &CallCtx,
        h: &n::SecretHeader,
    ) -> Result<(HeaderName, HeaderValue), NetError> {
        let Some(plugin) = ctx.plugin_name().map(str::to_owned) else {
            return Err(refuse(
                "only a plugin sends secret headers, for its own secret settings".into(),
            ));
        };
        let name = header_name(&h.name)?;
        let Some(file) = self.secrets.clone() else {
            return Err(refuse(format!(
                "{plugin}'s secret setting {} is not set",
                h.key
            )));
        };
        let key = h.key.clone();
        let who = plugin.clone();
        let value =
            tokio::task::spawn_blocking(move || h7_svc_secrets::plugin_value(&file, &who, &key))
                .await
                .map_err(|e| NetError::Other(internal(format!("reading secrets.toml: {e}"))))?
                .map_err(|e| NetError::Other(internal(format!("reading secrets.toml: {e}"))))?;
        let Some(value) = value else {
            return Err(refuse(format!(
                "{plugin}'s secret setting {} is not set",
                h.key
            )));
        };
        let mut text = Zeroizing::new(String::with_capacity(
            h.before.len() + value.len() + h.after.len(),
        ));
        text.push_str(&h.before);
        text.push_str(&value);
        text.push_str(&h.after);
        let mut header = HeaderValue::from_str(&text).map_err(|_| {
            refuse(format!(
                "the {} header has a character a header cannot carry",
                h.name
            ))
        })?;
        header.set_sensitive(true);
        Ok((name, header))
    }
}

/// Whether the grant names `tool` itself, not only through all tools.
/// It reads the grant's effective tools, the same set `CallCtx::allows`
/// checks, so the gate and this rule never disagree.
fn names(ctx: &CallCtx, tool: &str) -> bool {
    match &ctx.grant().effective.tools {
        Tools::All => false,
        Tools::AllAnd(named) | Tools::Only(named) => named.contains(tool),
    }
}

/// A URL as errors show it: no user, password, query or fragment.
fn shown(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.set_query(None);
            url.set_fragment(None);
            url.to_string()
        }
        Err(_) => {
            let mut cut = raw.split(['?', '#']).next().unwrap_or_default().to_owned();
            if let Some(start) = cut.find("://").map(|i| i + 3) {
                let end = cut[start..].find('/').map_or(cut.len(), |i| start + i);
                if let Some(at) = cut[start..end].rfind('@') {
                    cut.replace_range(start..=start + at, "");
                }
            }
            cut.chars().take(200).collect()
        }
    }
}

/// The host part of the tool name `net:<host>`: lowercase ASCII (names are
/// already punycode), one trailing dot dropped (also from the URL sent, so
/// `example.com.` needs no grant of its own), IPv6 in brackets. `None` when
/// the URL has no host.
fn host_of(url: &mut url::Url) -> Option<String> {
    match url.host()? {
        url::Host::Domain(d) => {
            let lower = d.to_ascii_lowercase();
            let bare = lower.strip_suffix('.').unwrap_or(&lower).to_owned();
            if bare.is_empty() {
                return None;
            }
            if bare != d {
                url.set_host(Some(&bare)).ok()?;
            }
            Some(bare)
        }
        url::Host::Ipv4(ip) => Some(ip.to_string()),
        url::Host::Ipv6(ip) => Some(format!("[{ip}]")),
    }
}

/// A reqwest error as text, without the URL reqwest puts in it (its query
/// may carry a token), with its causes.
fn why(e: &(dyn std::error::Error + 'static)) -> String {
    let mut out = e.to_string();
    let mut cause = e.source();
    while let Some(c) = cause {
        let text = c.to_string();
        if !out.contains(&text) {
            out.push_str(": ");
            out.push_str(&text);
        }
        cause = c.source();
    }
    out
}

fn refuse(message: String) -> NetError {
    NetError::Other(bad_argument(message))
}

/// A header name a caller may set: not one H7 or the connection owns.
fn header_name(raw: &str) -> Result<HeaderName, NetError> {
    let lower = raw.to_ascii_lowercase();
    if FORBIDDEN.contains(&lower.as_str()) || lower.starts_with("proxy-") {
        return Err(refuse(format!("the {raw} header is set by H7")));
    }
    HeaderName::from_bytes(raw.as_bytes())
        .map_err(|_| refuse(format!("{raw:?} is not a header name")))
}

/// The most redirects a plugin's request follows (0.5's limit).
pub const MAX_HOPS: usize = 5;

/// Headers a redirect to another origin drops, with every secret header,
/// as on 0.5 (`proxy-` headers are never sent at all).
const CREDENTIALS: [&str; 2] = ["authorization", "cookie"];

/// The statuses a plugin's request follows when they carry a `Location`.
fn redirects(status: u16) -> bool {
    matches!(status, 301 | 302 | 303 | 307 | 308)
}

/// The checks on a URL before anything is sent to it, on the first hop
/// and on every redirect: http(s), no user or password, and a host the
/// grant allows by name (`net:<host>`) or under a `net:*.<domain>` tool (a
/// plugin's wildcard hosts entry, as in 0.5). Returns the host and its
/// `net:<host>` tool.
fn gate(ctx: &CallCtx, url: &mut url::Url) -> Result<(String, String), NetError> {
    let seen = shown(url.as_str());
    let bad = || NetError::NetBadUrl { url: seen.clone() };
    if !matches!(url.scheme(), "http" | "https") {
        return Err(bad());
    }
    if !url.username().is_empty() || url.password().is_some() {
        return Err(refuse(
            "a URL cannot carry a user or password; use a header".into(),
        ));
    }
    let host = host_of(url).ok_or_else(bad)?;
    let tool = format!("net:{host}");
    // A wildcard never names the host, so it never reaches a private
    // address (`Net::reach`).
    if !ctx.allows(&tool) && !ctx.grant().effective.tools.net_wildcard_covers(&host) {
        return Err(NetError::NetHostNotAllowed { host });
    }
    Ok((host, tool))
}

/// What is left of a call's `ms` since `started`, in ms.
fn left_ms(ms: u32, started: Instant) -> u64 {
    u64::from(ms).saturating_sub(u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX))
}

/// The call ran out of time while talking to `url`.
fn late(url: &url::Url, ms: u32) -> NetError {
    NetError::NetFailed {
        url: shown(url.as_str()),
        why: format!("no answer in {ms} ms"),
    }
}

/// A request to `url` that failed.
fn failed(e: reqwest::Error, url: &url::Url, ms: u32) -> NetError {
    if e.is_timeout() {
        return late(url, ms);
    }
    NetError::NetFailed {
        url: shown(url.as_str()),
        why: why(&e.without_url()),
    }
}

impl Net {
    /// The client for one hop to `url` (which `gate` passed), after the
    /// private-address rule: only a grant that names the host itself may
    /// reach a loopback, private or metadata address.
    async fn reach(
        &self,
        ctx: &CallCtx,
        url: &url::Url,
        host: &str,
        tool: &str,
        ms: u32,
        started: Instant,
    ) -> Result<&reqwest::Client, NetError> {
        let private_ok = names(ctx, tool);
        if !private_ok {
            let ips: Vec<IpAddr> = match url.host() {
                Some(url::Host::Ipv4(ip)) => vec![IpAddr::V4(ip)],
                Some(url::Host::Ipv6(ip)) => vec![IpAddr::V6(ip)],
                _ => {
                    // Inside the call's time: a slow resolver must not
                    // hold the call past `timeout_ms`.
                    let port = url.port_or_known_default().unwrap_or(80);
                    within(left_ms(ms, started), tokio::net::lookup_host((host, port)))
                        .await
                        .ok_or_else(|| late(url, ms))?
                        .map(|a| a.map(|a| a.ip()).collect())
                        .unwrap_or_default()
                }
            };
            // A name with no public address at all gets a clear code
            // here; `Pinned` drops any private address a name also has
            // (and any a later lookup returns). A name that does not
            // resolve fails in `Pinned` as `net_failed`.
            if !ips.is_empty() && !ips.iter().copied().any(public) {
                return Err(NetError::NetPrivateAddress {
                    host: host.to_owned(),
                });
            }
        }
        let client = if private_ok {
            &self.named
        } else {
            &self.public_only
        };
        client.as_ref().map_err(|e| {
            NetError::Other(internal(format!(
                "the HTTP client could not start: {}",
                why(e)
            )))
        })
    }
}

/// One header to send; `secret`: its value is a plugin's secret setting.
struct Outgoing {
    name: HeaderName,
    value: HeaderValue,
    secret: bool,
}

impl NetService<CallCtx> for Net {
    fn request<'a>(
        &'a self,
        ctx: &'a CallCtx,
        req: n::RequestRequest,
    ) -> rt::BoxFuture<'a, Result<n::RequestReply, NetError>> {
        Box::pin(async move {
            let mut url = url::Url::parse(&req.url).map_err(|_| NetError::NetBadUrl {
                url: shown(&req.url),
            })?;
            let (mut host, mut tool) = gate(ctx, &mut url)?;

            let upper = req.method.to_ascii_uppercase();
            if !METHODS.contains(&upper.as_str()) {
                return Err(refuse(format!(
                    "{} is not an HTTP method H7 sends",
                    req.method
                )));
            }
            let mut method = reqwest::Method::from_bytes(upper.as_bytes())
                .map_err(|_| refuse(format!("{} is not an HTTP method", req.method)))?;

            let mut headers = Vec::with_capacity(req.headers.len() + req.secret_headers.len());
            let mut agent = format!("h7/{}", env!("CARGO_PKG_VERSION"));
            if let Some(plugin) = ctx.plugin_name() {
                agent.push_str(" plugin/");
                agent.push_str(plugin);
            }
            for h in &req.headers {
                let name = header_name(&h.name)?;
                let value = HeaderValue::from_str(&h.value).map_err(|_| {
                    refuse(format!(
                        "the {} header has a character a header cannot carry",
                        h.name
                    ))
                })?;
                if name == reqwest::header::USER_AGENT {
                    let own = h.value.trim();
                    if !own.is_empty() {
                        agent.push(' ');
                        agent.push_str(own);
                    }
                } else {
                    headers.push(Outgoing {
                        name,
                        value,
                        secret: false,
                    });
                }
            }
            for h in &req.secret_headers {
                if HeaderName::from_bytes(h.name.as_bytes())
                    .is_ok_and(|n| n == reqwest::header::USER_AGENT)
                {
                    return Err(refuse("a secret cannot be the User-Agent header".into()));
                }
                let (name, value) = self.secret_header(ctx, h).await?;
                headers.push(Outgoing {
                    name,
                    value,
                    secret: true,
                });
            }
            let agent = HeaderValue::from_str(&agent).map_err(|_| {
                refuse("the User-Agent header has a character a header cannot carry".into())
            })?;

            let ms = timeout_of(req.timeout_ms);
            let started = Instant::now();
            // A plugin's request follows redirects as on 0.5; any other
            // caller gets the 3xx back. Every hop passes `gate` and
            // `reach` again before anything is sent to it.
            let follow = ctx.plugin_name().is_some();
            let mut body = req.body;
            let mut hop = 0;
            let mut resp = loop {
                let client = self.reach(ctx, &url, &host, &tool, ms, started).await?;
                // What the lookups and earlier hops used is gone from the
                // request's time.
                let left = left_ms(ms, started);
                if left == 0 {
                    return Err(late(&url, ms));
                }
                let mut builder = client
                    .request(method.clone(), url.clone())
                    .timeout(Duration::from_millis(left))
                    .header(reqwest::header::USER_AGENT, agent.clone());
                for h in &headers {
                    builder = builder.header(h.name.clone(), h.value.clone());
                }
                if let Some(body) = body.clone() {
                    builder = builder.body(body);
                }
                let resp = builder.send().await.map_err(|e| failed(e, &url, ms))?;
                let status = resp.status().as_u16();
                let location = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .map(str::to_owned);
                let (true, true, Some(location)) = (follow, redirects(status), location) else {
                    break resp;
                };
                if hop == MAX_HOPS {
                    return Err(NetError::NetFailed {
                        url: shown(url.as_str()),
                        why: format!("more than {MAX_HOPS} redirects"),
                    });
                }
                let mut next = url.join(&location).map_err(|_| NetError::NetFailed {
                    url: shown(url.as_str()),
                    why: "a redirect to something that is not a URL".into(),
                })?;
                (host, tool) = gate(ctx, &mut next)?;
                if next.origin() != url.origin() {
                    // Another origin: no credentials and no secret, as on
                    // 0.5, whatever hosts the secret's setting lists.
                    headers.retain(|h| !h.secret && !CREDENTIALS.contains(&h.name.as_str()));
                }
                let to_get = (status == 303 && method != reqwest::Method::HEAD)
                    || (matches!(status, 301 | 302) && method == reqwest::Method::POST);
                if to_get {
                    method = reqwest::Method::GET;
                    body = None;
                    headers.retain(|h| h.name != reqwest::header::CONTENT_TYPE);
                }
                url = next;
                hop += 1;
            };

            let status = u32::from(resp.status().as_u16());
            let headers = resp
                .headers()
                .iter()
                .map(|(k, v)| n::Header {
                    name: k.as_str().to_owned(),
                    value: String::from_utf8_lossy(v.as_bytes()).into_owned(),
                })
                .collect();
            let max = usize::try_from(body_limit(req.max_bytes)).unwrap_or(usize::MAX);
            let mut body = Vec::new();
            let mut truncated = false;
            while let Some(chunk) = resp.chunk().await.map_err(|e| failed(e, &url, ms))? {
                let room = max.saturating_sub(body.len());
                if chunk.len() > room {
                    body.extend_from_slice(&chunk[..room]);
                    truncated = true;
                    break;
                }
                body.extend_from_slice(&chunk);
            }
            Ok(n::RequestReply {
                status,
                headers,
                body,
                truncated,
                url: Some(url.to_string()),
            })
        })
    }
}

impl Hosted for Net {
    fn key(&self) -> &'static str {
        "net"
    }

    fn dispatch<'a>(
        &'a self,
        ctx: &'a CallCtx,
        method: &str,
        args: &[u8],
    ) -> Result<rt::Dispatched<'a>, rt::ServiceError> {
        net::dispatch(self, ctx, method, args)
    }

    fn web(&self, method: &str) -> bool {
        method == "request"
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::{MAX_BODY, MAX_TIMEOUT_MS, body_limit, host_of, shown, timeout_of, within};
    use std::time::{Duration, Instant};

    #[test]
    fn timeouts_are_kept_in_range() {
        assert_eq!(timeout_of(None), 30_000);
        assert_eq!(timeout_of(Some(0)), 1);
        assert_eq!(timeout_of(Some(300)), 300);
        assert_eq!(timeout_of(Some(u32::MAX)), MAX_TIMEOUT_MS);
    }

    #[test]
    fn body_limits_are_0_5_s() {
        assert_eq!(body_limit(None), 8 << 20);
        assert_eq!(body_limit(Some(2)), 2);
        assert_eq!(body_limit(Some(20 << 20)), 20 << 20);
        assert_eq!(body_limit(Some(u64::MAX)), MAX_BODY);
        assert_eq!(MAX_BODY, 32 << 20);
    }

    #[tokio::test]
    async fn a_lookup_that_never_answers_ends_in_time() {
        let started = Instant::now();
        assert_eq!(within(50, std::future::pending::<()>()).await, None);
        assert!(started.elapsed() < Duration::from_secs(2));
        assert_eq!(within(1000, async { 7 }).await, Some(7));
    }

    fn host(raw: &str) -> (Option<String>, String) {
        let mut url = url::Url::parse(raw).unwrap();
        (host_of(&mut url), url.to_string())
    }

    #[test]
    fn hosts_are_named_as_grants_name_them() {
        assert_eq!(
            host("http://Example.COM:8080/a").0.as_deref(),
            Some("example.com")
        );
        assert_eq!(
            host("https://example.com./a"),
            (Some("example.com".into()), "https://example.com/a".into())
        );
        assert_eq!(host("http://[::1]:80/").0.as_deref(), Some("[::1]"));
        assert_eq!(host("http://127.0.0.1/").0.as_deref(), Some("127.0.0.1"));
        assert_eq!(
            host("http://B\u{fc}cher.example/").0.as_deref(),
            Some("xn--bcher-kva.example")
        );
    }

    #[test]
    fn shown_urls_carry_no_secrets() {
        assert_eq!(
            shown("https://user:pw@example.com/a?token=s3cret#frag"),
            "https://example.com/a"
        );
        assert_eq!(shown("ftp://example.com/"), "ftp://example.com/");
        assert_eq!(shown("not a url"), "not a url");
        assert_eq!(shown("http://user:pw@[bad/x?token=s3cret"), "http://[bad/x");
        assert_eq!(shown(&"x".repeat(500)).len(), 200);
    }
}
