//! Plugin UI in the state tree (spec 9.6): the write limit and the
//! plugin's own address ([`UiWriter`]), and a plugin actor's mounts,
//! accents, panels and `plugin.ui_event` over a fake sink.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use crate::support;

use std::time::{Duration, Instant};

use h7_kernel::Address;
use h7_plugins_host::testing::{UiWrite, fake_ui_sink};
use h7_plugins_host::ui::{
    ASK_WAIT_MS, Callers, MAX_ASK_WAIT_MS, MIN_ASK_WAIT_MS, UiChange, UiWriter, WRITES_PER_SECOND,
    ask_wait_ms, check_target, mount_props, prompt_props, sender_of, stamp, stopped_reply,
};
use h7_plugins_runtime::outbox::{AccentOut, MountOut};
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::intents as i;
use h7_services_api::pb::plugin::{UiEventReply, UiEventRequest};
use h7_services_api::pb::plugins::{AccentKind, UiNode, UiShow, UiSlot};
use h7_services_api::pb::tree::PromptState;
use h7_statetree::Value;
use prost::Message;
use support::{addr, start};

fn plugin() -> Address {
    addr("git")
}

fn at(path: &str) -> Address {
    format!("h7://you/laptop/plugin/git/{path}")
        .parse()
        .unwrap()
}

fn mount(text: &str) -> Option<Box<MountOut>> {
    Some(Box::new(MountOut {
        slot: UiSlot::Status,
        show: UiShow::Unspecified,
        title: "Git".into(),
        order: 1.0,
        target: String::new(),
        at: 0,
        client: String::new(),
        nodes: vec![UiNode {
            text: text.into(),
            ..UiNode::default()
        }],
        problem: String::new(),
    }))
}

fn change(id: &str, text: &str) -> UiChange {
    UiChange::Mount {
        id: id.into(),
        mount: mount(text),
    }
}

