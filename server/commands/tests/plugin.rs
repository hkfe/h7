#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Mutex;

use h7_commands::parse::{Line, ParseError, parse};
use h7_commands::plugin::{LOG_LINES, MAX_LOG_LINES, PluginVerb, USAGE, parse_words, table};
use h7_commands::service::{Caller, Commands};
use h7_commands::{About, COMMANDS};
use h7_services_api::pb::commands::RunRequest;
use h7_services_api::pb::plugins::{
    InstallReply, InstallRequest, ListReply, LogLine, LogReply, LogRequest, PluginInfo, ReloadReply, ReloadRequest,
    UpdateReply, UpdateRequest,
};
use h7_services_api::rt::{BoxFuture, ServiceError};
use prost::Message;

fn info(name: &str, status: &str, code: &str) -> PluginInfo {
    PluginInfo {
        name: name.into(),
        version: "1.2.0".into(),
        status: status.into(),
        runs: "lazy".into(),
        origin: "registry".into(),
        restarts: 0,
        code: code.into(),
        message: String::new(),
        next: String::new(),
        retry_ms: None,
    }
}

fn line(at: u64, text: &str) -> LogLine {
    LogLine { at, level: "warn".into(), text: text.into() }
}

/// Records each call and answers from a fixed script.
#[derive(Default)]
struct Script {
    calls: Mutex<Vec<(String, String, Vec<u8>)>>,
    refuse: Option<&'static str>,
}

impl Caller for Script {
    fn call<'a>(&'a self, service: &'a str, method: &'a str, args: Vec<u8>)
    -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        self.calls.lock().unwrap().push((service.into(), method.into(), args));
        let out = if let Some(code) = self.refuse {
            Err(ServiceError::new(code, "refused: the grant lacks plugins:manage", "ask the owner for plugins:manage"))
        } else {
            Ok(match method {
                "list" => ListReply { plugins: vec![info("manager", "running", ""), info("git", "parked", "h7/plugin_error")] }
                    .encode_to_vec(),
                "reload" => ReloadReply {}.encode_to_vec(),
                "update" => UpdateReply { updated: vec!["git".into()] }.encode_to_vec(),
                "install" => InstallReply { version: "2.0.0".into() }.encode_to_vec(),
                "log" => LogReply { lines: vec![line(1, "first"), line(2, "second"), line(3, "slow tick")] }.encode_to_vec(),
                _ => Vec::new(),
            })
        };
        Box::pin(async move { out })
    }
}

fn svc() -> Commands {
    Commands::new(About::of_this_build("0.6.0"), std::env::temp_dir())
}

fn req(line: &str) -> RunRequest {
    RunRequest { line: line.into(), thread: None, client: None }
}

#[test]
fn words_parse() {
    assert_eq!(parse_words(&[]), Ok(PluginVerb::List));
    assert_eq!(parse_words(&["list"]), Ok(PluginVerb::List));
    assert_eq!(parse_words(&["install", "git"]), Ok(PluginVerb::Install { name: "git".into(), version: None }));
    assert_eq!(parse_words(&["install", "git", "1.2.0"]), Ok(PluginVerb::Install { name: "git".into(), version: Some("1.2.0".into()) }));
    assert_eq!(parse_words(&["update"]), Ok(PluginVerb::Update(None)));
    assert_eq!(parse_words(&["update", "git"]), Ok(PluginVerb::Update(Some("git".into()))));
    assert_eq!(parse_words(&["Remove", "git"]), Ok(PluginVerb::Remove("git".into())));
    assert_eq!(parse_words(&["reload", "manager"]), Ok(PluginVerb::Reload("manager".into())));
    assert_eq!(parse_words(&["log", "manager"]), Ok(PluginVerb::Log { name: "manager".into(), lines: LOG_LINES }));
    assert_eq!(parse_words(&["log", "manager", "9999"]), Ok(PluginVerb::Log { name: "manager".into(), lines: MAX_LOG_LINES }));
    for bad in [&["reload"][..], &["install"], &["log"], &["log", "m", "x"], &["log", "m", "0"], &["frob"], &["list", "x"]] {
        assert_eq!(parse_words(bad), Err(USAGE), "{bad:?}");
    }
    assert_eq!(parse("/plugin reload manager"), Ok(Line::Plugin(PluginVerb::Reload("manager".into()))));
    assert_eq!(parse("/plugin frob"), Err(ParseError::Usage(USAGE)));
    assert!(COMMANDS.iter().any(|c| c.name == "plugin" && c.usage == USAGE));
}

#[test]
fn the_table_shows_status_and_code() {
    let t = table(&[info("manager", "running", ""), info("git", "parked", "h7/plugin_error")]);
    assert_eq!(t, "manager  1.2.0  running\ngit      1.2.0  parked   h7/plugin_error");
    assert_eq!(table(&[]), "no plugins installed");
}

#[tokio::test]
async fn each_verb_is_one_plugins_call_with_the_right_args() {
    let s = Script::default();
    let list = svc().run_line(req("/plugin"), &s).await.unwrap();
    assert!(list.text.starts_with("manager"));
    let reload = svc().run_line(req("/plugin reload manager"), &s).await.unwrap();
    assert_eq!(reload.text, "manager reloaded");
    let update = svc().run_line(req("/plugin update"), &s).await.unwrap();
    assert_eq!(update.text, "updated: git");
    let log = svc().run_line(req("/plugin log manager 2"), &s).await.unwrap();
    assert_eq!(log.text, "2  warn  second\n3  warn  slow tick");
    let install = svc().run_line(req("/plugin install git"), &s).await.unwrap();
    assert_eq!(install.text, "git 2.0.0 installed");
    let calls = s.calls.lock().unwrap();
    let methods: Vec<(&str, &str)> = calls.iter().map(|(a, b, _)| (a.as_str(), b.as_str())).collect();
    assert_eq!(methods, [("plugins", "list"), ("plugins", "reload"), ("plugins", "update"), ("plugins", "log"), ("plugins", "install")]);
    assert_eq!(ReloadRequest::decode(calls[1].2.as_slice()).unwrap().name, "manager");
    assert_eq!(UpdateRequest::decode(calls[2].2.as_slice()).unwrap().name, None);
    assert_eq!(LogRequest::decode(calls[3].2.as_slice()).unwrap(), LogRequest { name: "manager".into() });
    assert_eq!(InstallRequest::decode(calls[4].2.as_slice()).unwrap(), InstallRequest { name: "git".into(), version: None });
}

#[tokio::test]
async fn a_refusal_comes_back_with_its_own_code() {
    let s = Script { refuse: Some("h7/plugin_unknown"), ..Script::default() };
    let err = svc().run_line(req("/plugin reload manager"), &s).await.unwrap_err();
    assert_eq!(err.code(), "h7/plugin_unknown");
}
