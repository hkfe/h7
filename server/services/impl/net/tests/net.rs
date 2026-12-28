#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use h7_identity::{Level, Tools};
use h7_services_api::pb::net as n;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_net::{Net, public};
use prost::Message;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;

/// Answers every connection with `response` as is.
async fn serve(response: &'static str) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 4096];
            let _ = sock.read(&mut buf).await;
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    port
}

/// Reads one whole request (head, then `content-length` bytes of body).
async fn read_request(sock: &mut TcpStream) -> String {
    let mut seen = Vec::new();
    let mut buf = [0u8; 4096];
    let head_end = loop {
        if let Some(i) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
            break i + 4;
        }
        let got = sock.read(&mut buf).await.unwrap();
        if got == 0 {
            return String::from_utf8_lossy(&seen).into_owned();
        }
        seen.extend_from_slice(&buf[..got]);
    };
    let head = String::from_utf8_lossy(&seen[..head_end]).to_ascii_lowercase();
    let length: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .map(|v| v.trim().parse().unwrap())
        .unwrap_or(0);
    while seen.len() < head_end + length {
        let got = sock.read(&mut buf).await.unwrap();
        if got == 0 {
            break;
        }
        seen.extend_from_slice(&buf[..got]);
    }
    String::from_utf8_lossy(&seen).into_owned()
}

/// Answers every connection with `response` and sends what it was asked.
async fn serve_seen(response: &'static str) -> (u16, mpsc::UnboundedReceiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let seen = read_request(&mut sock).await;
            let _ = tx.send(seen);
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    (port, rx)
}

/// Counts connections and answers none of them.
async fn count_accepts() -> (u16, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&accepted);
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((sock, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            held.push(sock);
        }
    });
    (port, accepted)
}

fn get(url: String, max_bytes: Option<u64>) -> n::RequestRequest {
    n::RequestRequest {
        method: "GET".into(),
        url,
        headers: vec![],
        body: None,
        timeout_ms: Some(5000),
        max_bytes,
        secret_headers: vec![],
    }
}

fn header(name: &str, value: &str) -> n::Header {
    n::Header {
        name: name.into(),
        value: value.into(),
    }
}

async fn call_err(
    ctx: &CallCtx,
    req: n::RequestRequest,
) -> Result<n::RequestReply, (String, String)> {
    unary(Net::new().dispatch(ctx, "request", &req.encode_to_vec()))
        .await
        .map(|b| n::RequestReply::decode(b.as_slice()).unwrap())
        .map_err(|e| (e.code, e.message))
}

async fn call(ctx: &CallCtx, req: n::RequestRequest) -> Result<n::RequestReply, String> {
    call_err(ctx, req).await.map_err(|(code, _)| code)
}

#[tokio::test]
async fn requests_an_allowed_host() {
    let port = serve("HTTP/1.1 200 OK\r\ncontent-length: 5\r\nx-h7: yes\r\n\r\nhello").await;
    let env = TestEnv::new();
    let ctx = env.i1(&["net:request", "net:127.0.0.1"]);
    let r = call(&ctx, get(format!("http://127.0.0.1:{port}/a"), None))
        .await
        .unwrap();
    assert_eq!(
        (r.status, r.body.as_slice(), r.truncated),
        (200, &b"hello"[..], false)
    );
    assert!(
        r.headers
            .iter()
            .any(|h| h.name == "x-h7" && h.value == "yes")
    );
    let cut = call(&ctx, get(format!("http://127.0.0.1:{port}/a"), Some(2)))
        .await
        .unwrap();
    assert_eq!((cut.body.as_slice(), cut.truncated), (&b"he"[..], true));
}

#[tokio::test]
async fn redirects_are_returned_not_followed() {
    let port =
        serve("HTTP/1.1 302 Found\r\nlocation: http://example.com/\r\ncontent-length: 0\r\n\r\n")
            .await;
    let env = TestEnv::new();
    let ctx = env.i1(&["net:request", "net:127.0.0.1"]);
    assert_eq!(
        call(&ctx, get(format!("http://127.0.0.1:{port}/"), None))
            .await
            .unwrap()
            .status,
        302
    );
}

