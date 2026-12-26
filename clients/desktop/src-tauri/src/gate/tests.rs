#![allow(clippy::unwrap_used, clippy::panic)]

use std::sync::Arc;

use serde_json::json;

use super::*;

fn gate() -> Gate {
    Gate::new(Arc::default())
}

fn refused(line: &str, reach: Reach) -> (Option<u64>, ErrorCode) {
    match gate().check(line, reach, Instant::now()) {
        Verdict::Refuse { id, code, .. } => (id, code),
        other => panic!("{line}: {other:?}"),
    }
}

fn passed(gate: &Gate, request: &Value) -> Request {
    match gate.check(&request.to_string(), Reach::Page, Instant::now()) {
        Verdict::Pass(request) => request,
        other => panic!("{request}: {other:?}"),
    }
}

#[test]
fn a_line_cannot_hide_a_second_request() {
    // Two messages in one line, and a type given twice.
    let two = "{\"id\":2,\"type\":\"sessions.list\"}\n{\"id\":3,\"type\":\"server.stop\"}\n";
    assert_eq!(refused(two, Reach::Page), (None, ErrorCode::BadRequest));
    let twice = "{\"id\":2,\"type\":\"sessions.list\",\"type\":\"server.stop\"}";
    assert_eq!(refused(twice, Reach::Page), (Some(2), ErrorCode::Forbidden));
    let twice = "{\"id\":2,\"type\":\"server.stop\",\"type\":\"sessions.list\"}";
    match gate().check(twice, Reach::Page, Instant::now()) {
        Verdict::Pass(request) => {
            assert_eq!(request.value, json!({"id":2,"type":"sessions.list"}));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(refused("[]", Reach::Page), (None, ErrorCode::BadRequest));
}

#[test]
fn what_is_never_the_page_s_to_send_stays_so_whatever_is_on() {
    let never = [
        json!({"id":2,"type":"hello","protocol":8,"client":"x","version":"0"}),
        json!({"id":2,"type":"server.stop"}),
        json!({"id":2,"type":"server.update_ready","version":"9.9.9"}),
        json!({"id":2,"type":"debug.tap"}),
        json!({"id":2,"type":"debug.untap"}),
        json!({"id":2,"type":"debug.state"}),
        json!({"id":2,"type":"session.close","session_id":"s"}),
        json!({"id":2,"type":"session.chip_remove","session_id":"s","chip":1}),
        json!({"id":2,"type":"ui.form.reply","ui_id":"u","rev":"1","op":{"kind":"save"}}),
        json!({"id":2,"type":"ui.key","session_id":"s","cwd":"/a","key":"enter"}),
        json!({"id":2,"type":"backends.list"}),
        json!({"id":2,"type":"view.size","window":1,"columns":80,"rows":24}),
        json!({"id":2,"type":"clipboard.reply","req":1,"ok":true}),
    ];
    for request in &never {
        // Refused for what it is, not for how it is written.
        assert!(read(&request.to_string()).is_ok(), "{request}");
        let (gate, now) = everything_open();
        let verdict = gate.check(&request.to_string(), Reach::Later, now);
        assert!(forbidden(&verdict), "{request}: {verdict:?}");
    }
    for request in [json!({"id":2,"type":"no.such"}), json!({"id":2})] {
        let line = request.to_string();
        assert_eq!(
            refused(&line, Reach::Later),
            (Some(2), ErrorCode::Forbidden)
        );
    }
}

#[test]
fn the_page_speaks_of_its_own_window_only() {
    let state = |window: u64| json!({"id":2,"type":"window.state","window":window,"focused":true});
    let says = |gate: &Gate, window: u64| {
        gate.check(&state(window).to_string(), Reach::Page, Instant::now())
    };
    let mut gate = gate();
    // An older server gives the window no number.
    assert!(forbidden(&says(&gate, 0)));
    gate.is_window(Some(7));
    assert_eq!(passed(&gate, &state(7)).value, state(7));
    assert!(forbidden(&says(&gate, 8)));
}

#[test]
fn only_the_ask_on_the_screen_is_said_to_be_seen() {
    let (mut gate, now) = everything_open();
    let seen = |gate: &Gate, session: &str, request: &str| {
        let line = json!({"id":2,"type":"session.seen","session_id":session,"request_id":request});
        gate.check(&line.to_string(), Reach::Page, now)
    };
    assert!(matches!(seen(&gate, "s", "r"), Verdict::Pass(_)));
    for (session, request) in [("s", "q"), ("s", "none"), ("other", "r")] {
        assert!(forbidden(&seen(&gate, session, request)), "{request}");
    }
    let answered = json!({"type":"event","session_id":"s","seq":9,
                          "event":{"kind":"approval_resolved","request_id":"r"}});
    gate.heard(&answered, now);
    assert!(forbidden(&seen(&gate, "s", "r")));
    // The question behind it comes up.
    assert!(matches!(seen(&gate, "s", "q"), Verdict::Pass(_)));
}

#[test]
fn only_known_fields_of_the_right_type_pass() {
    let request = passed(
        &gate(),
        &json!({"id":2,"type":"view.resync","view":"git/branch#w3","more":1}),
    );
    let known = json!({"id":2,"type":"view.resync","view":"git/branch#w3"});
    assert_eq!(request.value, known);
    let wrong = "{\"id\":2,\"type\":\"view.resync\",\"view\":3}";
    assert_eq!(
        refused(wrong, Reach::Page),
        (Some(2), ErrorCode::BadRequest)
    );
}

#[test]
fn an_environment_is_taken_out() {
    let open = json!({"id":2,"type":"session.open","cwd":"/a","env":{"PATH":"/evil"}});
    let (_, message) = read(&open.to_string()).unwrap();
    let written = serde_json::to_value(message).unwrap();
    assert_eq!(written, json!({"id":2,"type":"session.open","cwd":"/a"}));
}

#[test]
fn one_too_large_is_refused_with_its_id_and_a_message_may_be_larger() {
    let line = |kind: &str, n: usize| {
        json!({"id":2,"type":kind,"session_id":"s","text":"x".repeat(n)}).to_string()
    };
    let long = line("sessions.list", MAX_REQUEST);
    assert_eq!(refused(&long, Reach::Page), (Some(2), ErrorCode::TooLarge));
    assert!(read(&line("session.send", MAX_REQUEST)).is_ok());
    let long = line("session.send", MAX_SEND);
    assert_eq!(refused(&long, Reach::Later), (Some(2), ErrorCode::TooLarge));
    // One that waits in the queue is edited whole.
    let edit = |n: usize| {
        json!({"id":2,"type":"session.queue","session_id":"s","item":"q","rev":1,
               "op":{"kind":"edit","text":"x".repeat(n)}})
        .to_string()
    };
    assert!(read(&edit(MAX_REQUEST)).is_ok());
    let long = edit(MAX_SEND);
    assert_eq!(refused(&long, Reach::Later), (Some(2), ErrorCode::TooLarge));
    let broken = "x".repeat(MAX_REQUEST + 1);
    assert_eq!(refused(&broken, Reach::Page), (None, ErrorCode::TooLarge));
}

#[test]
fn an_id_is_free_again_once_its_last_answer_came() {
    let mut gate = gate();
    let ask = json!({"id":2,"type":"sessions.list"});
    let again = |gate: &Gate| {
        matches!(
            gate.check(&ask.to_string(), Reach::Page, Instant::now()),
            Verdict::Pass(_)
        )
    };
    let request = passed(&gate, &ask);
    gate.sent(&request);
    assert!(!again(&gate));
    for (message, free) in [
        (json!({"type":"ok","id":2,"result":{"more":true}}), false),
        (json!({"type":"transcript","id":2,"last":false}), false),
        (json!({"type":"transcript","id":2,"last":true}), true),
    ] {
        gate.heard(&message, Instant::now());
        assert_eq!(again(&gate), free, "{message}");
    }
    gate.sent(&request);
    gate.heard(
        &json!({"type":"error","id":2,"code":"busy"}),
        Instant::now(),
    );
    assert!(again(&gate));
}

fn why_not(line: &str) -> (Option<u64>, ErrorCode, String) {
    let (id, Refusal { code, why }) = read(line).unwrap_err();
    (id, code, why)
}

#[test]
fn a_line_no_value_could_hold_is_still_refused_with_its_id() {
    let deep = |n: usize| {
        let (open, close) = ("[".repeat(n), "]".repeat(n));
        format!("{{\"x\":{open}{close},\"type\":\"view.resync\",\"id\":7}}")
    };
    let (id, code, _) = why_not(&deep(1000));
    assert_eq!((id, code), (Some(7), ErrorCode::BadRequest));
    let (id, code, _) = why_not(&deep(MAX_REQUEST));
    assert_eq!((id, code), (Some(7), ErrorCode::TooLarge));
}

#[test]
fn the_head_is_what_the_whole_line_says() {
    for (line, id, kind) in [
        (
            r#"{"id":1,"id":2,"type":"a","type":"b"}"#,
            Some(2),
            Some("b"),
        ),
        (r#"{"\u0069d":3,"t\u0079pe":"\u0061"}"#, Some(3), Some("a")),
        (r#"{"x":{"id":9,"type":"z"},"id":4}"#, Some(4), None),
        (r#"{"id":5,"type":["session.send"]}"#, Some(5), None),
        (r#"{"id":5,"type":{"a":[1]}}"#, Some(5), None),
        (r#"{"id":5,"id":"5","type":"a"}"#, None, Some("a")),
        (r#"{"id":-1,"type":true}"#, None, None),
        (r#"{"id":1.0,"type":null}"#, None, None),
    ] {
        let head: Head = serde_json::from_str(line).unwrap();
        assert_eq!((head.id, head.kind.as_deref()), (id, kind), "{line}");
        let value: Value = serde_json::from_str(line).unwrap();
        assert_eq!(value["id"].as_u64(), id, "{line}");
        assert_eq!(value["type"].as_str(), kind, "{line}");
    }
}

#[test]
fn only_a_line_that_is_a_message_gets_a_message_s_room() {
    let line = |head: &str| format!("{{{head},\"x\":\"{}\"}}", "x".repeat(MAX_REQUEST));
    for head in [
        r#""id":2,"type":"session.send","type":"view.resync""#,
        r#""id":2,"type":["session.send"]"#,
        r#""id":2,"type":"session.send ""#,
        r#""id":2,"kind":"session.send""#,
    ] {
        let (id, code, _) = why_not(&line(head));
        assert_eq!((id, code), (Some(2), ErrorCode::TooLarge), "{head}");
    }
}

#[test]
fn the_largest_message_the_tui_sends_fits() {
    let text = "x".repeat(12 * 1024 * 1024 - 2);
    let send = json!({"id":2,"type":"session.send","session_id":"s","text":text});
    assert!(read(&send.to_string()).is_ok());
}

#[test]
fn a_refusal_does_not_give_the_line_back() {
    let line = json!({"id":2,"type":"sessions.list"}).to_string();
    let long = "\u{e9}".repeat(MAX_REQUEST / 4);
    let wrong = json!({"id":2,"type":"session.open","cwd":"/a","full":long});
    for line in [wrong.to_string(), format!("{line}{line}")] {
        let (_, code, why) = why_not(&line);
        assert_eq!(code, ErrorCode::BadRequest);
        assert!(why.chars().count() < MAX_WHY + 20, "{why}");
    }
}

fn mode(session: &str) -> String {
    json!({"id":9,"type":"session.set_mode","session_id":session,"mode":"auto"}).to_string()
}

#[test]
fn a_yes_is_only_for_what_still_holds_and_was_shown() {
    let mut gate = Gate::new(Arc::default());
    let now = Instant::now();
    gate.waiting.insert(2, Asked::Open);
    let opened = json!({"type":"ok","id":2,"result":{
        "session":{"session_id":"s","cwd":"/a","chat_id":"c"},"transcript":[],"seq":0}});
    gate.heard(&opened, now);
    let Verdict::Confirm { request, question } = gate.check(&mode("s"), Reach::Page, now) else {
        panic!("no question");
    };
    gate.sent(&request);
    assert_eq!(
        gate.confirmed(&request, &question, Reach::Page, now),
        Ok(())
    );

    // It got a title since: the same thread, folder and mode.
    let info = |cwd: &str| {
        json!({"type":"sessions_changed","sessions":[
            {"session_id":"s","cwd":cwd,"title":"Fix the build"}]})
    };
    gate.heard(&info("/a"), now);
    assert_eq!(
        gate.confirmed(&request, &question, Reach::Page, now),
        Ok(())
    );
    gate.heard(&info("/b"), now);
    assert!(
        gate.confirmed(&request, &question, Reach::Page, now)
            .is_err()
    );
    gate.heard(&info("/a"), now);

    let other = Question {
        about: "something else".into(),
        ..question.clone()
    };
    let (code, _) = gate
        .confirmed(&request, &other, Reach::Page, now)
        .unwrap_err();
    assert_eq!(code, ErrorCode::Forbidden);
    // Nor is it for what the page may not send at all.
    let model = json!({"id":4,"type":"session.set_model","session_id":"s","model":"opus"});
    let Verdict::Pass(off) = gate.check(&model.to_string(), Reach::Smoke, now) else {
        panic!("its rule says no");
    };
    assert!(gate.confirmed(&off, &question, Reach::Page, now).is_err());

    // The thread was left meanwhile.
    gate.waiting.insert(3, Asked::Detach("s".into()));
    gate.heard(&json!({"type":"ok","id":3,"result":{}}), now);
    assert!(
        gate.confirmed(&request, &question, Reach::Page, now)
            .is_err()
    );
}

/// Thread `s` open in `/a`, with an approval `r`, a question `q` and a
/// pick `u` whether to trust a folder, and a time when all take an answer.
fn everything_open() -> (Gate, Instant) {
    let mut gate = gate();
    let at = Instant::now();
    gate.waiting.insert(1, Asked::Open);
    let option = |label: &str, about: &str| json!({"label":label,"description":about});
    for message in [
        json!({"type":"ok","id":1,"result":{
        "session":{"session_id":"s","cwd":"/a","chat_id":"c"},"transcript":[
            {"kind":"approval_needed","request_id":"r","tool":"Bash",
             "input":{"command":"ls"},"always":"ls",
             "always_scopes":["session","folder","global"]},
            {"kind":"question","request_id":"q","questions":[
                {"question":"Which?","multi_select":false,"options":[option("Red", "")]}]},
        ]}}),
        json!({"type":"ui","ui_id":"u","piece":{"kind":"pick",
            "title":"Trust /a? Its .h7/env.toml would set the PATH and variables Claude \
                     runs with; until then it is not read.",
            "options":[option("Trust this folder",
                              "load them now and from now on (saved in trusted.json)"),
                       option("Don't load them", "until H7 restarts")]}}),
    ] {
        gate.heard(&message, at);
    }
    (gate, at + crate::dialogs::GUARD)
}

fn forbidden(verdict: &Verdict) -> bool {
    matches!(
        verdict,
        Verdict::Refuse {
            id: Some(2),
            code: ErrorCode::Forbidden,
            ..
        }
    )
}

/// Whether `request` goes on, by itself or once the user says yes; refused
/// it is `forbidden`.
fn goes(gate: &Gate, request: &Value, reach: Reach, now: Instant) -> bool {
    let verdict = gate.check(&request.to_string(), reach, now);
    assert!(
        forbidden(&verdict) || matches!(verdict, Verdict::Pass(_) | Verdict::Confirm { .. }),
        "{request}: {verdict:?}"
    );
    !forbidden(&verdict)
}

// What turns a request on for the page must change this test.
#[test]
fn a_model_is_set_only_by_a_smoke_run() {
    let (gate, now) = everything_open();
    let model = json!({"id":2,"type":"session.set_model","session_id":"s","model":"opus"});
    assert!(goes(&gate, &model, Reach::Smoke, now));
    assert!(!goes(&gate, &model, Reach::Page, now));
}

/// What the page sends to answer, in the exact shapes, and whether the
/// user must say yes in a dialog first.
fn answers() -> Vec<(Value, bool)> {
    let approve = |more: Value| {
        let mut request =
            json!({"id":2,"type":"session.approve","session_id":"s","request_id":"r"});
        for (name, value) in more.as_object().unwrap() {
            request[name] = value.clone();
        }
        request
    };
    let mode = |mode: &str| json!({"id":2,"type":"session.set_mode","session_id":"s","mode":mode});
    let pick = |value: Value| json!({"id":2,"type":"ui.reply","ui_id":"u","value":value});
    vec![
        (approve(json!({"decision":"allow"})), false),
        (
            approve(json!({"decision":"allow","input":{"command":"ls"}})),
            false,
        ),
        (
            approve(json!({"decision":"allow","input":{"command":"ls -l"}})),
            true,
        ),
        (approve(json!({"decision":"always"})), false),
        (approve(json!({"decision":"always","scope":"folder"})), true),
        (approve(json!({"decision":"always","scope":"global"})), true),
        (approve(json!({"decision":"deny"})), false),
        (approve(json!({"decision":"deny","reason":"no"})), false),
        (
            json!({"id":2,"type":"session.answer","session_id":"s","request_id":"q",
                   "answers":{"Which?":"Red"}}),
            false,
        ),
        (mode("default"), false),
        (mode("plan"), false),
        (mode("acceptEdits"), true),
        (mode("auto"), true),
        (pick(json!(0)), true),
        (pick(json!(1)), false),
        (pick(json!(null)), false),
    ]
}

#[test]
fn an_answer_of_the_page_goes_on_unchanged_and_a_lasting_one_asks_first() {
    let (gate, now) = everything_open();
    for (request, asks) in answers() {
        let line = request.to_string();
        let (written, asked) = match gate.check(&line, Reach::Page, now) {
            Verdict::Pass(written) => (written, false),
            Verdict::Confirm { request, .. } => (request, true),
            other => panic!("{request}: {other:?}"),
        };
        assert_eq!(asked, asks, "{request}");
        assert_eq!(written.value, request);
    }
}

#[test]
fn an_answer_is_for_what_is_open_on_this_thread_and_was_read() {
    let (gate, now) = everything_open();
    let early = now.checked_sub(std::time::Duration::from_millis(1));
    let early = early.unwrap();
    let nobody = self::gate();
    for (request, _) in answers() {
        // Another connection was given none of it.
        assert!(!goes(&nobody, &request, Reach::Page, now), "{request}");
        for id in ["session_id", "request_id", "ui_id"] {
            if request.get(id).is_some() {
                let mut other = request.clone();
                other[id] = "other".into();
                assert!(!goes(&gate, &other, Reach::Page, now), "{other}");
            }
        }
        // A mode is no answer: it has no first second.
        let ask = request["type"] != "session.set_mode";
        assert_eq!(goes(&gate, &request, Reach::Page, early), !ask, "{request}");
    }
}

/// What the page writes with, as it sends it (`state/sends.ts`).
fn writing() -> Vec<Value> {
    let op = |op: Value| json!({"id":2,"type":"session.queue","session_id":"s","item":"q","rev":1,"op":op});
    let run = |name: &str, args: &str| json!({"id":2,"type":"command.run","session_id":"s","cwd":"/a","name":name,"args":args});
    vec![
        json!({"id":2,"type":"session.send","session_id":"s","text":"hi","send_id":"w-1"}),
        json!({"id":2,"type":"session.send","session_id":"s","text":"[Image #1]","send_id":"w-2",
               "attachments":[{"kind":"image","media_type":"image/png","data":"aGk="}]}),
        json!({"id":2,"type":"session.send","session_id":"s","text":"hi","send_id":"w-3","steer":true}),
        op(json!({"kind":"edit","text":"new"})),
        op(json!({"kind":"withdraw"})),
        op(json!({"kind":"move","to":0})),
        op(json!({"kind":"send_now"})),
        op(json!({"kind":"get"})),
        json!({"id":2,"type":"session.interrupt","session_id":"s"}),
        run("clear", ""),
        run("rename", "New name"),
        run("model", "opus high"),
    ]
}

#[test]
fn what_the_page_writes_goes_on_as_it_is_and_asks_nothing() {
    let (gate, now) = everything_open();
    for request in writing() {
        match gate.check(&request.to_string(), Reach::Page, now) {
            Verdict::Pass(passed) => assert_eq!(passed.value, request),
            other => panic!("{request}: {other:?}"),
        }
    }
}

/// Thread `s` is in `mode` from now on.
fn set_mode(gate: &mut Gate, mode: &str, now: Instant) {
    set_modes(gate, json!({"mode":mode,"may_bypass":false}), now);
}

/// Thread `s` has `mode`'s fields from now on.
fn set_modes(gate: &mut Gate, mut mode: Value, now: Instant) {
    let thread = json!({"session_id":"s","cwd":"/a","title":"Fix it"});
    for (field, value) in thread.as_object().unwrap() {
        mode[field] = value.clone();
    }
    gate.heard(&json!({"type":"sessions_changed","sessions":[mode]}), now);
}

/// What the page puts to the agent is asked about, and nothing else of it.
fn asks_for_words(gate: &Gate, now: Instant) -> Vec<(Request, Question)> {
    let mut asked = Vec::new();
    for request in writing() {
        let op = request["op"]["kind"].as_str().unwrap_or_default();
        let words = request["type"] == "session.send" || op == "edit" || op == "send_now";
        match gate.check(&request.to_string(), Reach::Page, now) {
            Verdict::Confirm { request, question } if words => asked.push((request, question)),
            Verdict::Pass(_) if !words => {}
            other => panic!("{request}: {other:?}"),
        }
    }
    asked
}

fn asks_nothing(gate: &Gate, now: Instant) -> bool {
    let pass = |request: &Value| goes(gate, request, Reach::Page, now);
    writing().iter().all(pass)
}

#[test]
fn a_thread_without_approvals_takes_the_page_s_words_after_one_yes() {
    let (mut gate, now) = everything_open();
    // However it is written.
    for mode in ["bypassPermissions", "BypassPermissions"] {
        set_mode(&mut gate, mode, now);
        let asked = asks_for_words(&gate, now);
        assert_eq!(asked.len(), 5);
        for (request, question) in &asked {
            assert!(question.text.contains("Fix it") && question.text.contains("/a"));
            assert!(question.clone().readable().is_some(), "{question:?}");
            assert_eq!(question.about, asked[0].1.about);
            assert_eq!(request.value["session_id"], "s");
        }
        // Being asked is no yes, and one for another thread is none here.
        assert_eq!(asks_for_words(&gate, now).len(), 5);
        let (request, question) = &asked[0];
        let other = Question {
            about: "bypass t".into(),
            ..question.clone()
        };
        assert!(gate.confirmed(request, &other, Reach::Page, now).is_err());
        assert_eq!(asks_for_words(&gate, now).len(), 5);

        assert_eq!(gate.confirmed(request, question, Reach::Page, now), Ok(()));
        assert!(asks_nothing(&gate, now));
        // A turn starts and ends: still the same mode.
        set_mode(&mut gate, mode, now);
        assert!(asks_nothing(&gate, now));
        // Out of it nothing asks, and in it again the yes is a new one.
        set_mode(&mut gate, "default", now);
        assert!(asks_nothing(&gate, now));
    }
}

#[test]
fn the_yes_to_a_thread_without_approvals_outlives_the_link_and_not_the_mode() {
    let kept = Arc::<Picked>::default();
    let open = || {
        let mut gate = Gate::new(kept.clone());
        let now = Instant::now();
        gate.waiting.insert(1, Asked::Open);
        gate.heard(
            &json!({"type":"ok","id":1,"result":{"transcript":[],"seq":0,"session":{
                "session_id":"s","cwd":"/a","chat_id":"c","mode":"bypassPermissions"}}}),
            now,
        );
        (gate, now)
    };
    let (gate, now) = open();
    let (request, question) = asks_for_words(&gate, now).remove(0);
    assert_eq!(
        gate.confirmed(&request, &question, Reach::Page, now),
        Ok(())
    );
    let (mut gate, now) = open();
    assert!(asks_nothing(&gate, now));
    set_mode(&mut gate, "plan", now);
    assert_eq!(asks_for_words(&open().0, now).len(), 5);
}

#[test]
fn no_yes_is_kept_for_a_thread_that_has_approvals_by_then() {
    let (mut gate, now) = everything_open();
    set_mode(&mut gate, "bypassPermissions", now);
    let (request, question) = asks_for_words(&gate, now).remove(0);
    // Changed in the terminal while the box was up: it goes, and that is all.
    set_mode(&mut gate, "default", now);
    assert_eq!(
        gate.confirmed(&request, &question, Reach::Page, now),
        Ok(())
    );
    set_mode(&mut gate, "bypassPermissions", now);
    assert_eq!(asks_for_words(&gate, now).len(), 5);
}

#[test]
fn a_thread_that_claude_s_settings_may_start_without_approvals_asks_too() {
    let (mut gate, now) = everything_open();
    let may = json!({"mode":"default","may_bypass":true});
    set_modes(&mut gate, may.clone(), now);
    let (request, question) = asks_for_words(&gate, now).remove(0);
    assert!(question.text.contains("Claude's own settings"));
    assert!(question.text.contains("Fix it"));
    assert!(question.clone().readable().is_some(), "{question:?}");
    assert_eq!(
        gate.confirmed(&request, &question, Reach::Page, now),
        Ok(())
    );
    assert!(asks_nothing(&gate, now));
    // Claude starts, and is in that mode: the yes was for that.
    set_modes(&mut gate, may.clone(), now);
    set_mode(&mut gate, "bypassPermissions", now);
    assert!(asks_nothing(&gate, now));
    // Out of it, and once more not known: asked again.
    set_mode(&mut gate, "acceptEdits", now);
    assert!(asks_nothing(&gate, now));
    set_modes(&mut gate, may.clone(), now);
    assert_eq!(asks_for_words(&gate, now).len(), 5);
    set_mode(&mut gate, "bypassPermissions", now);
    set_modes(&mut gate, may, now);
    assert_eq!(asks_for_words(&gate, now).len(), 5);
}

#[test]
fn a_server_that_cannot_tell_the_mode_is_asked_about_once_for_all_threads() {
    let kept = Arc::<Picked>::default();
    let now = Instant::now();
    let open = |id: &str, fields: Value| {
        let mut gate = Gate::new(kept.clone());
        gate.waiting.insert(1, Asked::Open);
        let mut session = json!({"session_id":id,"cwd":"/a"});
        for (field, value) in fields.as_object().unwrap() {
            session[field] = value.clone();
        }
        let result = json!({"transcript":[],"seq":0,"session":session});
        gate.heard(&json!({"type":"ok","id":1,"result":result}), now);
        gate
    };
    let send = |gate: &Gate, id: &str| {
        let send = json!({"id":2,"type":"session.send","session_id":id,"text":"hi"});
        match gate.check(&send.to_string(), Reach::Page, now) {
            Verdict::Confirm { request, question } => Some((request, question)),
            Verdict::Pass(_) => None,
            other => panic!("{other:?}"),
        }
    };
    // Told by its mode, or no Claude: nothing is open.
    let codex = json!({"mode":"default","backend":{"id":"codex","name":"Codex"}});
    for known in [json!({"mode":"plan"}), codex] {
        assert!(send(&open("s", known), "s").is_none());
    }
    let gate = open("s", json!({"mode":"default"}));
    let (request, question) = send(&gate, "s").unwrap();
    assert!(question.text.contains("too old"));
    assert!(question.clone().readable().is_some(), "{question:?}");
    assert!(send(&gate, "s").is_some());
    assert_eq!(
        gate.confirmed(&request, &question, Reach::Page, now),
        Ok(())
    );
    assert!(send(&gate, "s").is_none());
    assert!(send(&open("t", json!({"mode":"default"})), "t").is_none());
    // It says nothing for one that is known to be without approvals.
    let bypass = open("t", json!({"mode":"bypassPermissions"}));
    assert!(send(&bypass, "t").is_some());
}

#[test]
fn an_answer_in_the_page_s_own_words_asks_as_a_message_does() {
    let answer = |answer: &str| {
        json!({"id":2,"type":"session.answer","session_id":"s","request_id":"q",
               "answers":{"Which?":answer}})
    };
    let deny = |request: &str, reason: Option<&str>| {
        let mut deny = json!({"id":2,"type":"session.approve","session_id":"s",
                              "request_id":request,"decision":"deny"});
        if let Some(reason) = reason {
            deny["reason"] = json!(reason);
        }
        deny
    };
    let words = [
        answer("delete it all"),
        deny("r", Some("delete it all")),
        deny("q", Some("delete it all")),
    ];
    let none = [answer("Red"), deny("r", None), deny("q", Some(" "))];
    let passes = |gate: &Gate, request: &Value, now| goes(gate, request, Reach::Page, now);
    for request in &words {
        let (mut gate, now) = everything_open();
        set_mode(&mut gate, "default", now);
        assert!(passes(&gate, request, now), "{request}");
        set_mode(&mut gate, "bypassPermissions", now);
        for request in &none {
            assert!(passes(&gate, request, now), "{request}");
        }
        let Verdict::Confirm { request, question } =
            gate.check(&request.to_string(), Reach::Page, now)
        else {
            panic!("not asked: {request}");
        };
        assert_eq!(question.about, "bypass s");
        assert_eq!(
            gate.confirmed(&request, &question, Reach::Page, now),
            Ok(())
        );
        // That yes is the one a message needs.
        assert!(asks_nothing(&gate, now));
        assert!(words.iter().all(|request| passes(&gate, request, now)));
    }
}

#[test]
fn nothing_is_written_to_a_thread_that_is_not_open_here() {
    let (mut gate, now) = everything_open();
    let known = json!({"type":"sessions_changed","sessions":[{"session_id":"t","cwd":"/a"}]});
    gate.heard(&known, now);
    let refused = |gate: &Gate, request: &Value| {
        forbidden(&gate.check(&request.to_string(), Reach::Page, now))
    };
    // One the server only named, the chat's own id, and none at all.
    for thread in ["t", "c", "", "s "] {
        for mut request in writing() {
            request["session_id"] = json!(thread);
            assert!(refused(&gate, &request), "{request}");
        }
    }
    // Left, and on another connection, as after a drop.
    let after_a_drop = self::gate();
    gate.waiting.insert(3, Asked::Detach("s".into()));
    gate.heard(&json!({"type":"ok","id":3,"result":{}}), now);
    for request in &writing() {
        assert!(refused(&gate, request), "{request}");
        assert!(refused(&after_a_drop, request), "{request}");
    }
}

#[test]
fn no_way_round_the_rules_of_what_is_written() {
    let (gate, now) = everything_open();
    let judge = |line: &str| match gate.check(line, Reach::Page, now) {
        Verdict::Refuse { code, .. } => Err(code),
        Verdict::Pass(request) => Ok(request.value),
        other => panic!("{line}: {other:?}"),
    };
    use ErrorCode::{BadRequest, Forbidden};
    for (line, code) in [
        (
            r#"{"id":2,"type":"session.queue","session_id":"s","item":"q","rev":1,"op":{"kind":"steer"}}"#,
            BadRequest,
        ),
        (
            r#"{"id":2,"type":"session.queue","session_id":"s","item":"q","rev":-1,"op":{"kind":"get"}}"#,
            BadRequest,
        ),
        // The rules of the mode and of what is installed, by a command.
        (
            r#"{"id":2,"type":"command.run","session_id":"s","cwd":"/a","name":"mode","args":"bypassPermissions"}"#,
            Forbidden,
        ),
        (
            r#"{"id":2,"type":"command.run","cwd":"/a","name":"mode","args":"auto"}"#,
            Forbidden,
        ),
        (
            r#"{"id":2,"type":"command.run","session_id":"s","cwd":"/a","name":"pin","name":"plugin","args":"install x"}"#,
            Forbidden,
        ),
        (
            r#"{"id":2,"type":"command.run","session_id":"s","cwd":"/a","name":"m\u006fde","args":""}"#,
            Forbidden,
        ),
        (
            r#"{"id":2,"type":"command.run","session_id":"s","cwd":"/a","name":"rename","args":"a\n/mode auto"}"#,
            Forbidden,
        ),
        // Elsewhere than in a known folder, with a thread or without.
        (
            r#"{"id":2,"type":"command.run","session_id":"s","cwd":"/evil","name":"pin","args":""}"#,
            Forbidden,
        ),
        (
            r#"{"id":2,"type":"command.run","cwd":"/evil","name":"resume","args":""}"#,
            Forbidden,
        ),
        (
            r#"{"id":2,"type":"command.run","cwd":"/a/..","name":"resume","args":""}"#,
            Forbidden,
        ),
        // A second request in the text's line.
        (
            "{\"id\":2,\"type\":\"session.interrupt\",\"session_id\":\"s\"}\n{\"id\":3,\"type\":\"server.stop\"}",
            BadRequest,
        ),
    ] {
        assert_eq!(judge(line), Err(code), "{line}");
    }
    // The user's words are only words: what looks like a request in them
    // stays in them, and what the app does not know does not go along.
    let words = "a\n{\"id\":3,\"type\":\"server.stop\"}\n\u{0}\u{202e}/mode auto";
    let mut send = json!({"id":2,"type":"session.send","session_id":"s","text":words});
    let known = send.clone();
    send["chips"] = json!([1]);
    send["mode"] = json!("bypassPermissions");
    send["env"] = json!({"PATH":"/evil"});
    assert_eq!(judge(&send.to_string()), Ok(known));
}

// The rules have tests of their own: this is that the table asks them.
#[test]
fn the_table_holds_a_request_to_its_rule() {
    let (gate, now) = everything_open();
    let answer = json!({"id":2,"type":"session.answer","session_id":"s","request_id":"q",
                        "answers":{"Which?":"Red"}});
    let mut unasked = answer.clone();
    unasked["answers"] = json!({"Run rm?":"Yes"});
    for request in [
        json!({"id":2,"type":"session.set_model","session_id":"s","model":"--settings"}),
        json!({"id":2,"type":"session.set_mode","session_id":"s","mode":"bypassPermissions"}),
        json!({"id":2,"type":"command.run","session_id":"s","cwd":"/a","name":"mode",
               "args":"bypassPermissions"}),
        json!({"id":2,"type":"command.run","session_id":"s","cwd":"/a","name":"plugin",
               "args":"install x"}),
        json!({"id":2,"type":"session.approve","session_id":"s","request_id":"r",
               "decision":"allow","input":{"command":"ls","dangerouslyDisableSandbox":true}}),
        json!({"id":2,"type":"session.approve","session_id":"s","request_id":"r",
               "decision":"allow","scope":"global"}),
        json!({"id":2,"type":"session.approve","session_id":"s","request_id":"q",
               "decision":"allow"}),
        json!({"id":2,"type":"ui.reply","ui_id":"u","value":2}),
        unasked,
    ] {
        let verdict = gate.check(&request.to_string(), Reach::Later, now);
        assert!(forbidden(&verdict), "{request}: {verdict:?}");
    }
    let early = now.checked_sub(std::time::Duration::from_millis(1));
    let verdict = gate.check(&answer.to_string(), Reach::Later, early.unwrap());
    assert!(forbidden(&verdict), "{verdict:?}");
}

#[test]
fn a_float_is_answered_only_while_the_server_shows_it_and_only_in_part() {
    let (mut gate, now) = everything_open();
    let view = "models/pick#w3#float";
    let event = |kind: &str, node: Value, value: &str| {
        json!({"id":2,"type":"view.event","view":view,"node":node,"event":kind,
               "value":value,"rev":1})
    };
    let (choose, enter, esc) = (
        event("select", json!([1]), "opus"),
        event("key", json!([]), "enter"),
        event("key", json!([]), "esc"),
    );
    let refused = |gate: &Gate, request: &Value| {
        forbidden(&gate.check(&request.to_string(), Reach::Later, now))
    };
    for request in [&choose, &enter, &esc] {
        assert!(refused(&gate, request), "{request}");
    }
    let tree = json!({"t":"Column","p":{},"c":[{"t":"Text","p":{"text":"model"}},
        {"t":"List","p":{"items":[{"id":"default"},{"id":"opus"}]}}]});
    gate.heard(
        &json!({"type":"view.mount","view":view,"window":3,"rev":1,
                "surface":{"kind":"float","focus":true},"tree":tree}),
        now,
    );
    for request in [&choose, &enter, &esc] {
        assert_eq!(passed(&gate, request).value, *request);
    }
    for request in [
        event("select", json!([1]), "haiku"),
        event("activate", json!([1]), "opus"),
        event("press", json!([1]), "opus"),
        event("key", json!([]), "2"),
    ] {
        assert!(refused(&gate, &request), "{request}");
    }
    let ops = json!([{"op":"set","path":[0],"props":{"text":"permission mode"}}]);
    gate.heard(
        &json!({"type":"view.patch","view":view,"rev":2,"ops":ops}),
        now,
    );
    assert!(refused(&gate, &choose));
    assert!(refused(&gate, &enter));
    passed(&gate, &esc);
}

/// The list of agents, as the backend plugin draws it.
fn agents(ids: &[&str], selected: &str) -> Value {
    let row = |id: &&str| {
        let text = |text: &str| json!({"t":"Text","p":{"text":text}});
        json!({"t":"Row","p":{"gap":1},"c":[text(id), text("takes over this thread")]})
    };
    let items: Vec<Value> = ids.iter().map(|id| json!({"id":id})).collect();
    let rows: Vec<Value> = ids.iter().map(row).collect();
    json!({"t":"Column","p":{},"c":[{"t":"Text","p":{"text":"coding agent"}},
        {"t":"List","p":{"items":items,"selected":selected},"c":rows}]})
}

const AGENTS: &str = "backend/pick#w3#float";

fn agents_mount(tree: &Value) -> Value {
    json!({"type":"view.mount","view":AGENTS,"window":3,"rev":1,"tree":tree,
           "surface":{"kind":"float","focus":true,"keys":["1","2","enter"]}})
}

fn on_agents(id: u64, kind: &str, node: Value, value: &str) -> Value {
    json!({"id":id,"type":"view.event","view":AGENTS,"node":node,"event":kind,
           "value":value,"rev":1})
}

fn backend(id: u64, session: &str) -> Value {
    json!({"id":id,"type":"command.run","session_id":session,"cwd":"/a","name":"backend","args":""})
}

/// Sends `request`, which must pass; its answer comes later.
fn send(gate: &mut Gate, request: &Value) {
    let request = passed(gate, request);
    gate.sent(&request);
}

fn ok(gate: &mut Gate, id: u64, result: Value) {
    let ok = json!({"type":"ok","id":id,"result":result});
    gate.heard(&ok, Instant::now());
}

/// The question Enter asks in the list of agents, if it is not refused.
fn enter(gate: &Gate) -> Option<(Request, Question)> {
    let request = on_agents(90, "key", json!([]), "enter").to_string();
    match gate.check(&request, Reach::Page, Instant::now()) {
        Verdict::Confirm { request, question } => Some((request, question)),
        Verdict::Refuse { code, .. } => {
            assert_eq!(code, ErrorCode::Forbidden);
            None
        }
        Verdict::Pass(request) => panic!("{request:?} asks nothing"),
    }
}

/// `/backend` ran in thread `s`, and its list is open.
fn agents_open() -> Gate {
    let (mut gate, now) = everything_open();
    send(&mut gate, &backend(10, "s"));
    gate.heard(&agents_mount(&agents(&["claude", "codex"], "claude")), now);
    assert!(enter(&gate).is_none(), "it has no answer yet");
    ok(&mut gate, 10, json!({"handled":true}));
    gate
}

#[test]
fn an_agent_is_changed_only_with_a_yes_to_the_one_chosen() {
    let mut gate = agents_open();
    let (_, question) = enter(&gate).unwrap();
    assert!(
        question.text.contains("│ claude takes over"),
        "{question:?}"
    );
    assert!(question.text.contains("│ /a"), "{question:?}");
    assert!(question.readable().is_some());

    // A choice counts once the server took it, and not before it says so.
    send(&mut gate, &on_agents(11, "select", json!([1]), "codex"));
    assert!(enter(&gate).is_none());
    ok(&mut gate, 11, json!({}));
    let (request, question) = enter(&gate).unwrap();
    assert!(question.text.contains("│ codex takes over"), "{question:?}");
    let still = |gate: &Gate| {
        let now = Instant::now();
        gate.confirmed(&request, &question, Reach::Page, now)
            .is_ok()
    };
    assert!(still(&gate));
    // The echo of the choice changes nothing.
    let patch = |rev: u64, tree: Value| {
        json!({"type":"view.patch","view":AGENTS,"rev":rev,
               "ops":[{"op":"replace","path":[],"node":tree}]})
    };
    let list = ["claude", "codex"];
    gate.heard(&patch(2, agents(&list, "codex")), Instant::now());
    assert!(still(&gate));

    // Another choice under the dialog makes the yes void, also on its way.
    send(&mut gate, &on_agents(12, "select", json!([1]), "claude"));
    assert!(!still(&gate));
    ok(&mut gate, 12, json!({"stale":true}));
    assert!(still(&gate));
    send(&mut gate, &on_agents(13, "select", json!([1]), "claude"));
    ok(&mut gate, 13, json!({}));
    assert!(!still(&gate));
    gate.heard(&patch(3, agents(&list, "claude")), Instant::now());
    assert!(!still(&gate));
    // So does one the plugin made, and other words in the row.
    gate.heard(&patch(4, agents(&list, "codex")), Instant::now());
    assert!(still(&gate));
    let mut other = agents(&list, "codex");
    other["c"][1]["c"][1]["c"][1]["p"]["text"] = json!("opens a new, empty thread");
    gate.heard(&patch(5, other), Instant::now());
    assert!(!still(&gate));
}

#[test]
fn a_yes_to_an_agent_is_not_for_a_list_opened_since() {
    let mut gate = agents_open();
    let (request, question) = enter(&gate).unwrap();
    let still = |gate: &Gate| {
        let now = Instant::now();
        gate.confirmed(&request, &question, Reach::Page, now)
            .is_ok()
    };
    let mount = agents_mount(&agents(&["claude", "codex"], "claude"));
    // The same list sent again (`view.resync`) is the same.
    gate.heard(&mount, Instant::now());
    assert!(still(&gate));
    let gone = json!({"type":"view.unmount","view":AGENTS});
    gate.heard(&gone, Instant::now());
    assert!(!still(&gate));
    // One no `/backend` of this window opened is for nobody knows which thread.
    ok(&mut gate, 90, json!({}));
    send(&mut gate, &backend(20, "s"));
    assert!(forbidden_as(&gate, &backend(21, "s"), 21), "two at once");
    gate.heard(&mount, Instant::now());
    ok(&mut gate, 20, json!({"handled":true}));
    assert!(enter(&gate).is_some());
    assert!(!still(&gate));
    // Its plugin failed or was off: the list that is up is an older one.
    for result in [json!({"handled":true}), json!({"handled":false})] {
        send(&mut gate, &backend(22, "s"));
        ok(&mut gate, 22, result);
        assert!(enter(&gate).is_none());
    }
    send(&mut gate, &backend(23, "s"));
    gate.heard(&gone, Instant::now());
    gate.heard(&mount, Instant::now());
    gate.heard(
        &json!({"type":"error","id":23,"code":"busy"}),
        Instant::now(),
    );
    assert!(enter(&gate).is_none());
}

fn forbidden_as(gate: &Gate, request: &Value, id: u64) -> bool {
    matches!(
        gate.check(&request.to_string(), Reach::Page, Instant::now()),
        Verdict::Refuse { id: Some(n), code: ErrorCode::Forbidden, .. } if n == id
    )
}

#[test]
fn a_choice_the_server_took_for_another_list_counts_for_none() {
    let mut gate = agents_open();
    send(&mut gate, &on_agents(11, "select", json!([1]), "codex"));
    let gone = json!({"type":"view.unmount","view":AGENTS});
    gate.heard(&gone, Instant::now());
    send(&mut gate, &backend(12, "s"));
    let mount = agents_mount(&agents(&["claude", "codex"], "claude"));
    gate.heard(&mount, Instant::now());
    ok(&mut gate, 11, json!({}));
    ok(&mut gate, 12, json!({"handled":true}));
    assert!(enter(&gate).is_none());
    // A new choice is known again.
    send(&mut gate, &on_agents(13, "select", json!([1]), "codex"));
    ok(&mut gate, 13, json!({}));
    let (_, question) = enter(&gate).unwrap();
    assert!(question.text.contains("│ codex"));
}

#[test]
fn nothing_else_changes_an_agent() {
    let mut gate = agents_open();
    for request in [
        on_agents(30, "key", json!([]), "2"),
        on_agents(30, "key", json!([1]), "enter"),
        on_agents(30, "activate", json!([1]), "codex"),
        on_agents(30, "select", json!([1]), "gemini"),
        on_agents(30, "select", json!([0]), "codex"),
        on_agents(30, "select", json!([]), "codex"),
    ] {
        assert!(forbidden_as(&gate, &request, 30), "{request}");
    }
    // A row that says more than words, or too much for the dialog.
    let list = ["claude", "codex"];
    let mut picture = agents(&list, "claude");
    picture["c"][1]["c"][0]["c"][1] = json!({"t":"Badge","p":{"text":"x"}});
    let mut long = agents(&list, "claude");
    long["c"][1]["c"][0]["c"][1]["p"]["text"] = json!("x".repeat(400));
    let mut silent = agents(&list, "claude");
    silent["c"][1]["c"] = json!([]);
    for tree in [
        picture,
        long,
        silent,
        agents(&list, "gemini"),
        agents(&["codex", "codex"], "codex"),
    ] {
        gate.heard(&agents_mount(&tree), Instant::now());
        assert!(enter(&gate).is_none(), "{tree}");
    }
    gate.heard(&agents_mount(&agents(&list, "claude")), Instant::now());
    assert!(enter(&gate).is_some());
    // Closed, the server says nothing more of it.
    send(&mut gate, &on_agents(31, "key", json!([]), "esc"));
    ok(&mut gate, 31, json!({}));
    assert!(forbidden_as(
        &gate,
        &on_agents(32, "key", json!([]), "esc"),
        32
    ));
    // The thread was left.
    let mut gate = agents_open();
    gate.waiting.insert(40, Asked::Detach("s".into()));
    ok(&mut gate, 40, json!({}));
    assert!(enter(&gate).is_none());
}

#[test]
fn a_worktree_is_asked_about_in_the_table_too() {
    let (mut gate, now) = everything_open();
    let wt = |args: &str| json!({"id":2,"type":"command.run","session_id":"s","cwd":"/a","name":"wt","args":args});
    passed(&gate, &wt(""));
    let mut nowhere = wt("new a");
    nowhere.as_object_mut().unwrap().remove("session_id");
    assert!(!goes(&gate, &nowhere, Reach::Page, now));
    let check = |gate: &Gate| gate.check(&wt("new a").to_string(), Reach::Page, now);
    let Verdict::Confirm { request, question } = check(&gate) else {
        panic!("no question");
    };
    assert_eq!(
        gate.confirmed(&request, &question, Reach::Page, now),
        Ok(())
    );
    // The thread is in another folder by now.
    let moved = json!({"type":"sessions_changed","sessions":[{"session_id":"s","cwd":"/b"}]});
    gate.heard(&moved, now);
    let said = gate.confirmed(&request, &question, Reach::Page, now);
    assert!(said.is_err());
}

#[test]
fn the_app_s_own_reach_is_the_page_s() {
    assert_eq!(Reach::of(false), Reach::Page);
    assert_eq!(Reach::of(true), Reach::Smoke);
}

#[test]
fn requests_without_an_answer_are_bounded() {
    let mut gate = gate();
    let list = |id: usize| json!({"id":id,"type":"sessions.list"});
    for id in 0..MAX_WAITING {
        let request = passed(&gate, &list(id));
        gate.sent(&request);
    }
    let next = list(MAX_WAITING).to_string();
    match gate.check(&next, Reach::Page, Instant::now()) {
        Verdict::Refuse { id, code, .. } => {
            assert_eq!(id, Some(MAX_WAITING as u64));
            assert_eq!(code, ErrorCode::Overloaded);
        }
        other => panic!("{other:?}"),
    }
    gate.heard(&json!({"type":"ok","id":0,"result":{}}), Instant::now());
    passed(&gate, &list(MAX_WAITING));
}

/// A gate that heard thread `s` open in `/a` and what each command is of.
fn with_commands(picked: &Arc<Picked>) -> Gate {
    let mut gate = Gate::new(picked.clone());
    picked.add("/a".into());
    let open = json!({"id":1,"type":"session.open","cwd":"/a"});
    gate.sent(&passed(&gate, &open));
    let session = json!({"session_id":"s","cwd":"/a","title":"Fix it"});
    let opened = json!({"type":"ok","id":1,"result":{"session":session}});
    gate.heard(&opened, Instant::now());
    let list = json!({"id":2,"type":"commands.list","cwd":"/a"});
    gate.sent(&passed(&gate, &list));
    let of = |name: &str, plugin: &str| json!({"name":name,"description":"","source":"script","detail":format!("{plugin}/src/init.luau"),"runs":true});
    let commands = json!([
        of("note", "notes"),
        of("deploy", "deploy"),
        of("pin", "chats"),
        of("saver", "saver"),
        of("wt", "trees")
    ]);
    let listed = json!({"type":"ok","id":2,"result":{"commands":commands}});
    gate.heard(&listed, Instant::now());
    gate
}

fn runs(name: &str, args: &str) -> Value {
    json!({"id":9,"type":"command.run","session_id":"s","cwd":"/a","name":name,"args":args})
}

fn asks(gate: &Gate, request: &Value) -> (Request, Question) {
    match gate.check(&request.to_string(), Reach::Page, Instant::now()) {
        Verdict::Confirm { request, question } => (request, question),
        other => panic!("{request}: {other:?}"),
    }
}

#[test]
fn a_plugin_of_the_user_s_own_is_used_after_one_yes_to_it() {
    let picked = Arc::new(Picked::default());
    let mut gate = with_commands(&picked);
    let now = Instant::now();
    let mount = |name: &str| {
        json!({"type":"view.mount","view":format!("{name}/list#w3#float"),"window":3,"rev":1,
               "surface":{"kind":"float","focus":true,"keys":["x"]},
               "tree":{"t":"Text","p":{"text":"hello"}}})
    };
    gate.heard(&mount("notes"), now);
    gate.heard(&mount("deploy"), now);
    let press = |name: &str, key: &str| {
        json!({"id":9,"type":"view.event","view":format!("{name}/list#w3#float"),"node":[],
               "event":"key","value":key,"rev":1})
    };
    // Closing needs none, and what it does not take is not asked about.
    passed(&gate, &press("notes", "esc"));
    assert!(forbidden_as(&gate, &press("notes", "y"), 9));

    let (request, question) = asks(&gate, &runs("note", "one\ntwo"));
    assert!(question.text.contains("│ notes"), "{}", question.text);
    assert!(question.text.contains("/note"), "{}", question.text);
    // Without the yes it asks again; the yes is for all that is the plugin's.
    asks(&gate, &press("notes", "x"));
    gate.confirmed(&request, &question, Reach::Page, now)
        .unwrap();
    passed(&gate, &runs("note", "three"));
    passed(&gate, &press("notes", "x"));
    let (_, other) = asks(&gate, &runs("deploy", ""));
    assert_ne!(other.about, question.about);
    asks(&gate, &press("deploy", "x"));
    // It outlives the link.
    passed(&with_commands(&picked), &runs("note", ""));
    asks(&with_commands(&Arc::default()), &runs("note", ""));
}

#[test]
fn a_command_of_a_plugin_is_asked_about_or_refused_by_whose_it_is() {
    let mut gate = with_commands(&Arc::default());
    // H7's own go by the table, and one that is not in it does not pass.
    passed(&gate, &runs("pin", ""));
    for (name, args) in [
        ("saver", ""),
        ("no-such", ""),
        ("mode", "bypassPermissions"),
        ("plugin", "install x"),
        ("note", "a\u{1b}[2J"),
    ] {
        assert!(forbidden_as(&gate, &runs(name, args), 9));
    }
    // One that took over a name of H7's is no longer what the table read.
    let (_, question) = asks(&gate, &runs("wt", ""));
    assert!(question.text.contains("│ trees"), "{}", question.text);
    // In no other thread or folder.
    let mut away = runs("note", "");
    away["session_id"] = json!("other");
    assert!(forbidden_as(&gate, &away, 9));
    // Gone from the list while the dialog was up: the yes is for nothing.
    let (request, question) = asks(&gate, &runs("note", ""));
    let list = json!({"id":3,"type":"commands.list","cwd":"/a"});
    gate.sent(&passed(&gate, &list));
    let none = json!({"type":"ok","id":3,"result":{"commands":[]}});
    gate.heard(&none, Instant::now());
    let still = gate.confirmed(&request, &question, Reach::Page, Instant::now());
    assert!(still.is_err());
}

/// The server asks by itself only on the way to another folder: about the
/// first one the page has it say so, and the answer passes as after a `ui`.
#[test]
fn a_known_folder_is_loaded_and_the_question_that_comes_with_it_answered() {
    let picked = Arc::new(Picked::default());
    let folder = if cfg!(windows) { r"C:\first" } else { "/first" };
    picked.add(folder.into());
    let mut gate = Gate::new(picked);
    let at = Instant::now();
    let load = |cwd: &str| json!({"id":2,"type":"ui.load","cwd":cwd}).to_string();
    let other = if cfg!(windows) { r"C:\other" } else { "/other" };
    assert!(forbidden(&gate.check(&load(other), Reach::Page, at)));
    let title = format!(
        "Trust {folder}? Its .h7/env.toml would set the PATH and variables Claude runs \
         with; until then it is not read."
    );
    let option = |label: &str, about: &str| json!({"label":label,"description":about});
    let pieces = json!([
        {"ui_id":"n","piece":{"kind":"notice","text":"hello","level":"info"}},
        {"ui_id":"u","piece":{"kind":"pick","title":title,"options":[
            option("Trust this folder", "load them now and from now on (saved in trusted.json)"),
            option("Don't load them", "until H7 restarts")]}},
    ]);
    let answer = json!({"type":"ok","id":2,"result":{"pieces":pieces}});
    let reply = json!({"id":3,"type":"ui.reply","ui_id":"u","value":0}).to_string();
    let later = at + crate::dialogs::GUARD;

    // What answers something else asks nothing.
    gate.waiting.insert(2, Asked::Other);
    gate.heard(&answer, at);
    let verdict = gate.check(&reply, Reach::Page, later);
    assert!(matches!(verdict, Verdict::Refuse { .. }), "{verdict:?}");

    let Verdict::Pass(request) = gate.check(&load(folder), Reach::Page, at) else {
        panic!("a known folder is not loaded");
    };
    gate.sent(&request);
    gate.heard(&answer, at);
    let early = gate.check(&reply, Reach::Page, at);
    assert!(matches!(early, Verdict::Refuse { .. }), "{early:?}");
    match gate.check(&reply, Reach::Page, later) {
        Verdict::Confirm { question, .. } => {
            assert!(question.text.contains(folder), "{}", question.text);
        }
        other => panic!("no dialog: {other:?}"),
    }
}