/// The text of the one node of a mount write.
fn text_of(props: &[(&'static str, Value)]) -> String {
    let Some((_, Value::List(nodes))) = props.iter().find(|(p, _)| *p == "nodes") else {
        panic!("no nodes: {props:?}")
    };
    let Value::Bytes(b) = &nodes[0] else {
        panic!("{nodes:?}")
    };
    UiNode::decode(b.as_ref()).unwrap().text
}

#[test]
fn writes_go_under_the_plugins_own_address() {
    let sink = fake_ui_sink();
    let mut w = UiWriter::new(plugin(), sink.clone());
    w.offer(1, change("branch", "main"));
    w.offer(
        2,
        UiChange::Accent {
            id: "dusk".into(),
            accent: Some(Box::new(AccentOut {
                kind: AccentKind::Palette,
                label: "Dusk".into(),
                colors: Vec::new(),
                words: Vec::new(),
            })),
        },
    );
    assert_eq!(w.flush(Instant::now()), None);
    let writes = sink.writes();
    let addrs: Vec<&Address> = writes.iter().map(UiWrite::addr).collect();
    assert_eq!(addrs, [&at("ui/branch"), &at("accent/dusk")]);
    let UiWrite::Set(_, props) = &writes[0] else {
        panic!("{writes:?}")
    };
    assert_eq!(text_of(props), "main");
    assert!(props.contains(&("slot", Value::I64(UiSlot::Status as i64))));
    assert!(props.contains(&("title", Value::Str("Git".into()))));
}

#[test]
fn at_most_ten_writes_go_out_a_second_and_the_rest_wait() {
    let sink = fake_ui_sink();
    let mut w = UiWriter::new(plugin(), sink.clone());
    let t0 = Instant::now();
    for i in 0..WRITES_PER_SECOND + 2 {
        w.offer(i as u64 + 1, change(&format!("m{i:02}"), "x"));
    }
    assert_eq!(w.flush(t0), Some(t0 + Duration::from_secs(1)));
    assert_eq!(sink.writes().len(), WRITES_PER_SECOND);
    assert_eq!(
        w.flush(t0 + Duration::from_millis(999)),
        Some(t0 + Duration::from_secs(1)),
        "still within the second"
    );
    assert_eq!(sink.writes().len(), WRITES_PER_SECOND);
    assert_eq!(w.flush(t0 + Duration::from_secs(1)), None);
    assert_eq!(sink.writes().len(), WRITES_PER_SECOND + 2);
}

#[test]
fn the_latest_change_of_a_mount_wins_and_an_older_one_is_dropped() {
    let sink = fake_ui_sink();
    let mut w = UiWriter::new(plugin(), sink.clone());
    w.offer(1, change("m", "one"));
    w.offer(3, change("m", "three"));
    // A wake letter that arrived late.
    w.offer(2, change("m", "two"));
    w.flush(Instant::now());
    let writes = sink.writes();
    assert_eq!(writes.len(), 1, "coalesced: {writes:?}");
    let UiWrite::Set(_, props) = &writes[0] else {
        panic!("{writes:?}")
    };
    assert_eq!(text_of(props), "three");
}

#[test]
fn a_removal_removes_only_what_was_written() {
    let sink = fake_ui_sink();
    let mut w = UiWriter::new(plugin(), sink.clone());
    w.offer(
        1,
        UiChange::Mount {
            id: "never".into(),
            mount: None,
        },
    );
    w.offer(2, change("m", "x"));
    w.flush(Instant::now());
    w.offer(
        3,
        UiChange::Mount {
            id: "m".into(),
            mount: None,
        },
    );
    w.flush(Instant::now());
    let writes = sink.writes();
    assert_eq!(writes.len(), 2, "{writes:?}");
    assert_eq!(writes[1], UiWrite::Remove(at("ui/m")));
}

#[test]
fn clear_removes_every_mount_and_accent_written() {
    let sink = fake_ui_sink();
    let mut w = UiWriter::new(plugin(), sink.clone());
    w.offer(1, change("a", "x"));
    w.offer(
        2,
        UiChange::Accent {
            id: "calm".into(),
            accent: Some(Box::new(AccentOut {
                kind: AccentKind::Words,
                label: "Calm".into(),
                colors: Vec::new(),
                words: vec!["pondering".into()],
            })),
        },
    );
    w.flush(Instant::now());
    // Waiting, never written: nothing to remove.
    for i in 0..WRITES_PER_SECOND {
        w.offer(10 + i as u64, change(&format!("w{i}"), "x"));
    }
    w.clear();
    let removed: Vec<UiWrite> = sink
        .writes()
        .into_iter()
        .filter(|w| matches!(w, UiWrite::Remove(_)))
        .collect();
    assert_eq!(removed.len(), 2, "{removed:?}");
    assert!(removed.contains(&UiWrite::Remove(at("ui/a"))));
    assert!(removed.contains(&UiWrite::Remove(at("accent/calm"))));
}

fn ui_event(mount: &str, path: &str, kind: &str) -> Call {
    Call {
        target: Some(Target::Method("ui_event".into())),
        args: UiEventRequest {
            mount: mount.into(),
            path: path.into(),
            kind: kind.into(),
            value: String::new(),
            thread: None,
            caller: None,
        }
        .encode_to_vec(),
    }
}

/// The button text of the latest write of mounts' `count` mount.
fn count_text(writes: &[UiWrite]) -> Option<String> {
    writes.iter().rev().find_map(|w| match w {
        UiWrite::Set(a, props) if *a == addr("mounts").child("ui", "count").unwrap() => {
            Some(text_of(props))
        }
        _ => None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugins_mounts_and_accents_land_under_its_own_address() {
    let fx = start(&["mounts"]);
    fx.kernel.ensure(&addr("mounts")).await.unwrap();
    let text = fx.ui.until(count_text).await;
    assert_eq!(text, "clicked 0");
    let dusk = addr("mounts").child("accent", "dusk").unwrap();
    fx.ui
        .until(|w| w.iter().any(|w| *w.addr() == dusk).then_some(()))
        .await;
    assert!(
        fx.ui
            .writes()
            .iter()
            .all(|w| w.addr().is_within(&addr("mounts"))),
        "{:?}",
        fx.ui.writes()
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_ui_event_runs_the_handler_and_the_new_tree_is_written() {
    let fx = start(&["mounts"]);
    fx.kernel.ensure(&addr("mounts")).await.unwrap();
    fx.ui.until(count_text).await;
    let reply = support::call(
        &fx.kernel,
        addr("mounts").to_string().as_str(),
        ui_event("count", "", "press"),
    )
    .await;
    let Some(reply::Result::Ok(ok)) = reply.result else {
        panic!("{reply:?}")
    };
    assert!(UiEventReply::decode(ok.as_slice()).unwrap().handled);
    fx.ui
        .until(|w| count_text(w).filter(|t| t == "clicked 1"))
        .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_event_for_a_mount_or_handler_the_plugin_has_not_is_refused() {
    let fx = start(&["mounts"]);
    fx.kernel.ensure(&addr("mounts")).await.unwrap();
    fx.ui.until(count_text).await;
    for call in [
        ui_event("nope", "", "press"),
        ui_event("count", "3", "press"),
        ui_event("count", "", "submit"),
    ] {
        let reply: Reply =
            support::call(&fx.kernel, addr("mounts").to_string().as_str(), call).await;
        let Some(reply::Result::Error(e)) = reply.result else {
            panic!("{reply:?}")
        };
        assert_eq!(e.code, "h7/plugin_ui_unknown", "{e:?}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_parked_plugin_removes_its_mounts_and_accents() {
    let fx = start(&["mounts"]);
    fx.kernel.ensure(&addr("mounts")).await.unwrap();
    let dusk = addr("mounts").child("accent", "dusk").unwrap();
    let count = addr("mounts").child("ui", "count").unwrap();
    // Both written first: the accent goes out at load, the mount at the
    // first flush, as separate wakes.
    for made in [&count, &dusk] {
        fx.ui
            .until(|w| w.iter().any(|w| w.addr() == made).then_some(()))
            .await;
    }
    fx.kernel.park(&addr("mounts")).await.unwrap();
    for gone in [count, dusk] {
        fx.ui
            .until(|w| w.contains(&UiWrite::Remove(gone.clone())).then_some(()))
            .await;
    }
}

/// The props of the latest write of the `panel` plugin's panel `status`.
fn status_panel(writes: &[UiWrite]) -> Option<Vec<(&'static str, Value)>> {
    let at = addr("panel").child("ui", "panel.status").unwrap();
    writes.iter().rev().find_map(|w| match w {
        UiWrite::Set(a, props) if *a == at => Some(props.clone()),
        _ => None,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_panel_lands_as_a_listed_screen_mount() {
    let fx = start(&["panel"]);
    fx.kernel.ensure(&addr("panel")).await.unwrap();
    let props = fx.ui.until(status_panel).await;
    let prop = |name: &str| {
        props
            .iter()
            .find(|(p, _)| *p == name)
            .map(|(_, v)| v.clone())
    };
    assert_eq!(prop("slot"), Some(Value::I64(UiSlot::Screen as i64)));
    assert_eq!(prop("show"), Some(Value::I64(UiShow::Listed as i64)));
    assert_eq!(prop("title"), Some(Value::Str("Sync".into())));
    let Some(Value::List(nodes)) = prop("nodes") else {
        panic!("{props:?}")
    };
    let keys: Vec<String> = nodes
        .iter()
        .map(|n| match n {
            Value::Bytes(b) => UiNode::decode(b.as_ref()).unwrap().key,
            other => panic!("{other:?}"),
        })
        .collect();
    assert_eq!(keys, ["", "state", "now"]);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_press_on_a_panel_button_runs_its_command() {
    let fx = start(&["panel"]);
    fx.kernel.ensure(&addr("panel")).await.unwrap();
    fx.ui.until(status_panel).await;
    let reply = support::call(
        &fx.kernel,
        addr("panel").to_string().as_str(),
        ui_event("panel.status", "1", "press"),
    )
    .await;
    let Some(reply::Result::Ok(ok)) = reply.result else {
        panic!("{reply:?}")
    };
    assert!(UiEventReply::decode(ok.as_slice()).unwrap().handled);
    // The button's command `hide` removes the panel.
    let gone = UiWrite::Remove(addr("panel").child("ui", "panel.status").unwrap());
    fx.ui.until(|w| w.contains(&gone).then_some(())).await;
}

fn caller_to(token: &str) -> i::Target {
    i::Target {
        caller: Some(token.into()),
        all: false,
    }
}

#[test]
fn a_plugin_addresses_only_callers_it_was_given() {
    let callers = Callers::default();
    callers.remember("t1");
    assert!(check_target("git", &caller_to("t1"), &callers, false).is_ok());
    let e = check_target("git", &caller_to("t2"), &callers, false).unwrap_err();
    assert_eq!(e.code, "h7/intent_not_yours", "{e:?}");
    // No caller: the gateway's default window.
    assert!(check_target("git", &i::Target::default(), &callers, false).is_ok());
}

#[test]
fn every_window_needs_broadcast() {
    let all = i::Target {
        caller: None,
        all: true,
    };
    let callers = Callers::default();
    let e = check_target("git", &all, &callers, false).unwrap_err();
    assert_eq!(e.code, "h7/tool_not_granted", "{e:?}");
    assert!(check_target("manager", &all, &callers, true).is_ok());
}

fn mount_view(plugin: Option<&str>, mount: &str) -> i::Intent {
    i::Intent {
        kind: i::IntentKind::Open as i32,
        view: Some(i::View {
            kind: i::ViewKind::Mount as i32,
            plugin: plugin.map(String::from),
            mount: Some(mount.into()),
            ..i::View::default()
        }),
        ..i::Intent::default()
    }
}

#[test]
fn the_host_stamps_the_sender_an_id_and_its_own_mount() {
    let mut it = mount_view(None, "status");
    stamp("git", &mut it, 1_000).unwrap();
    assert_eq!(it.from, "plugin:git");
    assert_eq!(it.sent_ms, 1_000);
    assert_eq!(sender_of(&it.id), Some("git"));
    assert_eq!(it.view.unwrap().plugin.as_deref(), Some("git"));
    let mut again = mount_view(None, "status");
    stamp("git", &mut again, 1_000).unwrap();
    let mut first = mount_view(None, "status");
    stamp("git", &mut first, 1_000).unwrap();
    assert_ne!(again.id, first.id, "each id is fresh");
}

#[test]
fn an_error_reply_gets_the_envelope_and_keeps_the_old_name() {
    let mut it = i::Intent {
        kind: i::IntentKind::Reply as i32,
        reply: Some(i::Reply {
            text: "it set a theme as it loaded".into(),
            tone: i::Tone::Error as i32,
            code: Some("h7/plugin_lazy_lasting".into()),
            next: Some("load it eagerly".into()),
            problem: None,
        }),
        ..i::Intent::default()
    };
    stamp("git", &mut it, 1).unwrap();
    let reply = it.reply.unwrap();
    assert_eq!(reply.code.as_deref(), Some("h7/lazy_lasting"));
    let p = reply.problem.unwrap();
    assert_eq!(p.code, "h7/plugin_lazy_lasting");
    assert_eq!(p.from, "plugin:git");
    assert_eq!(p.next, "load it eagerly");
    // A plain reply has no envelope.
    let mut plain = i::Intent {
        kind: i::IntentKind::Reply as i32,
        reply: Some(i::Reply {
            text: "done".into(),
            ..i::Reply::default()
        }),
        ..i::Intent::default()
    };
    stamp("git", &mut plain, 1).unwrap();
    assert!(plain.reply.unwrap().problem.is_none());
}

/// `inv:Fail(err)` with a failed call's error: the window gets the
/// code's title in the envelope and in the old text alike, never the raw
/// message `show` keeps back (error codes spec 6.6).
#[test]
fn an_error_reply_sends_only_what_show_lets_through() {
    let reply = |code: &str| i::Intent {
        kind: i::IntentKind::Reply as i32,
        reply: Some(i::Reply {
            text: "panicked at src/secret.rs: token abc".into(),
            tone: i::Tone::Error as i32,
            code: Some(code.into()),
            next: None,
            problem: None,
        }),
        ..i::Intent::default()
    };
    for code in ["h7/internal", "h7/keeper_lagging"] {
        let mut it = reply(code);
        stamp("git", &mut it, 1).unwrap();
        let r = it.reply.unwrap();
        let title = h7_errors::global().by_text(code).unwrap().title;
        assert_eq!(r.text, title, "{code}");
        assert_eq!(r.problem.unwrap().message, title, "{code}");
    }
}

#[test]
fn a_stopped_reply_carries_the_envelope() {
    let reply = stopped_reply("git", "r1").reply.unwrap();
    let p = reply.problem.unwrap();
    assert_eq!(p.code, "h7/plugin_command_unhandled");
    assert_eq!(p.from, "plugin:git");
    assert_eq!(p.message, "git stopped before it answered");
}

#[test]
fn another_plugins_mount_is_not_yours() {
    let mut it = mount_view(Some("manager"), "panel.plugins");
    let e = stamp("git", &mut it, 1).unwrap_err();
    assert_eq!(e.code, "h7/intent_not_yours", "{e:?}");
    let mut own = mount_view(Some("git"), "status");
    assert!(stamp("git", &mut own, 1).is_ok());
}

fn previewed(plugin: Option<&str>) -> i::Intent {
    i::Intent {
        kind: i::IntentKind::Ask as i32,
        ask: Some(i::Ask {
            form: i::AskForm::Pick as i32,
            preview: Some(i::View {
                kind: i::ViewKind::Mount as i32,
                plugin: plugin.map(String::from),
                mount: Some("preview".into()),
                ..i::View::default()
            }),
            ..Default::default()
        }),
        ..i::Intent::default()
    }
}

#[test]
fn an_asks_preview_is_the_plugins_own_mount() {
    let mut it = previewed(None);
    stamp("git", &mut it, 1).unwrap();
    let preview = it.ask.unwrap().preview.unwrap();
    assert_eq!(preview.plugin.as_deref(), Some("git"), "filled in");
    assert_eq!(preview.mount.as_deref(), Some("preview"));
    let mut it = previewed(Some("manager"));
    let e = stamp("git", &mut it, 1).unwrap_err();
    assert_eq!(e.code, "h7/intent_not_yours", "{e:?}");
}

#[test]
fn an_ask_waits_within_bounds() {
    let ask = |ms: Option<u64>| i::Ask {
        timeout_ms: ms,
        ..Default::default()
    };
    assert_eq!(ask_wait_ms(&ask(None)), ASK_WAIT_MS);
    assert_eq!(ask_wait_ms(&ask(Some(1))), MIN_ASK_WAIT_MS);
    assert_eq!(ask_wait_ms(&ask(Some(u64::MAX))), MAX_ASK_WAIT_MS);
    assert_eq!(ask_wait_ms(&ask(Some(5_000))), 5_000);
}

fn prop<'a>(props: &'a [(&'static str, Value)], name: &str) -> &'a Value {
    &props.iter().find(|(p, _)| *p == name).expect(name).1
}

#[test]
fn an_asks_prompt_node_carries_form_client_and_choices() {
    let confirm = i::Ask {
        form: i::AskForm::Confirm as i32,
        question: "Sure?".into(),
        ..Default::default()
    };
    let client = "h7://you/laptop/client/c1";
    let props = prompt_props(&confirm, Some(client), 9);
    assert_eq!(*prop(&props, "question"), Value::Str("Sure?".into()));
    assert_eq!(
        *prop(&props, "choices"),
        Value::List(vec![Value::Str("yes".into()), Value::Str("no".into())])
    );
    assert_eq!(
        *prop(&props, "form"),
        Value::I64(i::AskForm::Confirm as i64)
    );
    assert_eq!(
        *prop(&props, "client"),
        Value::Addr(client.parse().unwrap())
    );
    assert_eq!(*prop(&props, "deadline_ms"), Value::Time(9));
    assert_eq!(
        *prop(&props, "state"),
        Value::I64(i64::from(PromptState::Open as i32))
    );
    let names: Vec<&str> = props.iter().map(|(p, _)| *p).collect();
    assert_eq!(names.last(), Some(&"status"), "status goes last");

    let pick = i::Ask {
        form: i::AskForm::Pick as i32,
        question: "Which?".into(),
        choices: vec![
            i::AskChoice {
                id: "a".into(),
                label: "A".into(),
                ..Default::default()
            },
            i::AskChoice {
                id: "b".into(),
                label: "B".into(),
                detail: Some("the second".into()),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let props = prompt_props(&pick, None, 9);
    assert_eq!(
        *prop(&props, "choices"),
        Value::List(vec![Value::Str("a".into()), Value::Str("b".into())])
    );
    assert_eq!(*prop(&props, "client"), Value::Null);
    let Value::List(detail) = prop(&props, "choices_detail") else {
        panic!("{props:?}")
    };
    assert_eq!(detail.len(), 2);
}

#[test]
fn a_text_asks_prompt_node_carries_its_pattern() {
    let text = i::Ask {
        form: i::AskForm::Text as i32,
        question: "Branch?".into(),
        pattern: Some("[a-z]+".into()),
        ..Default::default()
    };
    let props = prompt_props(&text, None, 9);
    assert_eq!(*prop(&props, "pattern"), Value::Str("[a-z]+".into()));
    assert_eq!(*prop(&props, "choices"), Value::List(Vec::new()));
    let plain = i::Ask {
        form: i::AskForm::Text as i32,
        ..Default::default()
    };
    assert_eq!(
        *prop(&prompt_props(&plain, None, 9), "pattern"),
        Value::Null
    );
}

#[test]
fn a_multi_asks_prompt_node_lists_each_id() {
    let multi = i::Ask {
        form: i::AskForm::Multi as i32,
        question: "Which ones?".into(),
        choices: vec![
            i::AskChoice {
                id: "a".into(),
                label: "A".into(),
                group: Some("first".into()),
                ..Default::default()
            },
            i::AskChoice {
                id: "b".into(),
                label: "B".into(),
                keywords: vec!["bee".into()],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let props = prompt_props(&multi, None, 9);
    assert_eq!(
        *prop(&props, "choices"),
        Value::List(vec![Value::Str("a".into()), Value::Str("b".into())])
    );
    assert_eq!(*prop(&props, "form"), Value::I64(i::AskForm::Multi as i64));
    let Value::List(detail) = prop(&props, "choices_detail") else {
        panic!("{props:?}")
    };
    let Value::Bytes(second) = &detail[1] else {
        panic!("{detail:?}")
    };
    assert_eq!(
        i::AskChoice::decode(second.clone()).unwrap().keywords,
        ["bee"]
    );
}

#[test]
fn a_paged_ask_names_its_plugin_and_lists_no_choices() {
    let mut it = i::Intent {
        kind: i::IntentKind::Ask as i32,
        ask: Some(i::Ask {
            form: i::AskForm::Pick as i32,
            question: "Which worktree?".into(),
            source: Some("manager".into()),
            ..Default::default()
        }),
        ..i::Intent::default()
    };
    stamp("git", &mut it, 1).unwrap();
    let ask = it.ask.unwrap();
    assert_eq!(
        ask.source.as_deref(),
        Some("git"),
        "a plugin pages its own asks"
    );
    let props = prompt_props(&ask, None, 9);
    assert_eq!(*prop(&props, "source"), Value::Str("git".into()));
    assert_eq!(*prop(&props, "choices"), Value::List(Vec::new()));
    assert_eq!(*prop(&props, "choices_detail"), Value::List(Vec::new()));

    let plain = i::Ask {
        form: i::AskForm::Pick as i32,
        ..Default::default()
    };
    assert_eq!(*prop(&prompt_props(&plain, None, 9), "source"), Value::Null);
}

#[test]
fn a_mount_drawn_by_one_window_names_it() {
    let mut m = *mount("x").unwrap();
    m.client = "h7://you/laptop/client/c1".into();
    let props = mount_props(m);
    assert_eq!(
        *prop(&props, "client"),
        Value::Addr("h7://you/laptop/client/c1".parse().unwrap())
    );
    let props = mount_props(*mount("x").unwrap());
    assert_eq!(*prop(&props, "client"), Value::Null);
}
