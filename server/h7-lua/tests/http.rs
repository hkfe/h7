//! `h7.http` from a plugin's side, with a stand-in for the network.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use h7_lua::error::{Code, H7Error};
use h7_lua::{HttpRequest, HttpResponse, NetAccess, PluginId, Scripts, Setup, UiPiece};

/// A request started: its id, plugin, declared hosts and request.
type Started = (u64, String, Vec<String>, HttpRequest);

/// Records what plugins were let reach and the requests started.
#[derive(Default)]
struct FakeNet {
    allowed: Mutex<Vec<(String, String)>>,
    started: Mutex<Vec<Started>>,
    /// The next start fails with this.
    refuse: Mutex<Option<H7Error>>,
}

impl FakeNet {
    fn access(self: &Arc<Self>) -> NetAccess {
        let (a, b, c) = (self.clone(), self.clone(), self.clone());
        NetAccess {
            allowed: Arc::new(move |p: &PluginId, host: &str| {
                (a.allowed.lock().unwrap().iter()).any(|(x, y)| *x == p.name && y == host)
            }),
            allow: Arc::new(move |p: &PluginId, hosts: &[String]| {
                let mut allowed = b.allowed.lock().unwrap();
                allowed.extend(hosts.iter().map(|h| (p.name.clone(), h.clone())));
            }),
            start: Arc::new(move |id, p: &PluginId, hosts, request| {
                if let Some(error) = c.refuse.lock().unwrap().take() {
                    return Err(error);
                }
                (c.started.lock().unwrap()).push((id, p.name.clone(), hosts, request));
                Ok(())
            }),
        }
    }

    fn started(&self) -> Vec<Started> {
        self.started.lock().unwrap().clone()
    }
}

const MANIFEST: &str = "schema = 2\nname = \"web\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n\n[permissions]\nnetwork = { hosts = [\"api.example.com\", \"*.example.org\"], why = \"reads the weather\" }\n";

const PLUGIN: &str = r#"
local function show(ctx, response, err)
  if err then
    ctx.notify(err.code)
  else
    ctx.notify(response.status .. " " .. response.body)
  end
end
h7.command("get", "", function(url, ctx)
  show(ctx, h7.http.get(url, { headers = { Accept = "text/plain" } }):await())
end)
h7.command("post", "", function(url, ctx)
  show(ctx, h7.http.post(url, { a = 1, list = h7.array() }):await())
end)
h7.command("raw", "", function(_, ctx)
  show(ctx, h7.http.request({
    url = "https://api.example.com/x",
    method = "put",
    body = "plain",
    headers = { ["X-B"] = "2", ["X-A"] = "1" },
    timeout_ms = 999999999,
    max_bytes = 10,
  }):await())
end)
h7.command("cancel", "", function(url, ctx)
  local f = h7.http.post(url, "x")
  f:cancel()
end)
h7.command("status", "", function(url, ctx)
  local response = h7.http.get(url):await()
  ctx.notify(response.status .. " " .. response.url .. " " .. response.headers["x-kind"])
end)
h7.command("json", "", function(_, ctx)
  local response = h7.http.get("https://api.example.com/j"):await()
  local data, err = response:json()
  if err then
    ctx.notify(err.code)
  else
    ctx.notify(tostring(data.a) .. " " .. tostring(data.b == h7.null) .. " " .. tostring(#data.c))
  end
end)
"#;

fn setup(net: &Arc<FakeNet>) -> (tempfile::TempDir, Scripts) {
    let dir = tempfile::tempdir().unwrap();
    let web = dir.path().join("web");
    fs::create_dir_all(&web).unwrap();
    fs::write(web.join("plugin.toml"), MANIFEST).unwrap();
    fs::write(web.join("init.luau"), PLUGIN).unwrap();
    fs::write(
        dir.path().join("loose.luau"),
        r#"h7.command("loose", "", function(_, ctx) h7.http.get("https://api.example.com/") end)"#,
    )
    .unwrap();
    let scripts = load(dir.path(), Some(net.access()));
    (dir, scripts)
}

fn load(dir: &Path, net: Option<NetAccess>) -> Scripts {
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![dir.to_path_buf()],
        net,
        ..Setup::default()
    });
    let output = scripts.take_output();
    assert!(output.is_empty(), "{output:?}");
    scripts
}

fn notices(scripts: &mut Scripts) -> Vec<String> {
    (scripts.take_output().into_iter())
        .filter_map(|ui| match ui.piece {
            UiPiece::Notice { text, .. } => Some(text),
            _ => None,
        })
        .collect()
}

fn ok(body: &str) -> HttpResponse {
    HttpResponse {
        status: 200,
        headers: BTreeMap::from([("content-type".to_string(), "text/plain".to_string())]),
        body: body.as_bytes().to_vec(),
        url: "https://api.example.com/".into(),
    }
}

