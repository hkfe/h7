#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::sync::Mutex;

use h7_commands::parse::{Line, ParseError, parse};
use h7_commands::plugin::{
    LOG_LINES, MAX_LOG_LINES, PluginVerb, USAGE, health_text, parse_words, plain, run, table,
};
use h7_commands::service::{Caller, Commands};
use h7_commands::{About, COMMANDS};
use h7_services_api::errors::CommandsError;
use h7_services_api::pb::catalog::{Conflict, ConflictKind};
use h7_services_api::pb::commands::{Action, RunRequest};
use h7_services_api::pb::intents::{IntentKind, Outcome, ViewKind};
use h7_services_api::pb::plugins::{
    HealthItem, HealthReply, HealthRequest, InstallReply, InstallRequest, KeepRequest, LogLine,
    LogReply, LogRequest, PinReply, PinRequest, PluginInfo, Refusal, ReloadReply, ReloadRequest,
    RemoveReply, RemoveRequest, RollbackReply, RollbackRequest, UnpinRequest, UpdateReply,
    UpdateRequest,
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
        refusals: Vec::new(),
        conflicts: Vec::new(),
        problem: None,
        health: Vec::new(),
        health_ms: None,
        card: None,
    }
}

fn line(at: u64, text: &str) -> LogLine {
    LogLine {
        at,
        level: "warn".into(),
        text: text.into(),
    }
}

/// How the scripted plugins service answers.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Answer {
    #[default]
    Full,
    /// Empty update and log replies.
    Empty,
    /// Bytes that do not decode as any reply.
    Garbage,
}

/// Records each call and answers from a fixed script.
#[derive(Default)]
struct Script {
    calls: Mutex<Vec<(String, String, Vec<u8>)>>,
    refuse: Option<&'static str>,
    answer: Answer,
}

