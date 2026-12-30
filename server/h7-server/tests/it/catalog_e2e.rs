#![allow(clippy::expect_used, clippy::unwrap_used)]

//! End to end: the real server (`Server::start`, as `serve` runs it) with
//! fake backends offering their providers, and the TS SDK
//! (`sdk/ts/e2e/catalog.e2e.ts`) reading the catalog over the local pipe:
//! providers, models with their efforts, commands. Needs Bun: the nightly
//! deep suite provides it (`H7_SDK_BUN`), else `bun` on PATH.

use crate::support;

use std::process::Stdio;
use std::sync::Arc;

use h7_backend_contract::{
    BackendEvent, CommandSource, EventBody, OptionChoice, ProviderCommand, ProviderModel,
    effort_option,
};
use h7_backend_runtime::SessionEvent;
use h7_identity::{KeyKind, Keypair};
use h7_server::boot::boot;
use h7_server::pair::{Pairing, pair};
use h7_server::serve::Server;
use h7_threads::host::EngineFactory;
use support::endpoint;
use support::engines::{Script, fake_engine_factory};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;

const SEED: [u8; 32] = [11; 32];

fn sdk_dir() -> std::path::PathBuf {
    std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../sdk/ts")
}

fn model(id: &str, default: bool) -> ProviderModel {
    let level = |v: &str| OptionChoice {
        value: v.into(),
        label: v.into(),
        help: String::new(),
        risk: None,
    };
    ProviderModel {
        id: id.into(),
        label: id.into(),
        is_default: default,
        options: vec![effort_option(vec![level("low"), level("high")], None).unwrap()],
        ..Default::default()
    }
}

fn offers(models: Vec<ProviderModel>, commands: Vec<ProviderCommand>) -> Script {
    let say = |body| SessionEvent::Backend(BackendEvent::main(body));
    Script::Says(
        vec![
            say(EventBody::ModelsOffered { models }),
            say(EventBody::CommandsOffered { commands }),
        ],
        true,
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "nightly"]
async fn the_ts_sdk_reads_the_catalog_the_backends_offered() {
    let home = tempfile::tempdir().unwrap();
    let key = Keypair::from_seed(KeyKind::Client, &SEED);
    pair(
        home.path(),
        &Pairing::new(
            "tui-1",
            &key.public().to_hex(),
            Some("*,accounts:use"),
            None,
        )
        .unwrap(),
    )
    .unwrap();
    // `<home>/identity/client/tui-1.key`, where the TS client reads its key.
    std::fs::create_dir_all(home.path().join("identity/client")).unwrap();
    std::fs::write(home.path().join("identity/client/tui-1.key"), SEED).unwrap();

    let booted = boot(home.path(), false).unwrap();
    let mut server = Server::start(booted, vec![endpoint(home.path())])
        .await
        .unwrap();
    let review = ProviderCommand {
        name: "review".into(),
        description: "Review the diff".into(),
        args_hint: None,
        source: CommandSource::Skill,
    };
    let engines: Vec<Arc<dyn EngineFactory>> = vec![
        fake_engine_factory(
            "claude",
            offers(
                vec![model("opus", true), model("opus[1m]", false)],
                vec![review],
            ),
        ),
        fake_engine_factory("codex", offers(vec![model("gpt-5", true)], Vec::new())),
        fake_engine_factory("acp", Script::Fails("no agent is set up".into())),
    ];
    server.offer_providers(engines);

    let bun = std::env::var("H7_SDK_BUN").unwrap_or_else(|_| "bun".into());
    let client = server.node.child("client", "tui-1").unwrap();
    let mut child = Command::new(bun)
        .arg("e2e/catalog.e2e.ts")
        .current_dir(sdk_dir())
        .env("H7_E2E_ENDPOINT", &server.endpoints[0])
        .env("H7_E2E_HOME", home.path())
        .env("H7_E2E_CLIENT", client.to_string())
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .expect("H7_SDK_BUN or bun on PATH");
    let mut out = BufReader::new(child.stdout.take().unwrap()).lines();
    let mut verdict = "FAIL the TS side exited without a verdict".to_string();
    while let Some(line) = out.next_line().await.unwrap() {
        eprintln!("ts: {line}");
        if line == "PASS" || line.starts_with("FAIL") {
            verdict = line;
            break;
        }
    }
    assert_eq!(verdict, "PASS");
    assert!(child.wait().await.unwrap().success());
    server.stop().await;
}