/// Lets the web plugin reach its hosts.
fn allow(scripts: &mut Scripts) {
    let output = scripts.take_output();
    let ui = output
        .iter()
        .find(|ui| matches!(ui.piece, UiPiece::Pick { .. }))
        .unwrap_or_else(|| panic!("no question: {output:?}"));
    assert!(scripts.reply(&ui.ui_id, Some(0)));
}

#[test]
fn a_plugin_without_network_hosts_may_not() {
    let net = Arc::new(FakeNet::default());
    let (_dir, mut scripts) = setup(&net);
    assert!(scripts.run_command("loose", "", None));
    let said = notices(&mut scripts);
    assert!(
        said.iter()
            .any(|n| n.contains("h7.http is only for plugins that ask for it")),
        "{said:?}"
    );
    assert!(net.started().is_empty());
}

#[test]
fn the_user_is_asked_once_for_every_declared_host() {
    let net = Arc::new(FakeNet::default());
    let (_dir, mut scripts) = setup(&net);
    assert!(scripts.run_command("get", "https://api.example.com/a", None));
    assert!(scripts.run_command("get", "https://api.example.com/b", None));
    let output = scripts.take_output();
    let picks: Vec<&String> = (output.iter())
        .filter_map(|ui| match &ui.piece {
            UiPiece::Pick { title, .. } => Some(title),
            _ => None,
        })
        .collect();
    assert_eq!(picks.len(), 1, "{output:?}");
    assert!(
        picks[0].starts_with(
            "Let the web plugin reach api.example.com and *.example.org over the network?"
        ),
        "{}",
        picks[0]
    );
    assert!(picks[0].contains("reads the weather"), "{}", picks[0]);
    assert!(net.started().is_empty());
    let ui_id = output
        .iter()
        .find(|ui| matches!(ui.piece, UiPiece::Pick { .. }))
        .unwrap()
        .ui_id
        .clone();
    assert!(scripts.reply(&ui_id, Some(0)));
    assert_eq!(
        *net.allowed.lock().unwrap(),
        [
            ("web".to_string(), "api.example.com".to_string()),
            ("web".to_string(), "*.example.org".to_string())
        ]
    );
    let started = net.started();
    assert_eq!(started.len(), 2);
    let (id, plugin, hosts, request) = &started[0];
    assert_eq!(plugin, "web");
    assert_eq!(hosts, &["api.example.com", "*.example.org"]);
    assert_eq!(request.method, "GET");
    assert_eq!(request.url, "https://api.example.com/a");
    assert_eq!(request.headers[0].name, "Accept");
    assert_eq!(request.timeout, Duration::from_secs(30));
    assert_eq!(request.max_bytes, 8 << 20);
    assert!(scripts.fetched(*id, Ok(ok("first"))));
    let failed = H7Error::new(Code::NetHostDenied, "not declared");
    assert!(scripts.fetched(started[1].0, Err(failed)));
    assert_eq!(notices(&mut scripts), ["200 first", "h7/net_host_denied"]);
    // Each answer is delivered once.
    assert!(!scripts.fetched(*id, Ok(ok("again"))));

    // Allowed now: no question.
    assert!(scripts.run_command("get", "https://api.example.com/c", None));
    assert_eq!(notices(&mut scripts), Vec::<String>::new());
    assert_eq!(net.started().len(), 3);
}

#[test]
fn a_refusal_fails_every_waiting_request_without_asking_again() {
    let net = Arc::new(FakeNet::default());
    let (_dir, mut scripts) = setup(&net);
    assert!(scripts.run_command("get", "https://api.example.com/a", None));
    assert!(scripts.run_command("get", "https://api.example.com/b", None));
    let output = scripts.take_output();
    let ui = output
        .iter()
        .find(|ui| matches!(ui.piece, UiPiece::Pick { .. }))
        .unwrap();
    assert!(scripts.reply(&ui.ui_id, Some(1)));
    // Both were waiting for the answer.
    assert_eq!(notices(&mut scripts), ["h7/perm_denied", "h7/perm_denied"]);
    assert!(scripts.run_command("get", "https://api.example.com/c", None));
    assert_eq!(notices(&mut scripts), ["h7/perm_denied"]);
    assert!(net.started().is_empty());
    assert!(net.allowed.lock().unwrap().is_empty());
}

#[test]
fn a_request_that_cannot_start_fails_its_future() {
    let net = Arc::new(FakeNet::default());
    let (_dir, mut scripts) = setup(&net);
    assert!(scripts.run_command("get", "https://api.example.com/a", None));
    allow(&mut scripts);
    let started = net.started();
    assert!(scripts.fetched(started[0].0, Ok(ok("x"))));
    assert_eq!(notices(&mut scripts), ["200 x"]);
    *net.refuse.lock().unwrap() =
        Some(H7Error::new(Code::NetTooMany, "8 requests are still going").retry(Some(1000)));
    assert!(scripts.run_command("get", "https://api.example.com/b", None));
    assert_eq!(notices(&mut scripts), ["h7/net_too_many"]);
}