impl Caller for Script {
    fn call<'a>(
        &'a self,
        service: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        self.calls
            .lock()
            .unwrap()
            .push((service.into(), method.into(), args));
        let out = if let Some(code) = self.refuse {
            Err(ServiceError::new(
                code,
                "refused: the grant lacks plugins:manage",
                "ask the owner for plugins:manage",
            ))
        } else if self.answer == Answer::Garbage {
            Ok(vec![0xff, 0xff, 0xff])
        } else if self.answer == Answer::Empty {
            Ok(match method {
                "update" => UpdateReply { updated: vec![] }.encode_to_vec(),
                "log" => LogReply { lines: vec![] }.encode_to_vec(),
                _ => Vec::new(),
            })
        } else {
            Ok(match method {
                "health" => HealthReply {
                    plugins: vec![
                        info("manager", "running", ""),
                        info("git", "parked", "h7/plugin_error"),
                    ],
                }
                .encode_to_vec(),
                "reload" => ReloadReply {}.encode_to_vec(),
                "remove" => RemoveReply {}.encode_to_vec(),
                "update" => UpdateReply {
                    updated: vec!["git".into()],
                }
                .encode_to_vec(),
                "install" => InstallReply {
                    version: "2.0.0".into(),
                }
                .encode_to_vec(),
                "pin" => PinReply {
                    version: "1.2.0".into(),
                }
                .encode_to_vec(),
                "rollback" => RollbackReply {
                    version: "1.1.0".into(),
                }
                .encode_to_vec(),
                "log" => LogReply {
                    lines: vec![line(1, "first"), line(2, "second"), line(3, "slow tick")],
                }
                .encode_to_vec(),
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
    RunRequest {
        line: line.into(),
        thread: None,
        client: None,
        caller: None,
    }
}

#[test]
fn words_parse() {
    assert_eq!(parse_words(&[]), Ok(PluginVerb::List));
    assert_eq!(parse_words(&["list"]), Ok(PluginVerb::List));
    assert_eq!(
        parse_words(&["install", "git"]),
        Ok(PluginVerb::Install {
            name: "git".into(),
            version: None
        })
    );
    assert_eq!(
        parse_words(&["install", "git", "1.2.0"]),
        Ok(PluginVerb::Install {
            name: "git".into(),
            version: Some("1.2.0".into())
        })
    );
    assert_eq!(parse_words(&["update"]), Ok(PluginVerb::Update(None)));
    assert_eq!(
        parse_words(&["update", "git"]),
        Ok(PluginVerb::Update(Some("git".into())))
    );
    assert_eq!(
        parse_words(&["Remove", "git"]),
        Ok(PluginVerb::Remove("git".into()))
    );
    assert_eq!(
        parse_words(&["reload", "manager"]),
        Ok(PluginVerb::Reload("manager".into()))
    );
    assert_eq!(
        parse_words(&["log", "manager"]),
        Ok(PluginVerb::Log {
            name: "manager".into(),
            lines: LOG_LINES
        })
    );
    assert_eq!(
        parse_words(&["log", "manager", "9999"]),
        Ok(PluginVerb::Log {
            name: "manager".into(),
            lines: MAX_LOG_LINES
        })
    );
    assert_eq!(
        parse_words(&["pin", "git"]),
        Ok(PluginVerb::Pin {
            name: "git".into(),
            version: None
        })
    );
    assert_eq!(
        parse_words(&["pin", "git", "1.2.0"]),
        Ok(PluginVerb::Pin {
            name: "git".into(),
            version: Some("1.2.0".into())
        })
    );
    assert_eq!(
        parse_words(&["unpin", "git"]),
        Ok(PluginVerb::Unpin("git".into()))
    );
    assert_eq!(
        parse_words(&["rollback", "git"]),
        Ok(PluginVerb::Rollback("git".into()))
    );
    assert_eq!(
        parse_words(&["keep", "notes"]),
        Ok(PluginVerb::Keep("notes".into()))
    );
    for bad in [
        &["reload"][..],
        &["install"],
        &["pin"],
        &["unpin"],
        &["unpin", "git", "1.2.0"],
        &["rollback"],
        &["rollback", "git", "1.0.0"],
        &["keep"],
        &["keep", "notes", "now"],
        &["log"],
        &["log", "m", "x"],
        &["log", "m", "0"],
        &["frob"],
        &["list", "x"],
    ] {
        assert_eq!(parse_words(bad), Err(USAGE), "{bad:?}");
    }
    assert_eq!(
        parse("/plugin reload manager"),
        Ok(Line::Plugin(PluginVerb::Reload("manager".into())))
    );
    assert_eq!(parse("/plugin frob"), Err(ParseError::Usage(USAGE)));
    assert!(
        COMMANDS
            .iter()
            .any(|c| c.name == "plugin" && c.usage == USAGE)
    );
}

#[test]
fn the_table_shows_status_and_code() {
    let t = table(&[
        info("manager", "running", ""),
        info("git", "parked", "h7/plugin_error"),
    ]);
    assert_eq!(
        t,
        "manager  1.2.0  running\ngit      1.2.0  parked   h7/plugin_error"
    );
    assert_eq!(table(&[]), "no plugins installed");
}

#[test]
fn the_table_shows_what_a_plugin_was_refused_under_its_row() {
    let mut git = info("git", "running", "");
    git.refusals = vec![Refusal {
        tool: "git:write".into(),
        code: "h7/tool_not_granted".into(),
        count: 312,
        scope_hint: "declare scopes = [\"write\"] for git in [services] in plugin.toml".into(),
        first_ms: 1,
        last_ms: 2,
    }];
    assert_eq!(
        table(&[git, info("manager", "running", "")]),
        "git      1.2.0  running\n  refused git:write x312: declare scopes = [\"write\"] for git in [services] in plugin.toml\nmanager  1.2.0  running"
    );
}

#[test]
fn the_table_shows_a_plugins_name_collisions_under_its_row() {
    let mut zed = info("zed", "running", "");
    zed.conflicts = vec![Conflict {
        name: "deploy".into(),
        kind: ConflictKind::Command as i32,
        winner: "plugin:alpha".into(),
        losers: vec!["plugin:zed".into()],
    }];
    assert_eq!(
        table(&[zed]),
        "zed  1.2.0  running\n  name collision (command /deploy): plugin:alpha keeps it, not plugin:zed"
    );
}

#[tokio::test]
async fn each_verb_is_one_plugins_call_with_the_right_args() {
    let s = Script::default();
    let list = svc().run_line(req("/plugin"), &s).await.unwrap();
    assert!(list.text.starts_with("manager"));
    let reload = svc()
        .run_line(req("/plugin reload manager"), &s)
        .await
        .unwrap();
    assert_eq!(reload.text, "manager reloaded");
    let update = svc().run_line(req("/plugin update"), &s).await.unwrap();
    assert_eq!(update.text, "updated: git");
    let log = svc()
        .run_line(req("/plugin log manager 2"), &s)
        .await
        .unwrap();
    assert_eq!(log.text, "2  warn  second\n3  warn  slow tick");
    let install = svc()
        .run_line(req("/plugin install git"), &s)
        .await
        .unwrap();
    assert_eq!(install.text, "git 2.0.0 installed");
    let remove = svc().run_line(req("/plugin remove git"), &s).await.unwrap();
    assert_eq!(remove.text, "git removed");
    let update_one = svc().run_line(req("/plugin update git"), &s).await.unwrap();
    assert_eq!(update_one.text, "updated: git");
    let install_v = svc()
        .run_line(req("/plugin install git 1.2.0"), &s)
        .await
        .unwrap();
    assert_eq!(install_v.text, "git 2.0.0 installed");
    let calls = s.calls.lock().unwrap();
    let methods: Vec<(&str, &str)> = calls
        .iter()
        .map(|(a, b, _)| (a.as_str(), b.as_str()))
        .collect();
    assert_eq!(
        methods,
        [
            ("plugins", "health"),
            ("plugins", "reload"),
            ("plugins", "update"),
            ("plugins", "log"),
            ("plugins", "install"),
            ("plugins", "remove"),
            ("plugins", "update"),
            ("plugins", "install")
        ]
    );
    assert_eq!(
        ReloadRequest::decode(calls[1].2.as_slice()).unwrap().name,
        "manager"
    );
    assert_eq!(
        UpdateRequest::decode(calls[2].2.as_slice()).unwrap().name,
        None
    );
    assert_eq!(
        LogRequest::decode(calls[3].2.as_slice()).unwrap(),
        LogRequest {
            name: "manager".into(),
            peek: false,
        }
    );
    assert_eq!(
        InstallRequest::decode(calls[4].2.as_slice()).unwrap(),
        InstallRequest {
            name: "git".into(),
            version: None
        }
    );
    assert_eq!(
        RemoveRequest::decode(calls[5].2.as_slice()).unwrap(),
        RemoveRequest { name: "git".into() }
    );
    assert_eq!(
        UpdateRequest::decode(calls[6].2.as_slice())
            .unwrap()
            .name
            .as_deref(),
        Some("git")
    );
    assert_eq!(
        InstallRequest::decode(calls[7].2.as_slice()).unwrap(),
        InstallRequest {
            name: "git".into(),
            version: Some("1.2.0".into())
        }
    );
}

#[tokio::test]
async fn pin_and_unpin_are_one_plugins_call_each() {
    let s = Script::default();
    let pin = svc().run_line(req("/plugin pin git"), &s).await.unwrap();
    assert_eq!(pin.text, "git pinned at 1.2.0");
    let pin_v = svc()
        .run_line(req("/plugin pin git 1.2.0"), &s)
        .await
        .unwrap();
    assert_eq!(pin_v.text, "git pinned at 1.2.0");
    let unpin = svc().run_line(req("/plugin unpin git"), &s).await.unwrap();
    assert_eq!(unpin.text, "git unpinned");
    let calls = s.calls.lock().unwrap();
    let methods: Vec<&str> = calls.iter().map(|(_, m, _)| m.as_str()).collect();
    assert_eq!(methods, ["pin", "pin", "unpin"]);
    assert_eq!(
        PinRequest::decode(calls[0].2.as_slice()).unwrap(),
        PinRequest {
            name: "git".into(),
            version: None
        }
    );
    assert_eq!(
        PinRequest::decode(calls[1].2.as_slice()).unwrap(),
        PinRequest {
            name: "git".into(),
            version: Some("1.2.0".into())
        }
    );
    assert_eq!(
        UnpinRequest::decode(calls[2].2.as_slice()).unwrap(),
        UnpinRequest { name: "git".into() }
    );
}

#[tokio::test]
async fn rollback_is_one_plugins_call() {
    let s = Script::default();
    let done = svc()
        .run_line(req("/plugin rollback git"), &s)
        .await
        .unwrap();
    assert_eq!(done.text, "git rolled back to 1.1.0");
    let calls = s.calls.lock().unwrap();
    let methods: Vec<&str> = calls.iter().map(|(_, m, _)| m.as_str()).collect();
    assert_eq!(methods, ["rollback"]);
    assert_eq!(
        RollbackRequest::decode(calls[0].2.as_slice()).unwrap(),
        RollbackRequest { name: "git".into() }
    );
}

/// `/plugin keep` ends an agent-written plugin's probation (plugin API
/// v3 17.5): one plugins call.
#[tokio::test]
async fn keep_is_one_plugins_call() {
    let s = Script::default();
    let done = svc().run_line(req("/plugin keep notes"), &s).await.unwrap();
    assert!(done.text.starts_with("notes kept"), "{}", done.text);
    let calls = s.calls.lock().unwrap();
    let methods: Vec<&str> = calls.iter().map(|(_, m, _)| m.as_str()).collect();
    assert_eq!(methods, ["keep"]);
    assert_eq!(
        KeepRequest::decode(calls[0].2.as_slice()).unwrap(),
        KeepRequest {
            name: "notes".into()
        }
    );
}

/// A `/plugin` verb replies with its text; `/plugin log <name>` opens
/// that plugin's log instead (contract spec 5.2).
#[tokio::test]
async fn verbs_reply_and_the_log_opens_its_view() {
    let s = Script::default();
    let reload = svc()
        .run_line(req("/plugin reload manager"), &s)
        .await
        .unwrap();
    let r = reload.reply.unwrap();
    assert_eq!(r.outcome, Outcome::Handled as i32);
    assert!(!r.request.is_empty());
    assert_eq!(r.intents.len(), 1);
    let it = &r.intents[0];
    assert_eq!(it.kind, IntentKind::Reply as i32);
    assert_eq!(it.from, "server");
    assert!(it.id.starts_with("server/"), "{}", it.id);
    assert_eq!(it.reply.as_ref().unwrap().text, "manager reloaded");

    let log = svc()
        .run_line(req("/plugin log manager 2"), &s)
        .await
        .unwrap();
    assert_eq!(log.action(), Action::Show);
    assert_eq!(log.text, "2  warn  second\n3  warn  slow tick");
    let r = log.reply.unwrap();
    assert_eq!(r.outcome, Outcome::Handled as i32);
    let [it] = r.intents.as_slice() else {
        panic!("one intent: {:?}", r.intents)
    };
    assert_eq!(it.kind, IntentKind::Open as i32);
    let view = it.view.as_ref().unwrap();
    assert_eq!(view.kind, ViewKind::Log as i32);
    assert_eq!(view.plugin_log.as_deref(), Some("manager"));
}

#[tokio::test]
async fn empty_replies_say_so() {
    let s = Script {
        answer: Answer::Empty,
        ..Script::default()
    };
    let update = svc().run_line(req("/plugin update"), &s).await.unwrap();
    assert_eq!(update.text, "everything is up to date");
    let log = svc().run_line(req("/plugin log git"), &s).await.unwrap();
    assert_eq!(log.text, "git has logged nothing");
}

#[tokio::test]
async fn a_reply_that_does_not_decode_is_a_command_failure() {
    let s = Script {
        answer: Answer::Garbage,
        ..Script::default()
    };
    let err = run(PluginVerb::List, &s).await.unwrap_err();
    assert!(
        matches!(&err, CommandsError::CommandFailed { what } if what == "plugins.health"),
        "{err:?}"
    );
}

/// Log text and level from a plugin cannot carry escapes or newlines to the client terminal.
#[tokio::test]
async fn log_lines_are_plain_text() {
    assert_eq!(plain("a\u{1b}[31mred\nb\tc"), "a [31mred b c");

    struct Noisy;
    impl Caller for Noisy {
        fn call<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
            _: Vec<u8>,
        ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
            let lines = vec![LogLine {
                at: 7,
                level: "warn\u{1b}[2J".into(),
                text: "boom\r\nfake prompt".into(),
            }];
            Box::pin(async move { Ok(LogReply { lines }.encode_to_vec()) })
        }
    }
    let out = run(
        PluginVerb::Log {
            name: "git".into(),
            lines: LOG_LINES,
        },
        &Noisy,
    )
    .await
    .unwrap();
    assert_eq!(out, "7  warn [2J  boom  fake prompt");
}

#[test]
fn table_widths_count_chars_not_bytes() {
    let t = table(&[
        info("caf\u{e9}", "running", ""),
        info("git", "parked", "h7/plugin_error"),
    ]);
    assert_eq!(
        t,
        "caf\u{e9}  1.2.0  running\ngit   1.2.0  parked   h7/plugin_error"
    );
}

#[tokio::test]
async fn a_refusal_comes_back_with_its_own_code() {
    let s = Script {
        refuse: Some("h7/plugin_unknown"),
        ..Script::default()
    };
    let err = svc()
        .run_line(req("/plugin reload manager"), &s)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "h7/plugin_unknown");
}

fn item(level: &str, text: &str, code: Option<&str>, class: Option<&str>) -> HealthItem {
    HealthItem {
        level: level.into(),
        text: text.into(),
        next: Some("log in again".into()),
        code: code.map(String::from),
        class: class.map(String::from),
    }
}

#[test]
fn health_words_parse() {
    assert_eq!(parse_words(&["health"]), Ok(PluginVerb::Health(None)));
    assert_eq!(
        parse_words(&["health", "git"]),
        Ok(PluginVerb::Health(Some("git".into())))
    );
    assert_eq!(parse_words(&["health", "a", "b"]), Err(USAGE));
}

#[test]
fn the_table_shows_a_plugins_red_health_under_its_row() {
    let mut git = info("git", "running", "");
    git.health = vec![
        item("ok", "repo found", None, None),
        item(
            "error",
            "not logged in",
            Some("git/no_login"),
            Some("setup"),
        ),
    ];
    assert_eq!(
        table(&[git]),
        "git  1.2.0  running\n  health error: not logged in (git/no_login, setup) · log in again"
    );
}

#[test]
fn health_lists_only_red_plugins_or_one_by_name() {
    let mut git = info("git", "running", "");
    git.health = vec![item(
        "error",
        "slow",
        Some("h7/plugin_health_timeout"),
        Some("plugin"),
    )];
    let mut todo = info("todo", "running", "");
    todo.health = vec![item("ok", "fine", None, None)];
    let both = [git, todo];
    assert_eq!(
        health_text(&both, None),
        "git\n  health error: slow (h7/plugin_health_timeout, plugin) · log in again"
    );
    assert_eq!(
        health_text(&both, Some("todo")),
        "todo\n  health ok: fine · log in again"
    );
    assert_eq!(health_text(&both[1..], None), "no plugin reports a problem");
}

#[tokio::test]
async fn health_is_one_plugins_call_with_the_name() {
    let s = Script::default();
    svc().run_line(req("/plugin health git"), &s).await.unwrap();
    let calls = s.calls.lock().unwrap();
    assert_eq!(
        (calls[0].0.as_str(), calls[0].1.as_str()),
        ("plugins", "health")
    );
    assert_eq!(
        HealthRequest::decode(calls[0].2.as_slice())
            .unwrap()
            .name
            .as_deref(),
        Some("git")
    );
}
