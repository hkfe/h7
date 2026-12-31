#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ffi::OsString;
use std::sync::Arc;
use std::time::Duration;

use h7_config::Host;
use h7_identity::Level;
use h7_kernel::{Hash, MsgId};
use h7_services_api::pb::config as c;
use h7_services_host::own_log::read_all;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted, rt};
use h7_svc_config::{Configuration, KEYS, MAX_SETTINGS, rev_of};
use prost::Message;

async fn call<R: Message + Default>(
    svc: &Configuration,
    ctx: &CallCtx,
    method: &str,
    req: impl Message,
) -> Result<R, String> {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .map(|b| R::decode(b.as_slice()).unwrap())
        .map_err(|e| e.code)
}

/// The whole error of a call that must fail.
async fn fail(
    svc: &Configuration,
    ctx: &CallCtx,
    method: &str,
    req: impl Message,
) -> rt::ServiceError {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .unwrap_err()
}

/// The config of `env`'s home, with no environment variables and a fixed
/// host, so nothing on the machine running the tests changes a result.
fn load(env: &TestEnv) -> Arc<h7_config::Config> {
    Arc::new(
        h7_config::Config::load_with(
            &env.home(),
            std::iter::empty::<(OsString, OsString)>(),
            Host { total_ram_mb: 8192 },
        )
        .unwrap(),
    )
}

fn service(env: &TestEnv) -> Configuration {
    Configuration::new(load(env), env.home(), env.store())
}

fn read(plugin: &str) -> c::PluginSettingsRequest {
    c::PluginSettingsRequest {
        plugin: plugin.into(),
    }
}

fn save(plugin: &str, values_toml: &str, rev: &str) -> c::SavePluginSettingsRequest {
    c::SavePluginSettingsRequest {
        plugin: plugin.into(),
        values_toml: values_toml.into(),
        rev: rev.into(),
    }
}

#[test]
fn rev_of_is_empty_for_nothing_and_blake3_hex_otherwise() {
    assert_eq!(rev_of(b""), "");
    let rev = rev_of(b"x");
    assert_eq!(rev.len(), 64);
    assert!(
        rev.bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "{rev}"
    );
    assert_eq!(rev, Hash::of(b"x").to_string());
}