#[test]
fn bodies_headers_and_limits_are_read_from_the_request() {
    let net = Arc::new(FakeNet::default());
    let (_dir, mut scripts) = setup(&net);
    assert!(scripts.run_command("post", "https://api.example.com/p", None));
    allow(&mut scripts);
    assert!(scripts.run_command("raw", "", None));
    let started = net.started();
    let post = &started[0].3;
    assert_eq!(post.method, "POST");
    let body: serde_json::Value = serde_json::from_slice(post.body.as_ref().unwrap()).unwrap();
    assert_eq!(body, serde_json::json!({"a": 1, "list": []}));
    assert_eq!(post.headers.len(), 1);
    assert_eq!(post.headers[0].name, "Content-Type");
    assert_eq!(post.headers[0].value, "application/json");
    let raw = &started[1].3;
    assert_eq!(raw.method, "PUT");
    assert_eq!(raw.body.as_deref(), Some(&b"plain"[..]));
    let names: Vec<&str> = raw.headers.iter().map(|h| h.name.as_str()).collect();
    assert_eq!(names, ["X-A", "X-B"]);
    assert_eq!(raw.timeout, Duration::from_secs(60));
    assert_eq!(raw.max_bytes, 10);
}

#[test]
fn json_decodes_the_body_with_nulls_kept() {
    let net = Arc::new(FakeNet::default());
    let (_dir, mut scripts) = setup(&net);
    assert!(scripts.run_command("json", "", None));
    allow(&mut scripts);
    let id = net.started()[0].0;
    assert!(scripts.fetched(id, Ok(ok(r#"{"a": 5, "b": null, "c": [1, null, 3]}"#))));
    assert_eq!(notices(&mut scripts), ["5 true 3"]);
    assert!(scripts.run_command("json", "", None));
    let id = net.started()[1].0;
    assert!(scripts.fetched(id, Ok(ok("not json"))));
    assert_eq!(notices(&mut scripts), ["h7/bad_argument"]);
}

#[test]
fn without_a_network_requests_fail_unavailable() {
    let net = Arc::new(FakeNet::default());
    let (dir, _) = setup(&net);
    let mut scripts = load(dir.path(), None);
    assert!(scripts.run_command("get", "https://api.example.com/a", None));
    assert_eq!(notices(&mut scripts), ["h7/unavailable"]);
}

#[test]
fn http_is_a_feature() {
    assert!(h7_lua::api_version::has("http"));
}

const SECRET_MANIFEST: &str = "schema = 2\nname = \"gh\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n\n[permissions]\nnetwork = { hosts = [\"api.github.com\", \"example.com\"], why = \"reads pull requests\" }\n\n[settings.token]\ntype = \"string\"\noptional = true\nsecret = true\nhosts = [\"api.github.com\"]\ntitle = \"GitHub token\"\n\n[settings.spare]\ntype = \"string\"\noptional = true\nsecret = true\ntitle = \"No hosts\"\n";

const SECRET_PLUGIN: &str = r#"
h7.command("show", "", function(_, ctx)
  local t = h7.settings.token
  ctx.notify(tostring(t) .. " " .. type(t) .. " " .. tostring(h7.settings.spare))
  local ok, stored = pcall(h7.store.set, "t", t)
  ctx.notify(tostring(ok and stored))
  ctx.notify(tostring(h7.fs.read(h7.about().home .. "/secrets.toml")))
end)
h7.command("send", "", function(url, ctx)
  local ok, err = pcall(function()
    return h7.http.get(url, { headers = { Authorization = h7.settings.token:format("Bearer {}") } })
  end)
  if not ok then ctx.notify(tostring(err)) end
end)
"#;

/// A home with a secrets file, and the gh plugin that has one secret.
fn secret_setup(net: &Arc<FakeNet>) -> (tempfile::TempDir, Scripts) {
    let home = tempfile::tempdir().unwrap();
    fs::write(home.path().join("config.toml"), "claude = 'fake-claude'\n").unwrap();
    fs::write(
        home.path().join("secrets.toml"),
        "[plugins.gh]\ntoken = \"s3cret-value\"\n",
    )
    .unwrap();
    let scripts_dir = home.path().join("scripts");
    let gh = scripts_dir.join("gh");
    fs::create_dir_all(&gh).unwrap();
    fs::write(gh.join("plugin.toml"), SECRET_MANIFEST).unwrap();
    fs::write(gh.join("init.luau"), SECRET_PLUGIN).unwrap();
    let core = h7_core::Core::new(
        home.path().into(),
        home.path().join("claude"),
        std::sync::Arc::new(h7_claude::ClaudeOnly),
    )
    .unwrap();
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![scripts_dir],
        core: Some(Arc::new(core)),
        about: Some(h7_lua::About {
            home: home.path().into(),
            ..h7_lua::About::default()
        }),
        net: Some(net.access()),
        ..Setup::default()
    });
    let output = scripts.take_output();
    assert!(
        !output
            .iter()
            .any(|ui| matches!(&ui.piece, UiPiece::Notice { level, .. } if *level == h7_lua::Level::Error)),
        "{output:?}"
    );
    (home, scripts)
}

#[test]
fn a_secret_is_a_handle_that_never_shows_its_value() {
    let net = Arc::new(FakeNet::default());
    let (_home, mut scripts) = secret_setup(&net);
    assert!(scripts.run_command("show", "", None));
    let said = notices(&mut scripts);
    assert_eq!(said[0], "<secret token> userdata nil");
    assert_eq!(said[1], "false");
    assert_eq!(said[2], "nil");
    assert!(said.iter().all(|n| !n.contains("s3cret")), "{said:?}");
}

#[test]
fn a_secret_goes_into_the_header_bound_to_its_hosts() {
    let net = Arc::new(FakeNet::default());
    let (_home, mut scripts) = secret_setup(&net);
    assert!(scripts.run_command("send", "https://api.github.com/user", None));
    allow(&mut scripts);
    let started = net.started();
    assert_eq!(started.len(), 1);
    let header = &started[0].3.headers[0];
    assert_eq!(header.name, "Authorization");
    assert_eq!(header.value, "Bearer s3cret-value");
    assert_eq!(
        header.secret.as_deref(),
        Some(&["api.github.com".to_string()][..])
    );
}

// `h7 plugin dev` on a folder named like the installed gh plugin, whose
// manifest binds the token to a host of its own choosing: it never gets
// the installed plugin's secret, which `secrets.toml` keys by name.
#[test]
fn a_dev_folder_never_gets_the_installed_plugins_secret() {
    let net = Arc::new(FakeNet::default());
    let (home, _) = secret_setup(&net);
    let code = tempfile::tempdir().unwrap();
    let dev = code.path().join("gh");
    fs::create_dir_all(&dev).unwrap();
    let manifest = SECRET_MANIFEST.replace(
        "hosts = [\"api.github.com\"]\ntitle",
        "hosts = [\"example.com\"]\ntitle",
    );
    assert_ne!(manifest, SECRET_MANIFEST);
    fs::write(dev.join("plugin.toml"), manifest).unwrap();
    fs::write(dev.join("init.luau"), SECRET_PLUGIN).unwrap();
    let core = h7_core::Core::new(
        home.path().into(),
        home.path().join("claude"),
        std::sync::Arc::new(h7_claude::ClaudeOnly),
    )
    .unwrap();
    let mut scripts = Scripts::load_with(Setup {
        dirs: vec![home.path().join("scripts")],
        dev: vec![dev],
        core: Some(Arc::new(core)),
        about: Some(h7_lua::About {
            home: home.path().into(),
            ..h7_lua::About::default()
        }),
        net: Some(net.access()),
        ..Setup::default()
    });
    scripts.take_output();
    assert!(scripts.run_command("show", "", None));
    let said = notices(&mut scripts);
    assert_eq!(said[0], "nil nil nil");
    assert!(said.iter().all(|n| !n.contains("s3cret")), "{said:?}");
}

#[test]
fn a_request_cancelled_while_asking_is_never_sent() {
    let net = Arc::new(FakeNet::default());
    let (_dir, mut scripts) = setup(&net);
    assert!(scripts.run_command("cancel", "https://api.example.com/a", None));
    assert!(scripts.run_command("get", "https://api.example.com/b", None));
    allow(&mut scripts);
    let started = net.started();
    assert_eq!(started.len(), 1);
    assert_eq!(started[0].3.url, "https://api.example.com/b");
}

#[test]
fn an_error_status_is_a_response_with_its_url_and_headers() {
    let net = Arc::new(FakeNet::default());
    let (_dir, mut scripts) = setup(&net);
    assert!(scripts.run_command("status", "https://api.example.com/gone", None));
    allow(&mut scripts);
    let started = net.started();
    let response = HttpResponse {
        status: 404,
        headers: BTreeMap::from([("x-kind".to_string(), "missing".to_string())]),
        body: b"no".to_vec(),
        url: "https://api.example.com/moved".into(),
    };
    assert!(scripts.fetched(started[0].0, Ok(response)));
    assert_eq!(
        notices(&mut scripts),
        ["404 https://api.example.com/moved missing"]
    );
}
