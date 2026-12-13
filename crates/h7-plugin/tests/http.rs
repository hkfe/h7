//! `h7.http.request` end to end: a test-only plugin, the real server, a local HTTP server.

#![allow(clippy::unwrap_used, clippy::expect_used)]

mod support;

use h7_server::http::test_server::TestServer;
use support::Harness;

fn manifest(port: u16) -> String {
    format!("[plugin]\napi = 2\n[permissions]\nnet = [\"127.0.0.1:{port}\"]\n")
}

#[tokio::test]
async fn a_plugin_reaches_its_listed_host_and_nothing_else() {
    let server = TestServer::start();
    let other = TestServer::start();
    let h = Harness::start_with(&["http-probe"], &[("http-probe", manifest(server.port))]).await;
    let s = h.session().await;

    h.run_command(&s, "fetch", &server.url("/hello"))
        .await
        .unwrap();
    assert_eq!(h.last_notice(&s).await, "200 hi");

    h.run_command(
        &s,
        "fetch",
        &server.url(&format!("/redirect-away?port={}", other.port)),
    )
    .await
    .unwrap();
    let refused = h.last_notice(&s).await;
    assert!(
        refused
            .starts_with("permission_denied: h7.http.request: redirect refused: http://127.0.0.1:"),
        "{refused}"
    );

    h.run_command(&s, "fetch", &other.url("/hello"))
        .await
        .unwrap();
    let refused = h.last_notice(&s).await;
    assert!(
        refused.starts_with(
            "permission_denied: plugin http-probe may not connect to http://127.0.0.1:"
        ),
        "{refused}"
    );
    assert_eq!(other.hits(), 0);

    h.run_command(&s, "fetch", &server.url("/big"))
        .await
        .unwrap();
    assert!(
        h.last_notice(&s)
            .await
            .starts_with("limit: h7.http.request: the response body is larger than")
    );
    h.finish().await;
}