#[tokio::test(flavor = "multi_thread")]
async fn reports_the_effective_configuration() {
    let env = TestEnv::new();
    let svc = service(&env);
    let r: c::GetReply = call(&svc, &env.i1(&["config:read"]), "get", c::GetRequest {})
        .await
        .unwrap();
    assert!(r.limits.unwrap().mailbox > 0);
    assert_eq!(r.isolation.unwrap().default, "I0");
    assert_eq!(
        r.origins.iter().map(|o| o.key.as_str()).collect::<Vec<_>>(),
        KEYS
    );
    assert!(
        r.origins.iter().all(|o| o.source == "default"),
        "{:?}",
        r.origins
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn origins_name_the_layer_that_set_each_key() {
    let env = TestEnv::new();
    let text = "[limits]\nhot_memory_mb = 512\nwarm_threads = 7\nmailbox = 64\nhelper_queue = 8\nhelper_timeout_s = 9\nplugin_agents = 2\nsync_window_ms = 20\nlog_size_mb = 3\nlog_files = 4\nprocess_pool = 1\n\n[isolation]\ndefault = \"I1\"\nswarm_workers = \"I2\"\nmax = \"I3\"\n";
    std::fs::write(env.home().join("config.toml"), text).unwrap();
    let svc = service(&env);
    let r: c::GetReply = call(&svc, &env.i0(&["config:read"]), "get", c::GetRequest {})
        .await
        .unwrap();
    let l = r.limits.unwrap();
    assert_eq!(
        (
            l.hot_memory_mb,
            l.warm_threads,
            l.mailbox,
            l.helper_queue,
            l.helper_timeout_s,
            l.plugin_agents,
            l.sync_window_ms,
            l.log_size_mb,
            l.log_files
        ),
        (512, 7, 64, 8, 9, 2, 20, 3, 4)
    );
    assert_eq!(
        l.process_pool,
        Some(1),
        "the process pool switch is reported too"
    );
    let i = r.isolation.unwrap();
    assert_eq!(
        (i.default.as_str(), i.swarm_workers.as_str(), i.max.as_str()),
        ("I1", "I2", "I3")
    );
    assert_eq!(r.origins.len(), KEYS.len());
    for o in &r.origins {
        assert!(
            o.source.ends_with("config.toml"),
            "{} came from {}",
            o.key,
            o.source
        );
    }
}

#[test]
fn keys_cover_every_limit_and_isolation_field() {
    let config = load(&TestEnv::new());
    let mut fields = Vec::new();
    for (section, value) in [
        ("limits", toml::Value::try_from(config.limits()).unwrap()),
        (
            "isolation",
            toml::Value::try_from(config.isolation()).unwrap(),
        ),
    ] {
        // `hot_memory` is the configured form of `hot_memory_mb` ("auto").
        fields.extend(
            value
                .as_table()
                .unwrap()
                .keys()
                .filter(|k| k.as_str() != "hot_memory")
                .map(|k| format!("{section}.{k}")),
        );
    }
    let mut keys: Vec<String> = KEYS.iter().map(|k| (*k).to_owned()).collect();
    fields.sort();
    keys.sort();
    assert_eq!(fields, keys);
}

#[tokio::test(flavor = "multi_thread")]
async fn plugin_settings_round_trip_with_revisions() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Configuration::new(load(&env), env.home(), store.clone());
    let ctx = env.i0(&["config:read", "config:write"]);
    let empty: c::PluginSettingsReply = call(&svc, &ctx, "plugin_settings", read("notes"))
        .await
        .unwrap();
    assert_eq!((empty.values_toml.as_str(), empty.rev.as_str()), ("", ""));
    let saved: c::SavePluginSettingsReply = call(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", "folder = \"x\"\n", ""),
    )
    .await
    .unwrap();
    assert_eq!(saved.rev, rev_of(b"folder = \"x\"\n"));
    let stale = call::<c::SavePluginSettingsReply>(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", "a = 1\n", ""),
    )
    .await
    .unwrap_err();
    assert_eq!(stale, "h7/config_stale");
    let got: c::PluginSettingsReply = call(&svc, &ctx, "plugin_settings", read("notes"))
        .await
        .unwrap();
    assert_eq!(
        (got.values_toml.as_str(), got.rev.clone()),
        ("folder = \"x\"\n", saved.rev)
    );
    assert_eq!(
        std::fs::read(env.home().join("plugins/notes/settings.toml")).unwrap(),
        b"folder = \"x\"\n"
    );
    let log = read_all(&store, ctx.service(), 10).await.unwrap();
    assert_eq!(
        log.iter()
            .map(|e| e.entry.kind.as_str())
            .collect::<Vec<_>>(),
        ["config.plugin_settings_saved"]
    );
    for (plugin, toml) in [("../evil", "a = 1"), ("notes", "not toml =")] {
        let err = call::<c::SavePluginSettingsReply>(
            &svc,
            &ctx,
            "save_plugin_settings",
            save(plugin, toml, &got.rev),
        )
        .await
        .unwrap_err();
        assert_eq!(err, "h7/config_bad_settings", "{plugin}");
    }
    assert_eq!(read_all(&store, ctx.service(), 10).await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_saved_event_names_plugin_rev_cause_and_caller() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Configuration::new(load(&env), env.home(), store.clone());
    // A save through commands is part of the client's request: its entry
    // names that request, not the hop's own letter.
    let request = MsgId::generate();
    let ctx = env
        .ctx(
            "plugin/notes",
            env.limits(Level::I0, &["config:write"], false),
        )
        .with_trace(request);
    let saved: c::SavePluginSettingsReply = call(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", "a = 1\n", ""),
    )
    .await
    .unwrap();
    let log = read_all(&store, ctx.service(), 10).await.unwrap();
    assert_eq!(log.len(), 1);
    let entry = &log[0].entry;
    let ev = c::PluginSettingsSavedEvent::decode(&entry.payload[..]).unwrap();
    assert_eq!(
        (ev.plugin.as_str(), ev.rev.as_str()),
        ("notes", saved.rev.as_str())
    );
    assert_eq!(entry.cause, Some(request));
    assert_ne!(request, ctx.msg_id());
    assert_eq!(&entry.actor, ctx.caller());
    assert_eq!(entry.taint, ctx.taint().bits());
    assert_ne!(entry.taint, 0, "a plugin's write carries PLUGIN");
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_saves_on_one_rev_keep_one() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Arc::new(Configuration::new(load(&env), env.home(), store.clone()));
    let ctx = env.i0(&["config:write"]);
    let tasks: Vec<_> = (0..8)
        .map(|n| {
            let (svc, ctx) = (Arc::clone(&svc), ctx.clone());
            tokio::spawn(async move {
                let text = format!("n = {n}\n");
                let r = call::<c::SavePluginSettingsReply>(
                    &svc,
                    &ctx,
                    "save_plugin_settings",
                    save("notes", &text, ""),
                )
                .await;
                (text, r)
            })
        })
        .collect();
    let mut won = Vec::new();
    for t in tasks {
        match t.await.unwrap() {
            (text, Ok(_)) => won.push(text),
            (_, Err(code)) => assert_eq!(code, "h7/config_stale"),
        }
    }
    assert_eq!(won.len(), 1, "{won:?}");
    assert_eq!(
        std::fs::read_to_string(env.home().join("plugins/notes/settings.toml")).unwrap(),
        won[0]
    );
    assert_eq!(read_all(&store, ctx.service(), 10).await.unwrap().len(), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn bad_names_are_refused_everywhere() {
    let env = TestEnv::new();
    let svc = service(&env);
    let ctx = env.i0(&["config:read", "config:write"]);
    let long = "a".repeat(41);
    for name in [
        "",
        "Notes",
        "1x",
        "-x",
        "nul",
        "com1",
        "lpt9",
        "a/b",
        "a\\b",
        "a.b",
        "..",
        long.as_str(),
    ] {
        let err = call::<c::PluginSettingsReply>(&svc, &ctx, "plugin_settings", read(name))
            .await
            .unwrap_err();
        assert_eq!(err, "h7/config_bad_settings", "read {name:?}");
        let err = call::<c::SavePluginSettingsReply>(
            &svc,
            &ctx,
            "save_plugin_settings",
            save(name, "a = 1\n", ""),
        )
        .await
        .unwrap_err();
        assert_eq!(err, "h7/config_bad_settings", "save {name:?}");
    }
    assert!(!env.home().join("plugins").exists());
    let longest = "a".repeat(40);
    for name in ["a", "notes-2", "x9", "console", longest.as_str()] {
        call::<c::SavePluginSettingsReply>(
            &svc,
            &ctx,
            "save_plugin_settings",
            save(name, "a = 1\n", ""),
        )
        .await
        .unwrap_or_else(|e| panic!("{name}: {e}"));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_settings_file_that_is_not_utf8_can_be_saved_over_with_its_rev() {
    let env = TestEnv::new();
    let svc = service(&env);
    let ctx = env.i0(&["config:read", "config:write"]);
    let dir = env.home().join("plugins/notes");
    std::fs::create_dir_all(&dir).unwrap();
    let raw = [0xff, 0xfe, 0x00];
    std::fs::write(dir.join("settings.toml"), raw).unwrap();
    let err = fail(&svc, &ctx, "plugin_settings", read("notes")).await;
    assert_eq!(err.code, "h7/config_bad_settings");
    assert!(err.message.contains(&rev_of(&raw)), "{}", err.message);
    let err = call::<c::SavePluginSettingsReply>(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", "a = 1\n", ""),
    )
    .await
    .unwrap_err();
    assert_eq!(err, "h7/config_stale");
    let saved: c::SavePluginSettingsReply = call(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", "a = 1\n", &rev_of(&raw)),
    )
    .await
    .unwrap();
    let got: c::PluginSettingsReply = call(&svc, &ctx, "plugin_settings", read("notes"))
        .await
        .unwrap();
    assert_eq!((got.values_toml.as_str(), got.rev), ("a = 1\n", saved.rev));
}

#[tokio::test(flavor = "multi_thread")]
async fn stale_is_checked_before_the_toml_is_parsed() {
    let env = TestEnv::new();
    let svc = service(&env);
    let ctx = env.i0(&["config:write"]);
    call::<c::SavePluginSettingsReply>(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", "a = 1\n", ""),
    )
    .await
    .unwrap();
    let err = call::<c::SavePluginSettingsReply>(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", "not toml =", ""),
    )
    .await
    .unwrap_err();
    assert_eq!(err, "h7/config_stale");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_toml_error_names_the_place_but_not_the_text() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Configuration::new(load(&env), env.home(), store.clone());
    let ctx = env.i0(&["config:write"]);
    let err = fail(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", "a = 1\ntoken = \"hunter2-secret\n", ""),
    )
    .await;
    assert_eq!(err.code, "h7/config_bad_settings");
    let all = format!("{} {} {}", err.message, err.next, err.cause);
    assert!(!all.contains("hunter2"), "{all}");
    assert!(err.message.contains("line 2"), "{}", err.message);
    assert!(!env.home().join("plugins/notes/settings.toml").exists());
    assert!(
        read_all(&store, ctx.service(), 10)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn settings_over_the_size_limit_are_refused() {
    let env = TestEnv::new();
    let svc = service(&env);
    let ctx = env.i0(&["config:read", "config:write"]);
    // A valid TOML table one byte over the limit.
    let head = "a = \"";
    let big = format!("{head}{}\"", "x".repeat(MAX_SETTINGS - head.len()));
    assert_eq!(big.len(), MAX_SETTINGS + 1);
    let err = fail(&svc, &ctx, "save_plugin_settings", save("notes", &big, "")).await;
    assert_eq!(err.code, "h7/config_bad_settings");
    assert!(err.message.contains("limit"), "{}", err.message);
    assert!(!env.home().join("plugins").exists());
    let dir = env.home().join("plugins/notes");
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("settings.toml"), &big).unwrap();
    let err = fail(&svc, &ctx, "plugin_settings", read("notes")).await;
    assert_eq!(err.code, "h7/config_bad_settings");
    assert!(!err.message.contains("xxxx"), "the reply echoes the file");
    let err = fail(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", "a = 1\n", &rev_of(big.as_bytes())),
    )
    .await;
    assert_eq!(err.code, "h7/config_bad_settings");
    // Exactly at the limit is fine.
    let fits = &big[..MAX_SETTINGS - 1];
    let fits = format!("{fits}\"");
    assert_eq!(fits.len(), MAX_SETTINGS);
    std::fs::remove_file(dir.join("settings.toml")).unwrap();
    call::<c::SavePluginSettingsReply>(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", &fits, ""),
    )
    .await
    .unwrap();
    let got: c::PluginSettingsReply = call(&svc, &ctx, "plugin_settings", read("notes"))
        .await
        .unwrap();
    assert_eq!(got.values_toml.len(), MAX_SETTINGS);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_save_dropped_mid_call_still_writes_and_logs() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Configuration::new(load(&env), env.home(), store.clone());
    let ctx = env.i0(&["config:write"]);
    let args = save("notes", "a = 1\n", "").encode_to_vec();
    // Poll the call once, then drop it, as the host's abort on cancel does.
    let _ = tokio::time::timeout(
        Duration::ZERO,
        unary(svc.dispatch(&ctx, "save_plugin_settings", &args)),
    )
    .await;
    let mut log = Vec::new();
    for _ in 0..500 {
        log = read_all(&store, ctx.service(), 10).await.unwrap();
        if !log.is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(log.len(), 1, "the dropped save left no event");
    let ev = c::PluginSettingsSavedEvent::decode(&log[0].entry.payload[..]).unwrap();
    let file = std::fs::read(env.home().join("plugins/notes/settings.toml")).unwrap();
    assert_eq!(file, b"a = 1\n");
    assert_eq!(
        ev.rev,
        rev_of(&file),
        "the file disagrees with the logged rev"
    );
    // The lock was let go and the next save sees the dropped one's rev.
    let stale = call::<c::SavePluginSettingsReply>(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", "b = 2\n", ""),
    )
    .await
    .unwrap_err();
    assert_eq!(stale, "h7/config_stale");
    call::<c::SavePluginSettingsReply>(
        &svc,
        &ctx,
        "save_plugin_settings",
        save("notes", "b = 2\n", &ev.rev),
    )
    .await
    .unwrap();
    assert_eq!(read_all(&store, ctx.service(), 10).await.unwrap().len(), 2);
}

#[tokio::test(flavor = "multi_thread")]
async fn saves_dropped_at_random_points_keep_file_and_log_in_step() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Arc::new(Configuration::new(load(&env), env.home(), store.clone()));
    let ctx = env.i0(&["config:read", "config:write"]);
    let tasks: Vec<_> = (0..16u64)
        .map(|n| {
            let (svc, ctx) = (Arc::clone(&svc), ctx.clone());
            tokio::spawn(async move {
                let got: c::PluginSettingsReply =
                    call(&svc, &ctx, "plugin_settings", read("notes"))
                        .await
                        .unwrap();
                let args = save("notes", &format!("n = {n}\n"), &got.rev).encode_to_vec();
                let _ = tokio::time::timeout(
                    Duration::from_micros(n * 150),
                    unary(svc.dispatch(&ctx, "save_plugin_settings", &args)),
                )
                .await;
            })
        })
        .collect();
    for t in tasks {
        t.await.unwrap();
    }
    // Wait for any save still running on its own task: it holds the lock,
    // so one more read-and-save goes after all of them.
    let got: c::PluginSettingsReply = loop {
        let got: c::PluginSettingsReply = call(&svc, &ctx, "plugin_settings", read("notes"))
            .await
            .unwrap();
        match call::<c::SavePluginSettingsReply>(
            &svc,
            &ctx,
            "save_plugin_settings",
            save("notes", "last = true\n", &got.rev),
        )
        .await
        {
            Ok(_) => break got,
            Err(code) => assert_eq!(code, "h7/config_stale"),
        }
    };
    let log = read_all(&store, ctx.service(), 64).await.unwrap();
    let revs: Vec<String> = log
        .iter()
        .map(|e| {
            c::PluginSettingsSavedEvent::decode(&e.entry.payload[..])
                .unwrap()
                .rev
        })
        .collect();
    // Every write has one event, in write order: the rev the last save
    // checked against is the one logged just before it.
    let before = if revs.len() >= 2 {
        revs[revs.len() - 2].as_str()
    } else {
        ""
    };
    assert_eq!(got.rev, before, "{revs:?}");
    let file = std::fs::read(env.home().join("plugins/notes/settings.toml")).unwrap();
    assert_eq!(revs.last().unwrap(), &rev_of(&file));
}

#[tokio::test(flavor = "multi_thread")]
async fn below_i0_a_caller_reads_only_its_own_plugin() {
    let env = TestEnv::new();
    let svc = service(&env);
    let notes = env.ctx(
        "plugin/notes/agent/2",
        env.limits(Level::I1, &["config:read"], false),
    );
    let own: c::PluginSettingsReply = call(&svc, &notes, "plugin_settings", read("notes"))
        .await
        .unwrap();
    assert_eq!(own.rev, "");
    let other = call::<c::PluginSettingsReply>(&svc, &notes, "plugin_settings", read("mail"))
        .await
        .unwrap_err();
    assert_eq!(other, "h7/denied");
    let thread = call::<c::PluginSettingsReply>(
        &svc,
        &env.i1(&["config:read"]),
        "plugin_settings",
        read("notes"),
    )
    .await
    .unwrap_err();
    assert_eq!(thread, "h7/denied");
    let trusted: c::PluginSettingsReply = call(
        &svc,
        &env.i0(&["config:read"]),
        "plugin_settings",
        read("mail"),
    )
    .await
    .unwrap();
    assert_eq!(trusted.values_toml, "");
}
