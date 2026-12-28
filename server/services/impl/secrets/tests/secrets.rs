#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_services_api::pb::secrets as s;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_secrets::{Secrets, add_plugin_secrets, plugin_keys, plugin_value};
use prost::Message;

/// The error as `code: message`, so tests can check both.
async fn call<R: Message + Default>(
    svc: &Secrets,
    ctx: &CallCtx,
    method: &str,
    req: impl Message,
) -> Result<R, String> {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .map(|b| R::decode(b.as_slice()).unwrap())
        .map_err(|e| e.code)
}

async fn call_err(
    svc: &Secrets,
    ctx: &CallCtx,
    method: &str,
    req: impl Message,
) -> (String, String) {
    let e = unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .unwrap_err();
    (e.code, e.message)
}

fn set_req(name: &str, value: &str) -> s::SetRequest {
    s::SetRequest {
        name: name.into(),
        value: value.into(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn set_names_redact_remove() {
    let env = TestEnv::new();
    let svc = Secrets::new(env.home().join("secrets.toml"));
    let ctx = env.i0(&["secrets:read", "secrets:write", "secrets:redact"]);
    call::<s::SetReply>(
        &svc,
        &ctx,
        "set",
        set_req("GITHUB_TOKEN", "ghp_example_value_1234"),
    )
    .await
    .unwrap();
    call::<s::SetReply>(&svc, &ctx, "set", set_req("SHORT", "ab"))
        .await
        .unwrap();
    let names: s::NamesReply = call(&svc, &ctx, "names", s::NamesRequest {}).await.unwrap();
    assert_eq!(names.names, ["GITHUB_TOKEN", "SHORT"]);
    let text = "token is ghp_example_value_1234 and ab".to_owned();
    let found: s::NamesInReply = call(
        &svc,
        &ctx,
        "names_in",
        s::NamesInRequest { text: text.clone() },
    )
    .await
    .unwrap();
    assert_eq!(found.names, ["GITHUB_TOKEN"]);
    let red: s::RedactReply = call(
        &svc,
        &ctx,
        "redact",
        s::RedactRequest {
            text,
            extra_names: vec![],
        },
    )
    .await
    .unwrap();
    assert_eq!(red.text, "token is [secret GITHUB_TOKEN] and ab");
    let removed: s::RemoveReply = call(
        &svc,
        &ctx,
        "remove",
        s::RemoveRequest {
            name: "GITHUB_TOKEN".into(),
        },
    )
    .await
    .unwrap();
    assert!(removed.removed);
    let names: s::NamesReply = call(&svc, &ctx, "names", s::NamesRequest {}).await.unwrap();
    assert_eq!(names.names, ["SHORT"]);
    assert_eq!(
        call::<s::SetReply>(&svc, &ctx, "set", set_req("bad name", "x"))
            .await
            .unwrap_err(),
        "h7/secrets_bad_name"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(env.home().join("secrets.toml"))
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o600
        );
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn no_file_means_no_secrets() {
    let env = TestEnv::new();
    let file = env.home().join("secrets.toml");
    let svc = Secrets::new(file.clone());
    let ctx = env.i0(&["secrets:read", "secrets:redact"]);
    assert!(
        call::<s::NamesReply>(&svc, &ctx, "names", s::NamesRequest {})
            .await
            .unwrap()
            .names
            .is_empty()
    );
    let red: s::RedactReply = call(
        &svc,
        &ctx,
        "redact",
        s::RedactRequest {
            text: "plain".into(),
            extra_names: vec![],
        },
    )
    .await
    .unwrap();
    assert_eq!(red.text, "plain");
    assert!(!file.exists(), "reading must not create the vault file");
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_of_unknown_name_is_false_and_writes_nothing() {
    let env = TestEnv::new();
    let file = env.home().join("secrets.toml");
    let svc = Secrets::new(file.clone());
    let ctx = env.i0(&["secrets:write"]);
    let removed: s::RemoveReply = call(
        &svc,
        &ctx,
        "remove",
        s::RemoveRequest {
            name: "NOPE".into(),
        },
    )
    .await
    .unwrap();
    assert!(!removed.removed);
    assert!(!file.exists());
    assert_eq!(
        call::<s::RemoveReply>(&svc, &ctx, "remove", s::RemoveRequest { name: "".into() })
            .await
            .unwrap_err(),
        "h7/secrets_bad_name"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn set_replaces_and_removed_values_leave_the_file() {
    let env = TestEnv::new();
    let file = env.home().join("secrets.toml");
    let svc = Secrets::new(file.clone());
    let ctx = env.i0(&["secrets:read", "secrets:write", "secrets:redact"]);
    call::<s::SetReply>(&svc, &ctx, "set", set_req("KEY", "fake-first-value"))
        .await
        .unwrap();
    call::<s::SetReply>(&svc, &ctx, "set", set_req("KEY", "fake-second-value"))
        .await
        .unwrap();
    let red: s::RedactReply = call(
        &svc,
        &ctx,
        "redact",
        s::RedactRequest {
            text: "fake-first-value fake-second-value".into(),
            extra_names: vec![],
        },
    )
    .await
    .unwrap();
    assert_eq!(red.text, "fake-first-value [secret KEY]");
    call::<s::RemoveReply>(
        &svc,
        &ctx,
        "remove",
        s::RemoveRequest { name: "KEY".into() },
    )
    .await
    .unwrap();
    let bytes = std::fs::read(&file).unwrap();
    let has = |needle: &[u8]| bytes.windows(needle.len()).any(|w| w == needle);
    assert!(!has(b"fake-first-value"));
    assert!(!has(b"fake-second-value"));
}

#[tokio::test(flavor = "multi_thread")]
async fn names_in_ignores_short_values_and_absent_ones() {
    let env = TestEnv::new();
    let svc = Secrets::new(env.home().join("secrets.toml"));
    let ctx = env.i0(&["secrets:write", "secrets:redact"]);
    for (n, v) in [("A", "fake-a-1234"), ("B", "fake-b-1234"), ("C", "abc")] {
        call::<s::SetReply>(&svc, &ctx, "set", set_req(n, v))
            .await
            .unwrap();
    }
    let found: s::NamesInReply = call(
        &svc,
        &ctx,
        "names_in",
        s::NamesInRequest {
            text: "abc fake-b-1234".into(),
        },
    )
    .await
    .unwrap();
    assert_eq!(found.names, ["B"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn redact_extra_names_reads_the_server_environment() {
    let env = TestEnv::new();
    let svc = Secrets::new(env.home().join("secrets.toml"));
    let ctx = env.i0(&["secrets:redact"]);
    // PATH is set in every test process, so no `set_var` is needed.
    let path = std::env::var("PATH").unwrap();
    assert!(path.chars().count() >= 4);
    let red: s::RedactReply = call(
        &svc,
        &ctx,
        "redact",
        s::RedactRequest {
            text: format!("path={path}"),
            extra_names: vec![
                "PATH".into(),
                "".into(),
                "A=B".into(),
                "H7_TEST_SURELY_UNSET_VARIABLE".into(),
            ],
        },
    )
    .await
    .unwrap();
    assert_eq!(red.text, "path=[secret PATH]");
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_sets_all_survive() {
    let env = TestEnv::new();
    let svc = std::sync::Arc::new(Secrets::new(env.home().join("secrets.toml")));
    let ctx = std::sync::Arc::new(env.i0(&["secrets:read", "secrets:write"]));
    let mut tasks = Vec::new();
    for i in 0..16 {
        let (svc, ctx) = (svc.clone(), ctx.clone());
        tasks.push(tokio::spawn(async move {
            call::<s::SetReply>(
                &svc,
                &ctx,
                "set",
                set_req(&format!("K{i:02}"), &format!("fake-value-{i}")),
            )
            .await
            .unwrap();
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    let names: s::NamesReply = call(&svc, &ctx, "names", s::NamesRequest {}).await.unwrap();
    let want: Vec<String> = (0..16).map(|i| format!("K{i:02}")).collect();
    assert_eq!(names.names, want);
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_secrets_survive_every_vault_write() {
    let env = TestEnv::new();
    let file = env.home().join("secrets.toml");
    std::fs::create_dir_all(env.home()).unwrap();
    h7_store::atomic::write(
        &file,
        b"[plugins.w]\nkey = \"fake-plugin-value\"\n[plugins.\"other-one\"]\ntoken = \"fake-other\"\n",
    )
    .unwrap();
    let svc = Secrets::new(file.clone());
    let ctx = env.i0(&["secrets:read", "secrets:write"]);
    // The vault sees no [secrets]; plugin secrets are not vault names.
    let names: s::NamesReply = call(&svc, &ctx, "names", s::NamesRequest {}).await.unwrap();
    assert!(names.names.is_empty());
    call::<s::SetReply>(&svc, &ctx, "set", set_req("NEW", "fake-new-value"))
        .await
        .unwrap();
    call::<s::RemoveReply>(
        &svc,
        &ctx,
        "remove",
        s::RemoveRequest { name: "NEW".into() },
    )
    .await
    .unwrap();
    call::<s::SetReply>(&svc, &ctx, "set", set_req("KEPT", "fake-kept-value"))
        .await
        .unwrap();
    let value = plugin_value(&file, "w", "key").unwrap().unwrap();
    assert_eq!(value.as_str(), "fake-plugin-value");
    assert_eq!(
        plugin_value(&file, "other-one", "token")
            .unwrap()
            .unwrap()
            .as_str(),
        "fake-other"
    );
    let names: s::NamesReply = call(&svc, &ctx, "names", s::NamesRequest {}).await.unwrap();
    assert_eq!(names.names, ["KEPT"]);
}

#[test]
fn a_plugin_reads_only_its_own_keys() {
    let env = TestEnv::new();
    let file = env.home().join("secrets.toml");
    std::fs::create_dir_all(env.home()).unwrap();
    h7_store::atomic::write(
        &file,
        b"[secrets]\nVAULT = \"fake-v\"\n[plugins.w]\nkey = \"fake-w\"\nempty = \"\"\n[plugins.x]\nkey = \"fake-x\"\n",
    )
    .unwrap();
    assert_eq!(plugin_keys(&file, "w").unwrap(), ["key"]);
    assert_eq!(
        plugin_value(&file, "w", "key").unwrap().unwrap().as_str(),
        "fake-w"
    );
    assert_eq!(
        plugin_value(&file, "x", "key").unwrap().unwrap().as_str(),
        "fake-x"
    );
    // Unset, empty, another plugin's name, a vault name: nothing.
    assert!(plugin_value(&file, "w", "empty").unwrap().is_none());
    assert!(plugin_value(&file, "w", "VAULT").unwrap().is_none());
    assert!(plugin_value(&file, "nobody", "key").unwrap().is_none());
    assert!(plugin_keys(&file, "nobody").unwrap().is_empty());
    let missing = env.home().join("none.toml");
    assert!(plugin_value(&missing, "w", "key").unwrap().is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_with_entries_a_rewrite_would_drop_is_never_rewritten() {
    let env = TestEnv::new();
    let file = env.home().join("secrets.toml");
    std::fs::create_dir_all(env.home()).unwrap();
    let old = b"[other]\nkey = \"fake-other-value\"\n[plugins.w]\nkey = \"fake-w\"\n".to_vec();
    h7_store::atomic::write(&file, &old).unwrap();
    let svc = Secrets::new(file.clone());
    let ctx = env.i0(&["secrets:read", "secrets:write"]);
    let (code, message) = call_err(&svc, &ctx, "set", set_req("NEW", "fake-new-value")).await;
    assert_eq!(code, "h7/secrets_failed");
    assert!(message.contains("fix it by hand"), "{message}");
    assert!(!message.contains("fake-"), "{message}");
    let (code, _) = call_err(
        &svc,
        &ctx,
        "remove",
        s::RemoveRequest { name: "NEW".into() },
    )
    .await;
    assert_eq!(code, "h7/secrets_failed");
    assert_eq!(std::fs::read(&file).unwrap(), old);
    // Reading the plugin's own value drops nothing, so it still works.
    assert_eq!(
        plugin_value(&file, "w", "key").unwrap().unwrap().as_str(),
        "fake-w"
    );
}

#[test]
fn the_05_plugin_secrets_are_added_and_06_values_win() {
    let env = TestEnv::new();
    let file = env.home().join("secrets.toml");
    let from = env.home().join("backup").join("secrets.toml");
    std::fs::create_dir_all(from.parent().unwrap()).unwrap();
    // The 0.5 file, as 0.5 wrote it (any mode: it is only read).
    std::fs::write(
        &from,
        "[plugins.weather]\napi_key = \"fake-old-key\"\nunset = \"\"\n[plugins.git]\ntoken = \"fake-old-token\"\n",
    )
    .unwrap();
    h7_store::atomic::write(
        &file,
        b"[secrets]\nA = \"fake-a\"\n[plugins.git]\ntoken = \"fake-new-token\"\n",
    )
    .unwrap();
    let added = add_plugin_secrets(&file, &from).unwrap();
    assert_eq!(added, ["weather"]);
    assert_eq!(
        plugin_value(&file, "weather", "api_key")
            .unwrap()
            .unwrap()
            .as_str(),
        "fake-old-key"
    );
    assert!(plugin_value(&file, "weather", "unset").unwrap().is_none());
    assert_eq!(
        plugin_value(&file, "git", "token")
            .unwrap()
            .unwrap()
            .as_str(),
        "fake-new-token"
    );
    // The vault is kept.
    let mut names: Vec<String> = h7_warden::Vault::load(&file)
        .unwrap()
        .names()
        .map(|n| n.as_str().to_owned())
        .collect();
    names.sort();
    assert_eq!(names, ["A"]);
    // Again: nothing new, nothing written.
    let before = std::fs::read(&file).unwrap();
    assert!(add_plugin_secrets(&file, &from).unwrap().is_empty());
    assert_eq!(std::fs::read(&file).unwrap(), before);
    // No 0.5 file: nothing.
    assert!(
        add_plugin_secrets(&file, &env.home().join("none"))
            .unwrap()
            .is_empty()
    );
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_file_others_can_read_is_refused_and_kept() {
    use std::os::unix::fs::PermissionsExt;
    let env = TestEnv::new();
    let file = env.home().join("secrets.toml");
    std::fs::create_dir_all(env.home()).unwrap();
    let old = b"[secrets]\nA = \"fake-open-value\"\n".to_vec();
    std::fs::write(&file, &old).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    let svc = Secrets::new(file.clone());
    let ctx = env.i0(&["secrets:read", "secrets:write"]);
    let (code, message) = call_err(&svc, &ctx, "names", s::NamesRequest {}).await;
    assert_eq!(code, "h7/secrets_failed");
    assert!(message.contains("vault_too_open"), "{message}");
    let (code, message) = call_err(&svc, &ctx, "set", set_req("B", "fake-b-value")).await;
    assert_eq!(code, "h7/secrets_failed");
    assert!(!message.contains("fake-"), "{message}");
    assert_eq!(std::fs::read(&file).unwrap(), old);
    // A plugin's value is not read from it either.
    assert!(plugin_value(&file, "w", "key").is_err());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_value_with_a_newline_and_bracket_does_not_block_later_writes() {
    let env = TestEnv::new();
    let svc = Secrets::new(env.home().join("secrets.toml"));
    let ctx = env.i0(&["secrets:read", "secrets:write"]);
    call::<s::SetReply>(
        &svc,
        &ctx,
        "set",
        set_req("MULTI", "fake-line-one\n[x]\nfake-line-two"),
    )
    .await
    .unwrap();
    call::<s::SetReply>(&svc, &ctx, "set", set_req("NEXT", "fake-next-value"))
        .await
        .unwrap();
    let names: s::NamesReply = call(&svc, &ctx, "names", s::NamesRequest {}).await.unwrap();
    assert_eq!(names.names, ["MULTI", "NEXT"]);
}

fn plugin_req(plugin: &str, key: &str, value: &str) -> s::SetPluginRequest {
    s::SetPluginRequest {
        plugin: plugin.into(),
        key: key.into(),
        value: value.into(),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn set_plugin_stores_a_plugins_secret_and_an_empty_value_removes_it() {
    let env = TestEnv::new();
    let file = env.home().join("secrets.toml");
    let svc = Secrets::new(file.clone());
    let ctx = env.i0(&["secrets:read", "secrets:write"]);
    call::<s::SetReply>(&svc, &ctx, "set", set_req("GITHUB_TOKEN", "ghp_x"))
        .await
        .unwrap();
    call::<s::SetPluginReply>(
        &svc,
        &ctx,
        "set_plugin",
        plugin_req("weather", "api_key", "k-123"),
    )
    .await
    .unwrap();
    assert_eq!(
        plugin_value(&file, "weather", "api_key")
            .unwrap()
            .as_deref()
            .map(String::as_str),
        Some("k-123")
    );
    let names: s::NamesReply = call(&svc, &ctx, "names", s::NamesRequest {}).await.unwrap();
    assert_eq!(names.names, ["GITHUB_TOKEN"], "the vault keeps its own");
    call::<s::SetPluginReply>(
        &svc,
        &ctx,
        "set_plugin",
        plugin_req("weather", "api_key", ""),
    )
    .await
    .unwrap();
    assert!(plugin_keys(&file, "weather").unwrap().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn set_plugin_refuses_a_name_that_is_not_a_plugin_or_a_key() {
    let env = TestEnv::new();
    let svc = Secrets::new(env.home().join("secrets.toml"));
    let ctx = env.i0(&["secrets:write"]);
    for (plugin, key) in [("Weather", "api_key"), ("weather", "a\"b"), ("", "k")] {
        let (code, _) = call_err(&svc, &ctx, "set_plugin", plugin_req(plugin, key, "v")).await;
        assert_eq!(code, "h7/secrets_bad_name");
    }
}