#[tokio::test]
async fn hosts_and_urls_are_checked() {
    let env = TestEnv::new();
    let ctx = env.i1(&["net:request", "net:example.com"]);
    assert_eq!(
        call(&ctx, get("http://127.0.0.1:9/".into(), None))
            .await
            .unwrap_err(),
        "h7/net_host_not_allowed"
    );
    assert_eq!(
        call(&ctx, get("ftp://example.com/".into(), None))
            .await
            .unwrap_err(),
        "h7/net_bad_url"
    );
    assert_eq!(
        call(&ctx, get("not a url".into(), None)).await.unwrap_err(),
        "h7/net_bad_url"
    );
    assert!(Net::new().web("request"));
    let mut host_header = get("https://example.com/".into(), None);
    host_header.headers.push(header("Host", "other"));
    assert_eq!(
        call(&ctx, host_header).await.unwrap_err(),
        "h7/bad_argument"
    );
}

#[tokio::test]
async fn all_tools_never_reach_private_addresses() {
    let port = serve("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
    let env = TestEnv::new();
    let everything = env.i0(&["*"]);
    for url in [
        format!("http://127.0.0.1:{port}/"),
        format!("http://localhost:{port}/"),
        "http://169.254.169.254/latest/meta-data/".into(),
        "http://[::1]/".into(),
        "http://10.0.0.1/".into(),
    ] {
        assert_eq!(
            call(&everything, get(url.clone(), None)).await.unwrap_err(),
            "h7/net_private_address",
            "{url}"
        );
    }
    let named = env.i0(&["net:request", "net:127.0.0.1"]);
    assert_eq!(
        call(&named, get(format!("http://127.0.0.1:{port}/"), None))
            .await
            .unwrap()
            .status,
        200
    );
}

#[test]
fn public_addresses() {
    for ip in [
        "127.0.0.1",
        "10.1.2.3",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.169.254",
        "100.64.0.1",
        "0.0.0.0",
        "255.255.255.255",
        "::1",
        "::",
        "fe80::1",
        "fd00::1",
        "::ffff:127.0.0.1",
        "64:ff9b::a9fe:a9fe",
        "2002:7f00:1::",
        "2002:a9fe:a9fe::1",
        "2001:0:4136:e378:8000:63bf:3fff:fdd2",
        "64:ff9b:1::a01:203",
    ] {
        assert!(!public(ip.parse().unwrap()), "{ip}");
    }
    for ip in [
        "1.1.1.1",
        "93.184.216.34",
        "2606:4700:4700::1111",
        "2002:101:101::1",
    ] {
        assert!(public(ip.parse().unwrap()), "{ip}");
    }
}

#[tokio::test]
async fn refused_requests_never_connect() {
    let (port, accepted) = count_accepts().await;
    let env = TestEnv::new();
    let other = env.i1(&["net:request", "net:example.com"]);
    assert_eq!(
        call(&other, get(format!("http://127.0.0.1:{port}/"), None))
            .await
            .unwrap_err(),
        "h7/net_host_not_allowed"
    );
    let everything = env.i0(&["*"]);
    assert_eq!(
        call(&everything, get(format!("http://127.0.0.1:{port}/"), None))
            .await
            .unwrap_err(),
        "h7/net_private_address"
    );
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(accepted.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn h7_owns_some_headers() {
    let (port, accepted) = count_accepts().await;
    let env = TestEnv::new();
    let ctx = env.i1(&["net:request", "net:127.0.0.1"]);
    let url = format!("http://127.0.0.1:{port}/");
    let mut proxy = get(url.clone(), None);
    proxy.headers.push(header("Proxy-Authorization", "Basic x"));
    assert_eq!(call(&ctx, proxy).await.unwrap_err(), "h7/bad_argument");
    let mut injected = get(url.clone(), None);
    injected.headers.push(header("x-a", "1\r\nx-b: 2"));
    assert_eq!(call(&ctx, injected).await.unwrap_err(), "h7/bad_argument");
    let mut bad_name = get(url.clone(), None);
    bad_name.headers.push(header("x a", "1"));
    assert_eq!(call(&ctx, bad_name).await.unwrap_err(), "h7/bad_argument");
    assert_eq!(
        call(&ctx, get(format!("http://user:pw@127.0.0.1:{port}/"), None))
            .await
            .unwrap_err(),
        "h7/bad_argument"
    );
    let mut trace = get(url, None);
    trace.method = "TRACE".into();
    assert_eq!(call(&ctx, trace).await.unwrap_err(), "h7/bad_argument");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(accepted.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn names_itself_in_user_agent() {
    let (port, mut seen) = serve_seen("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
    let env = TestEnv::new();
    let version = env!("CARGO_PKG_VERSION");
    let ctx = env.i1(&["net:request", "net:127.0.0.1"]);
    let mut mine = get(format!("http://127.0.0.1:{port}/"), None);
    mine.headers.push(header("User-Agent", "mine/1"));
    assert_eq!(call(&ctx, mine).await.unwrap().status, 200);
    let head = seen.recv().await.unwrap().to_ascii_lowercase();
    assert!(
        head.contains(&format!("\r\nuser-agent: h7/{version} mine/1\r\n")),
        "{head}"
    );
    assert_eq!(head.matches("user-agent:").count(), 1, "{head}");

    let plugin = env.ctx(
        "plugin/demo",
        env.limits(Level::I1, &["net:request", "net:127.0.0.1"], false),
    );
    assert_eq!(
        call(&plugin, get(format!("http://127.0.0.1:{port}/"), None))
            .await
            .unwrap()
            .status,
        200
    );
    let head = seen.recv().await.unwrap().to_ascii_lowercase();
    assert!(
        head.contains(&format!("\r\nuser-agent: h7/{version} plugin/demo\r\n")),
        "{head}"
    );
}

#[tokio::test]
async fn a_post_sends_its_body() {
    let (port, mut seen) = serve_seen("HTTP/1.1 201 Created\r\ncontent-length: 0\r\n\r\n").await;
    let env = TestEnv::new();
    let ctx = env.i1(&["net:request", "net:127.0.0.1"]);
    let mut post = get(format!("http://127.0.0.1:{port}/x"), None);
    post.method = "post".into();
    post.body = Some(b"abc".to_vec());
    assert_eq!(call(&ctx, post).await.unwrap().status, 201);
    let request = seen.recv().await.unwrap();
    assert!(request.starts_with("POST /x HTTP/1.1\r\n"), "{request}");
    assert!(
        request
            .to_ascii_lowercase()
            .contains("\r\ncontent-length: 3\r\n"),
        "{request}"
    );
    assert!(request.ends_with("\r\n\r\nabc"), "{request}");
}

#[tokio::test]
async fn a_slow_host_times_out() {
    let (port, _accepted) = count_accepts().await;
    let env = TestEnv::new();
    let ctx = env.i1(&["net:request", "net:127.0.0.1"]);
    let mut slow = get(format!("http://127.0.0.1:{port}/a?token=s3cret#frag"), None);
    slow.timeout_ms = Some(300);
    let started = Instant::now();
    let (code, message) = call_err(&ctx, slow).await.unwrap_err();
    assert_eq!(code, "h7/net_failed");
    assert!(started.elapsed() < Duration::from_secs(4));
    assert!(message.contains("300 ms"), "{message}");
    assert!(
        !message.contains("s3cret") && !message.contains("frag"),
        "{message}"
    );
}

#[tokio::test]
async fn tls_to_a_plain_server_fails() {
    let port = serve("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
    let env = TestEnv::new();
    let ctx = env.i1(&["net:request", "net:127.0.0.1"]);
    assert_eq!(
        call(&ctx, get(format!("https://127.0.0.1:{port}/"), None))
            .await
            .unwrap_err(),
        "h7/net_failed"
    );
}

#[tokio::test]
async fn bodyless_statuses() {
    let not_modified = serve("HTTP/1.1 304 Not Modified\r\ncontent-encoding: gzip\r\n\r\n").await;
    let env = TestEnv::new();
    let ctx = env.i1(&["net:request", "net:127.0.0.1"]);
    let r = call(&ctx, get(format!("http://127.0.0.1:{not_modified}/"), None))
        .await
        .unwrap();
    assert_eq!((r.status, r.body.len(), r.truncated), (304, 0, false));
    let head_only = serve("HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\n").await;
    let mut head = get(format!("http://127.0.0.1:{head_only}/"), None);
    head.method = "HEAD".into();
    let r = call(&ctx, head).await.unwrap();
    assert_eq!((r.status, r.body.len(), r.truncated), (200, 0, false));
}

/// `<home>/secrets.toml` with plugin `w`'s `token` and plugin `x`'s.
fn plugin_secrets(env: &TestEnv) -> std::path::PathBuf {
    let file = env.home().join("secrets.toml");
    std::fs::create_dir_all(env.home()).unwrap();
    h7_store::atomic::write(
        &file,
        b"[secrets]\nVAULT = \"fake-vault-value\"\n[plugins.w]\ntoken = \"fake-w-token\"\n[plugins.x]\ntoken = \"fake-x-token\"\n",
    )
    .unwrap();
    file
}

fn secret(name: &str, key: &str) -> n::SecretHeader {
    n::SecretHeader {
        name: name.into(),
        key: key.into(),
        before: "Bearer ".into(),
        after: String::new(),
    }
}

fn plugin_ctx(env: &TestEnv, plugin: &str) -> CallCtx {
    env.ctx(
        &format!("plugin/{plugin}"),
        env.limits(Level::I1, &["net:request", "net:127.0.0.1"], false),
    )
}

#[tokio::test]
async fn a_plugin_sends_its_own_secret_as_a_header() {
    let (port, mut seen) = serve_seen("HTTP/1.1 200 OK\r\ncontent-length: 0\r\n\r\n").await;
    let env = TestEnv::new();
    let net = Net::new().with_secrets(plugin_secrets(&env));
    let mut req = get(format!("http://127.0.0.1:{port}/"), None);
    req.secret_headers.push(secret("Authorization", "token"));
    let r = unary(net.dispatch(&plugin_ctx(&env, "w"), "request", &req.encode_to_vec()))
        .await
        .unwrap();
    assert_eq!(n::RequestReply::decode(r.as_slice()).unwrap().status, 200);
    let asked = seen.recv().await.unwrap().to_ascii_lowercase();
    assert!(
        asked.contains("authorization: bearer fake-w-token"),
        "{asked}"
    );
    assert!(!asked.contains("fake-x-token"), "{asked}");
}

#[tokio::test]
async fn secret_headers_are_refused_unless_the_caller_owns_a_set_value() {
    let env = TestEnv::new();
    let net = Net::new().with_secrets(plugin_secrets(&env));
    let send = |ctx: CallCtx, key: &str, name: &str| {
        let mut req = get("http://127.0.0.1:9/".into(), None);
        req.secret_headers.push(secret(name, key));
        let net = &net;
        async move {
            unary(net.dispatch(&ctx, "request", &req.encode_to_vec()))
                .await
                .unwrap_err()
        }
    };
    // Not a plugin: a thread cannot name a plugin's secret.
    let thread = env.ctx(
        "thread/t1",
        env.limits(Level::I1, &["net:request", "net:127.0.0.1"], false),
    );
    let e = send(thread, "token", "Authorization").await;
    assert_eq!(e.code, "h7/bad_argument");
    // Another plugin's key is not its own: plugin y has none set.
    let e = send(plugin_ctx(&env, "y"), "token", "Authorization").await;
    assert_eq!(e.code, "h7/bad_argument");
    assert!(e.message.contains("not set"), "{}", e.message);
    // A vault name is not a plugin secret.
    let e = send(plugin_ctx(&env, "w"), "VAULT", "Authorization").await;
    assert_eq!(e.code, "h7/bad_argument");
    // A header H7 owns.
    let e = send(plugin_ctx(&env, "w"), "token", "Host").await;
    assert_eq!(e.code, "h7/bad_argument");
    // No service secrets file: refused.
    let mut req = get("http://127.0.0.1:9/".into(), None);
    req.secret_headers.push(secret("Authorization", "token"));
    let e = unary(Net::new().dispatch(&plugin_ctx(&env, "w"), "request", &req.encode_to_vec()))
        .await
        .unwrap_err();
    assert_eq!(e.code, "h7/bad_argument");
    assert!(!e.message.contains("fake-"), "{}", e.message);
}

/// A `net:*.<domain>` tool (a plugin's wildcard hosts entry) lets through
/// names under the domain only. The method check comes after the host
/// gate, so a bad method tells a host that passed the gate from one that
/// did not, with no lookup or connection.
#[tokio::test]
async fn a_wildcard_tool_allows_names_under_its_domain_only() {
    let env = TestEnv::new();
    let ctx = env.i1(&["net:request", "net:*.example.com"]);
    let gate = |url: &str| {
        let mut req = get(url.into(), None);
        req.method = "TRACE".into();
        let ctx = &ctx;
        async move { call(ctx, req).await.unwrap_err() }
    };
    for url in [
        "https://api.example.com/",
        "https://a.b.example.com/x",
        "https://API.Example.com./",
    ] {
        assert_eq!(gate(url).await, "h7/bad_argument", "{url}");
    }
    for url in [
        "https://example.com/",
        "https://evilexample.com/",
        "https://example.com.evil.net/",
        "https://api.example.co/",
        "http://10.0.0.1/",
    ] {
        assert_eq!(gate(url).await, "h7/net_host_not_allowed", "{url}");
    }
}

/// A response that redirects to `to` with `status`.
fn redirect(status: u16, to: &str) -> String {
    format!("HTTP/1.1 {status} Moved\r\nlocation: {to}\r\ncontent-length: 0\r\n\r\n")
}

/// Answers its connections with `responses` in turn (the last one again
/// after that) and sends what each asked.
async fn serve_in_turn(responses: Vec<String>) -> (u16, mpsc::UnboundedReceiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        let mut turn = 0;
        while let Ok((mut sock, _)) = listener.accept().await {
            let seen = read_request(&mut sock).await;
            let _ = tx.send(seen);
            let response = &responses[turn.min(responses.len() - 1)];
            turn += 1;
            let _ = sock.write_all(response.as_bytes()).await;
            let _ = sock.shutdown().await;
        }
    });
    (port, rx)
}

const OK_THERE: &str = "HTTP/1.1 200 OK\r\ncontent-length: 5\r\n\r\nthere";

/// Plugin `w`'s request with a cookie, a plain header, a typed body and
/// its secret `token` as `X-Token`.
fn plugin_post(url: String) -> n::RequestRequest {
    let mut req = get(url, None);
    req.method = "POST".into();
    req.body = Some(b"payload".to_vec());
    req.headers.push(header("Cookie", "c=1"));
    req.headers.push(header("Content-Type", "text/plain"));
    req.headers.push(header("X-Plain", "kept"));
    req.secret_headers.push(secret("X-Token", "token"));
    req
}

async fn plugin_call(
    net: &Net,
    ctx: &CallCtx,
    req: n::RequestRequest,
) -> Result<n::RequestReply, (String, String)> {
    unary(net.dispatch(ctx, "request", &req.encode_to_vec()))
        .await
        .map(|b| n::RequestReply::decode(b.as_slice()).unwrap())
        .map_err(|e| (e.code, e.message))
}

/// A plugin's request follows a redirect within the origin as on 0.5: a
/// 307 keeps the method, the body and every header, its secret included.
/// `url` is the URL that answered.
#[tokio::test]
async fn a_plugin_follows_a_redirect_within_the_origin_with_its_headers() {
    let (port, mut seen) = serve_in_turn(vec![redirect(307, "/b?q=1"), OK_THERE.into()]).await;
    let env = TestEnv::new();
    let net = Net::new().with_secrets(plugin_secrets(&env));
    let ctx = plugin_ctx(&env, "w");
    let r = plugin_call(
        &net,
        &ctx,
        plugin_post(format!("http://127.0.0.1:{port}/a")),
    )
    .await
    .unwrap();
    assert_eq!(
        (r.status, r.body.as_slice(), r.url),
        (
            200,
            &b"there"[..],
            Some(format!("http://127.0.0.1:{port}/b?q=1"))
        )
    );
    let _first = seen.recv().await.unwrap();
    let asked = seen.recv().await.unwrap().to_ascii_lowercase();
    assert!(asked.starts_with("post /b?q=1 "), "{asked}");
    for kept in [
        "x-token: bearer fake-w-token",
        "cookie: c=1",
        "content-type: text/plain",
        "x-plain: kept",
        "payload",
    ] {
        assert!(asked.contains(kept), "{kept} not in {asked}");
    }
}

/// A hop to another origin (here another port) drops Authorization,
/// Cookie and every secret header, whatever the secret's setting allows,
/// and a 303 turns the POST into a GET without a body.
#[tokio::test]
async fn a_redirect_to_another_origin_drops_credentials_and_secrets() {
    let (last, mut at_last) = serve_seen(OK_THERE).await;
    let to = format!("http://127.0.0.1:{last}/c");
    let (first, mut at_first) = serve_in_turn(vec![redirect(303, &to)]).await;
    let env = TestEnv::new();
    let net = Net::new().with_secrets(plugin_secrets(&env));
    let ctx = plugin_ctx(&env, "w");
    let mut req = plugin_post(format!("http://127.0.0.1:{first}/a"));
    req.headers.push(header("Authorization", "Basic plain"));
    let r = plugin_call(&net, &ctx, req).await.unwrap();
    assert_eq!((r.status, r.url), (200, Some(to)));
    let asked_first = at_first.recv().await.unwrap().to_ascii_lowercase();
    assert!(
        asked_first.contains("x-token: bearer fake-w-token"),
        "{asked_first}"
    );
    let asked = at_last.recv().await.unwrap().to_ascii_lowercase();
    assert!(asked.starts_with("get /c "), "{asked}");
    assert!(asked.contains("x-plain: kept"), "{asked}");
    for gone in [
        "fake-w-token",
        "x-token",
        "cookie",
        "authorization",
        "content-type",
        "payload",
    ] {
        assert!(!asked.contains(gone), "{gone} in {asked}");
    }
}

/// Every hop passes the host gate again: a redirect to a host the grant
/// does not allow is refused before anything is sent to it.
#[tokio::test]
async fn a_redirect_to_an_ungranted_host_is_refused() {
    let env = TestEnv::new();
    let ctx = plugin_ctx(&env, "w");
    for to in ["http://example.invalid/", "ftp://127.0.0.1/"] {
        let (port, _seen) = serve_in_turn(vec![redirect(302, to)]).await;
        let e = plugin_call(
            &Net::new(),
            &ctx,
            get(format!("http://127.0.0.1:{port}/"), None),
        )
        .await
        .unwrap_err();
        let want = if to.starts_with("ftp") {
            "h7/net_bad_url"
        } else {
            "h7/net_host_not_allowed"
        };
        assert_eq!(e.0, want, "{to}");
    }
}

/// Every hop passes the private-address rule again: a grant that names
/// 127.0.0.1 and allows the rest through all tools reaches 127.0.0.1, but
/// not a loopback, private or metadata address it is redirected to.
#[tokio::test]
async fn a_redirect_to_a_private_address_is_refused() {
    let (never, accepted) = count_accepts().await;
    let env = TestEnv::new();
    let mut limits = env.limits(Level::I0, &["*"], false);
    limits.tools = Tools::all_and(["net:127.0.0.1"]);
    let ctx = env.ctx("plugin/w", limits);
    for to in [
        format!("http://localhost:{never}/"),
        format!("http://[::1]:{never}/"),
        "http://169.254.169.254/latest/meta-data/".to_string(),
        "http://10.0.0.1/".to_string(),
    ] {
        let (port, _seen) = serve_in_turn(vec![redirect(302, &to)]).await;
        let e = plugin_call(
            &Net::new(),
            &ctx,
            get(format!("http://127.0.0.1:{port}/"), None),
        )
        .await
        .unwrap_err();
        assert_eq!(e.0, "h7/net_private_address", "{to}");
    }
    assert_eq!(accepted.load(Ordering::SeqCst), 0);
}

/// At most 5 redirects, as on 0.5.
#[tokio::test]
async fn a_plugin_follows_at_most_five_redirects() {
    let (port, mut seen) = serve_in_turn(vec![redirect(302, "/again")]).await;
    let env = TestEnv::new();
    let e = plugin_call(
        &Net::new(),
        &plugin_ctx(&env, "w"),
        get(format!("http://127.0.0.1:{port}/"), None),
    )
    .await
    .unwrap_err();
    assert_eq!(e.0, "h7/net_failed");
    assert!(e.1.contains("more than 5 redirects"), "{}", e.1);
    let mut asked = 0;
    while seen.try_recv().is_ok() {
        asked += 1;
    }
    assert_eq!(asked, 6);
}
