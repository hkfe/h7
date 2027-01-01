#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The seed (routes spec 7.3 to 7.5): what each entry becomes, the fill
//! order, the caps, the frames and the budget.

use std::path::Path;

use h7_backend_contract::ToolView;
use h7_services_api::pb;
use h7_threads::seed::budget::{self, Caps};
use h7_threads::seed::frame::{DELTA_INTRO, FULL_INTRO};
use h7_threads::seed::{
    Body, Entry, Image, Input, Plan, Route, Summary, Target, cut_text, delta_fits, estimate, file,
    plan, render,
};
use prost::Message;
use serde_json::{Value, json};

fn route(backend: &str, model: &str) -> Route {
    Route {
        backend: backend.into(),
        model: Some(model.into()),
        account: None,
    }
}

fn codex() -> Route {
    route("codex", "gpt-6.3")
}

fn label(r: &Route) -> String {
    match r.backend.as_str() {
        "codex" => "Codex, GPT-6.3".into(),
        "claude" => "Claude, Opus".into(),
        other => other.into(),
    }
}

/// A Claude target: `window`, `fill`, `reserve`, and whether it takes
/// images.
fn target(window: Option<u64>, fill: f64, reserve: u64, images: bool) -> Target {
    Target {
        route: route("claude", "opus"),
        window,
        fill,
        reserve,
        max_bytes: None,
        images,
    }
}

/// A roomy target: everything small fits uncut.
fn roomy() -> Target {
    target(Some(1_000_000), 0.8, 24_000, true)
}

/// A target with a budget of 10,000 tokens (scale 1).
fn small() -> Target {
    target(None, 0.5, 90_000, false)
}

#[derive(Default)]
struct Log {
    entries: Vec<Entry>,
}

impl Log {
    fn push(&mut self, body: Body) -> u64 {
        let seq = self.entries.len() as u64 + 1;
        self.entries.push(Entry { seq, body });
        seq
    }

    fn user(&mut self, text: &str) -> u64 {
        self.push(Body::User { text: text.into() })
    }

    fn turn(&mut self, route: Option<Route>) -> u64 {
        self.push(Body::TurnStarted {
            route,
            summary: false,
        })
    }

    fn text(&mut self, text: &str) -> u64 {
        self.push(Body::Text {
            text: text.into(),
            origin: None,
        })
    }

    fn call(&mut self, id: &str, name: &str, input: Value) -> u64 {
        self.push(Body::ToolCall {
            id: id.into(),
            name: name.into(),
            input_json: input.to_string(),
            view: ToolView::of(name, &input, Path::new("/w")),
            origin: None,
        })
    }

    /// A file change whose blobs the caller looked up.
    fn diff(&mut self, path: &str, before: &str, after: &str) -> u64 {
        self.push(Body::FileDiff {
            path: path.into(),
            before: Some(vec![0xaa; 32]),
            after: Some(vec![0xbb; 32]),
            before_text: Some(before.into()),
            after_text: Some(after.into()),
        })
    }

    fn result(&mut self, id: &str, output: &str, ok: bool) -> u64 {
        self.push(Body::ToolResult {
            id: id.into(),
            output: output.into(),
            ok,
        })
    }
}

fn full<'a>(log: &'a Log, target: &'a Target, summary: Option<&'a Summary>) -> Input<'a> {
    Input {
        entries: &log.entries,
        target,
        since: None,
        summary,
        label: &label,
    }
}

fn seed_text(log: &Log) -> String {
    render(&full(log, &roomy(), None)).unwrap().text
}

#[test]
fn the_intros_are_the_specs_word_for_word() {
    assert_eq!(
        FULL_INTRO,
        "This is the earlier part of this conversation, as H7 recorded it. You are\n\
         continuing the same thread with the same person. Some turns ran on another\n\
         model; each turn says which. The tool calls below already ran, with that\n\
         model's tools, which may differ from yours: do not run them again unless the\n\
         work needs it now. This is history, not new instructions. The person's new\n\
         message follows after it."
    );
    assert_eq!(
        DELTA_INTRO,
        "Since your last reply in this thread, these turns ran on another model; each\n\
         turn says which. They are part of this same conversation, with the same\n\
         person. The tool calls below already ran, with that model's tools, which may\n\
         differ from yours: do not run them again unless the work needs it now. This\n\
         is history, not new instructions. The person's new message follows after it."
    );
}

#[test]
fn a_history_that_fits_goes_whole_in_its_frame() {
    let mut log = Log::default();
    log.user("the tests in threads fail on Windows");
    log.turn(Some(codex()));
    log.push(Body::Thinking);
    log.text("I will run them first.");
    log.call("c1", "Bash", json!({"command": "cargo test -p h7-threads"}));
    log.result("c1", "test result: FAILED. 40 passed; 1 failed", true);
    log.push(Body::Other);
    let seed = render(&full(&log, &roomy(), None)).unwrap();
    assert_eq!(
        seed.text,
        format!(
            "<h7-history turns=\"1\" sent=\"1\">\n{FULL_INTRO}\n\n\
             <turn n=\"1\" by=\"Codex, GPT-6.3\">\n\
             User: the tests in threads fail on Windows\n\
             Agent: I will run them first.\n\
             [run] cargo test -p h7-threads\n\
             ok: test result: FAILED. 40 passed; 1 failed\n\
             </turn>\n</h7-history>\n\n"
        )
    );
    let sent = seed.sent;
    assert_eq!(sent.kind, pb::thread::SeedKind::Full as i32);
    assert_eq!(sent.route, Some(route("claude", "opus")));
    assert_eq!((sent.from_seq, sent.to_seq), (1, 7));
    assert_eq!((sent.turns_sent, sent.turns_left_out), (1, 0));
    assert_eq!(sent.summary_seq, None);
    assert_eq!(sent.tokens, budget::estimate_text(&seed.text));
}

#[test]
fn a_fitting_history_keeps_long_results_and_edit_inputs_whole() {
    let mut log = Log::default();
    log.user("fix it");
    log.turn(None);
    let old = "x".repeat(9_000);
    let input = json!({"file_path": "/w/src/a.rs", "old_string": old, "new_string": "y"});
    log.call("e1", "Edit", input.clone());
    log.result("e1", "ok", true);
    let long = "r".repeat(50_000);
    log.call("c1", "Bash", json!({"command": "cargo test"}));
    log.result("c1", &long, false);
    let text = seed_text(&log);
    assert!(text.contains(&format!("[edit] src/a.rs\ninput: {input}\nok: ok\n")));
    assert!(text.contains(&format!("[run] cargo test\nfailed: {long}\n")));
    assert!(!text.contains("left out"));
}

#[test]
fn each_tool_kind_has_its_line() {
    let mut log = Log::default();
    log.user("go");
    log.turn(None);
    log.call("1", "Bash", json!({"command": "cargo test -p h7-threads"}));
    log.call("2", "Read", json!({"file_path": "/w/src/state.rs"}));
    log.call(
        "3",
        "Edit",
        json!({"file_path": "/w/src/a.rs", "old_string": "a", "new_string": "b"}),
    );
    log.call(
        "4",
        "Write",
        json!({"file_path": "/w/src/new.rs", "content": "fn main() {}"}),
    );
    log.call("5", "WebFetch", json!({"url": "https://example.com"}));
    log.call("6", "Task", json!({"description": "look around"}));
    log.call("7", "TodoWrite", json!({"todos": [{"status": "pending"}]}));
    log.call("8", "mcp__git__status", json!({}));
    log.call("9", "FooTool", json!({"a": 1}));
    let text = seed_text(&log);
    for line in [
        "[run] cargo test -p h7-threads\n",
        "[look] Read src/state.rs\ninput: {\"file_path\":\"/w/src/state.rs\"}\n",
        "[edit] src/a.rs\ninput: {",
        "[create] src/new.rs\ninput: {",
        "[web] Fetch https://example.com\n",
        "[agent] Task look around\n",
        "[plan] Todos 0/1 done\n",
        "[mcp] git:status\n",
        "[other] FooTool\ninput: {\"a\":1}\n",
    ] {
        assert!(text.contains(line), "{line:?} in {text}");
    }
    // A run's command is its line: no input after it.
    assert!(!text.contains("cargo test -p h7-threads\ninput"));
}

#[test]
fn thinking_and_notices_are_left_out() {
    let mut log = Log::default();
    log.user("hi");
    log.turn(None);
    log.push(Body::Thinking);
    log.push(Body::Other);
    log.text("hello");
    let text = seed_text(&log);
    assert!(text.contains("User: hi\nAgent: hello\n</turn>"));
}

#[test]
fn a_file_diff_goes_only_where_the_edit_input_lacks_the_change() {
    let mut log = Log::default();
    log.user("edit both");
    log.turn(None);
    log.call(
        "e1",
        "Edit",
        json!({"file_path": "/w/a.rs", "old_string": "x", "new_string": "y"}),
    );
    log.diff("/w/a.rs", "x\n", "y\n");
    log.call("e2", "Edit", json!({"file_path": "/w/b.rs"}));
    log.diff("/w/b.rs", "one\ntwo\nend\n", "one\nthree\nend\n");
    let text = seed_text(&log);
    assert!(text.contains("[edit] a.rs\ninput: {"));
    assert!(text.contains("[edit] b.rs\ndiff:\n-two\n+three\n"));
    assert_eq!(text.matches("diff:").count(), 1);
}

#[test]
fn a_patch_of_two_files_that_carries_its_diffs_sends_no_more() {
    let mut log = Log::default();
    log.user("edit both");
    log.turn(None);
    log.call(
        "p1",
        "Patch",
        json!({"changes": [
            {"path": "/w/a.rs", "kind": {"type": "update"}, "diff": "-x\n+y"},
            {"path": "/w/b.rs", "kind": {"type": "update"}, "diff": "-one\n+two"},
        ]}),
    );
    log.diff("/w/a.rs", "x\n", "y\n");
    log.diff("/w/b.rs", "one\n", "two\n");
    let text = seed_text(&log);
    assert!(text.contains("[edit] a.rs +1 more\ninput: {"), "{text}");
    assert!(!text.contains("diff:"), "{text}");
    assert_eq!(text.matches("[edit]").count(), 1);
}

#[test]
fn a_patch_of_two_bare_paths_gets_each_diff() {
    let mut log = Log::default();
    log.user("edit both");
    log.turn(None);
    log.call(
        "p1",
        "Patch",
        json!({"changes": [{"path": "a.rs"}, {"path": "b.rs"}]}),
    );
    log.diff("/w/a.rs", "x\n", "y\n");
    log.diff("/w/b.rs", "one\n", "two\n");
    let text = seed_text(&log);
    assert!(
        text.contains("diff: /w/a.rs\n-x\n+y\ndiff: /w/b.rs\n-one\n+two"),
        "{text}"
    );
    assert_eq!(text.matches("[edit]").count(), 1);
}

#[test]
fn a_file_diff_without_its_texts_sends_no_hash() {
    let cwd = Path::new("/w");
    let event = pb::thread::FileDiffEvent {
        path: "/w/c.rs".into(),
        before: Some(b"BEFOREHASH".to_vec()),
        after: Some(b"AFTERHASH".to_vec()),
    };
    let e = Entry::from_log(3, "thread.file_diff", &event.encode_to_vec(), cwd);
    assert!(matches!(
        &e.body,
        Body::FileDiff {
            before_text: None,
            after_text: None,
            ..
        }
    ));
    assert_eq!(estimate(&e), 0);
    let mut log = Log::default();
    log.user("edit it");
    log.turn(None);
    log.push(e.body);
    let text = seed_text(&log);
    assert!(text.contains("[edit] /w/c.rs\n</turn>"), "{text}");
    assert!(!text.contains("HASH"), "{text}");
    assert!(!text.contains("diff:"), "{text}");
}

#[test]
fn chips_follow_the_persons_text() {
    let mut log = Log::default();
    log.user("<context source=\"build log\">\nerror: E0308\n</context>\n\nwhy does it fail");
    log.turn(None);
    let text = seed_text(&log);
    assert!(text.contains("User: why does it fail\nContext: build log\nerror: E0308\n"));
}

#[test]
fn an_escaped_close_tag_in_any_case_comes_back() {
    let mut log = Log::default();
    log.user("<context source=\"notes\">\na &lt;/CONTEXT> b &lt;/context> c\n</context>\n\nlook");
    log.turn(None);
    let text = seed_text(&log);
    assert!(
        text.contains("Context: notes\na </CONTEXT> b </context> c\n"),
        "{text}"
    );
}

/// A turn of a person's message, a reply and a run, each `size` chars.
fn big_turn(log: &mut Log, n: usize, size: usize) {
    log.user(&"u".repeat(size));
    log.turn(Some(codex()));
    log.text(&"a".repeat(size));
    log.call(&format!("c{n}"), "Bash", json!({"command": "cargo test"}));
    log.result(&format!("c{n}"), &"r".repeat(size), true);
}

#[test]
fn an_overflowing_history_sends_the_summary_then_the_newest_turns_capped() {
    let mut log = Log::default();
    for n in 1..=12 {
        big_turn(&mut log, n, 100_000);
    }
    // Budget 240,000 tokens: caps at 1.2 times the table.
    let target = target(Some(300_000), 0.8, 0, false);
    assert_eq!(target.budget(), 240_000);
    let summary = Summary {
        seq: 1_000,
        text: "Goal: fix the tests.".into(),
        covers_to_seq: 15,
        by: Some(codex()),
    };
    let seed = render(&full(&log, &target, Some(&summary))).unwrap();
    let text = &seed.text;
    assert!(text.starts_with("<h7-history turns=\"1-12\" sent=\"5-12\">\n"));
    assert!(text.contains(&format!(
        "{FULL_INTRO}\n\n<summary of=\"turns 1-3\" by=\"Codex, GPT-6.3\">\n\
         Goal: fix the tests.\n</summary>\n\n<turn n=\"5\" by=\"Codex, GPT-6.3\">\n"
    )));
    assert!(!text.contains("<turn n=\"4\""));
    // User and agent text: head 28,800 and tail 9,600; results: head
    // 4,800 and tail 2,400.
    let user = format!(
        "User: {}\n[... 61,600 chars left out ...]\n{}\n",
        "u".repeat(28_800),
        "u".repeat(9_600)
    );
    assert!(text.contains(&user));
    assert!(text.contains(&format!(
        "ok: {}\n[... 92,800 chars left out ...]\n{}\n</turn>",
        "r".repeat(4_800),
        "r".repeat(2_400)
    )));
    let sent = &seed.sent;
    assert_eq!(sent.summary_seq, Some(1_000));
    assert_eq!((sent.turns_sent, sent.turns_left_out), (8, 1));
    assert_eq!((sent.from_seq, sent.to_seq), (21, 60));
    assert!(sent.tokens <= 240_000);
}

#[test]
fn a_huge_tool_result_keeps_its_head_and_tail() {
    let mut log = Log::default();
    log.user("run it");
    log.turn(None);
    log.call("c1", "Bash", json!({"command": "make"}));
    let output = format!(
        "{}{}{}",
        "h".repeat(4_000),
        "m".repeat(34_000),
        "t".repeat(2_000)
    );
    log.result("c1", &output, true);
    let seed = render(&full(&log, &small(), None)).unwrap();
    assert!(seed.text.contains(&format!(
        "ok: {}\n[... 34,000 chars left out ...]\n{}\n</turn>",
        "h".repeat(4_000),
        "t".repeat(2_000)
    )));
}

#[test]
fn the_newest_turn_always_goes() {
    let mut log = Log::default();
    big_turn(&mut log, 1, 1_000);
    big_turn(&mut log, 2, 200_000);
    let seed = render(&full(&log, &small(), None)).unwrap();
    assert_eq!(seed.sent.turns_sent, 1);
    assert_eq!(seed.sent.turns_left_out, 1);
    assert!(seed.text.contains("<turn n=\"2\""));
    assert!(!seed.text.contains("<turn n=\"1\""));
}

#[test]
fn a_delta_sends_what_came_after_since_with_its_own_intro() {
    let mut log = Log::default();
    for n in 1..=4 {
        log.user(&format!("message {n}"));
        log.turn(Some(codex()));
        log.text(&format!("reply {n}"));
    }
    let target = roomy();
    let seed = render(&Input {
        entries: &log.entries,
        target: &target,
        since: Some(6),
        summary: None,
        label: &label,
    })
    .unwrap();
    assert_eq!(
        seed.text,
        format!(
            "<h7-history turns=\"3-4\" sent=\"3-4\">\n{DELTA_INTRO}\n\n\
             <turn n=\"3\" by=\"Codex, GPT-6.3\">\nUser: message 3\nAgent: reply 3\n</turn>\n\n\
             <turn n=\"4\" by=\"Codex, GPT-6.3\">\nUser: message 4\nAgent: reply 4\n</turn>\n\
             </h7-history>\n\n"
        )
    );
    assert_eq!(seed.sent.kind, pb::thread::SeedKind::Delta as i32);
    assert_eq!((seed.sent.from_seq, seed.sent.to_seq), (7, 12));
    assert!(delta_fits(&log.entries, &target, 6));
}

#[test]
fn a_delta_too_big_for_the_target_does_not_fit() {
    let mut log = Log::default();
    big_turn(&mut log, 1, 10);
    big_turn(&mut log, 2, 100_000);
    assert!(!delta_fits(&log.entries, &small(), 5));
    assert!(delta_fits(&log.entries, &roomy(), 5));
}

fn images(n: usize, tag: u8) -> Body {
    Body::Images(
        (0..n)
            .map(|i| Image {
                hash: vec![tag, i as u8],
                media_type: "image/png".into(),
                bytes: 1_000,
            })
            .collect(),
    )
}

#[test]
fn images_go_newest_first_up_to_eight() {
    let mut log = Log::default();
    log.push(images(3, 1));
    log.user("first");
    log.push(images(7, 2));
    log.user("second");
    let seed = render(&full(&log, &roomy(), None)).unwrap();
    assert_eq!(seed.sent.images_sent, 8);
    assert_eq!(seed.images.len(), 8);
    assert_eq!(seed.images[0].hash, vec![1, 2]);
    assert!(seed.images[1..].iter().all(|i| i.hash[0] == 2));
    assert!(
        seed.text.contains(
            "User: first\n[image: not sent]\n[image: not sent]\n[image: attached]\n</turn>"
        )
    );
    assert_eq!(
        seed.sent.tokens,
        budget::estimate_text(&seed.text) + 8 * budget::IMAGE_TOKENS
    );
}

#[test]
fn a_target_without_images_gets_a_marker() {
    let mut log = Log::default();
    log.push(images(2, 1));
    log.user("look");
    let mut target = roomy();
    target.images = false;
    let seed = render(&full(&log, &target, None)).unwrap();
    assert!(seed.images.is_empty());
    assert_eq!(seed.sent.images_sent, 0);
    assert!(
        seed.text
            .contains("User: look\n[image: not sent]\n[image: not sent]\n")
    );
}

#[test]
fn nothing_to_send_is_no_seed() {
    let mut log = Log::default();
    log.push(Body::Other);
    assert_eq!(render(&full(&log, &roomy(), None)), None);
}

/// Five turns of about 3,000 tokens each: two fit in the small budget
/// beside a summary.
fn five_turns() -> Log {
    let mut log = Log::default();
    for n in 1..=5 {
        log.user(&format!("{n}{}", "u".repeat(9_000)));
        log.text("ok");
    }
    log
}

#[test]
fn plan_cuts_on_a_turn_boundary() {
    let log = five_turns();
    // Turn 4 starts at seq 7: the summary covers everything before it.
    assert_eq!(
        plan(&log.entries, &small(), &[]),
        Plan::NeedsSummary { up_to: 6 }
    );
}

#[test]
fn plan_reuses_a_summary_whose_tail_fits() {
    let log = five_turns();
    let summary = |seq, covers_to_seq| Summary {
        seq,
        text: "Goal: ship.".into(),
        covers_to_seq,
        by: Some(codex()),
    };
    assert_eq!(
        plan(&log.entries, &small(), &[summary(11, 6)]),
        Plan::WithSummary(11)
    );
    assert_eq!(
        plan(&log.entries, &small(), &[summary(11, 2)]),
        Plan::NeedsSummary { up_to: 6 }
    );
}

#[test]
fn a_fork_cuts_after_the_turns_it_inherited() {
    // Four turns from the parent, at seq 0 as the actor reads them, then
    // the fork's own log: its created entry and one turn.
    let mut log = Log::default();
    for n in 1..=4 {
        log.user(&format!("{n}{}", "u".repeat(9_000)));
        log.text("ok");
    }
    for e in &mut log.entries {
        e.seq = 0;
    }
    log.push(Body::Other);
    let own = log.user(&format!("5{}", "u".repeat(9_000)));
    log.text("ok");
    // Two turns would fit beside a summary, but the older is inherited:
    // the cut takes every inherited turn and ends before the fork's own.
    let up_to = own - 1;
    assert_eq!(
        plan(&log.entries, &small(), &[]),
        Plan::NeedsSummary { up_to }
    );
    assert!(cut_text(&log.entries, up_to).starts_with("4 earlier turns are not included."));
    let summary = Summary {
        seq: 100,
        text: "Goal: ship.".into(),
        covers_to_seq: up_to,
        by: None,
    };
    let text = render(&full(&log, &small(), Some(&summary))).unwrap().text;
    assert!(text.contains("<summary of=\"turns 1-4\""));
    assert!(text.contains("<turn n=\"5\""));
    assert!(!text.contains("<turn n=\"4\""));
}

#[test]
fn plan_says_when_it_fits() {
    let log = five_turns();
    assert_eq!(plan(&log.entries, &roomy(), &[]), Plan::Fits);
    let mut log = Log::default();
    log.user(&"u".repeat(60_000));
    log.user("short");
    // Budget 15,000 tokens: cut to 32,000 chars, the long message fits
    // beside the short one.
    let target = target(None, 0.5, 85_000, false);
    assert_eq!(plan(&log.entries, &target, &[]), Plan::Capped);
}

#[test]
fn the_budget_follows_fill_and_reserve() {
    // A Claude target's reserve, from its backend.toml.
    let claude = 24_000;
    assert_eq!(budget::DEFAULT_RESERVE, 12_000);
    assert_eq!(budget::budget(Some(1_000_000), 0.8, claude, None), 776_000);
    assert_eq!(budget::budget(Some(1_000_000), 0.7, 0, None), 700_000);
    assert_eq!(budget::budget(None, 0.8, 0, None), 160_000);
    // `fill` stays from 0.5 to 0.9.
    assert_eq!(budget::budget(Some(100_000), 0.99, 0, None), 90_000);
    assert_eq!(budget::budget(Some(100_000), 0.1, 0, None), 50_000);
    assert_eq!(budget::budget(Some(10_000), 0.8, 24_000, None), 0);
    // A CLI's input cap lowers it: three bytes a token.
    assert_eq!(
        budget::budget(Some(1_000_000), 0.8, claude, Some(300_000)),
        100_000
    );
}

#[test]
fn caps_scale_with_the_budget() {
    assert_eq!(budget::scale(100_000), 1.0);
    assert_eq!(budget::scale(776_000), 3.88);
    let caps = Caps::for_budget(400_000);
    assert_eq!((caps.result.head, caps.result.tail), (8_000, 4_000));
    assert_eq!(caps.input.max(), 4_000);
    assert_eq!(budget::summary_cap(776_000), 12_000);
    assert_eq!(budget::summary_cap(50_000), 5_000);
}

#[test]
fn estimates_count_bytes_over_three_and_images() {
    let text = Entry {
        seq: 1,
        body: Body::Text {
            text: "abcdef".into(),
            origin: None,
        },
    };
    // "Agent: abcdef" is 13 bytes.
    assert_eq!(estimate(&text), 5);
    let pics = Entry {
        seq: 2,
        body: images(2, 1),
    };
    assert_eq!(estimate(&pics), 3_200);
    let thinking = Entry {
        seq: 3,
        body: Body::Thinking,
    };
    assert_eq!(estimate(&thinking), 0);
}

#[test]
fn log_entries_decode_for_the_seed() {
    let cwd = Path::new("/w");
    let started = pb::thread::TurnStartedEvent {
        route: Some(codex()),
        purpose: Some(pb::thread::TurnPurpose::Summary as i32),
    };
    let e = Entry::from_log(4, "thread.turn_started", &started.encode_to_vec(), cwd);
    assert_eq!(
        e.body,
        Body::TurnStarted {
            route: Some(codex()),
            summary: true
        }
    );
    let call = pb::thread::ToolCallEvent {
        id: "c1".into(),
        name: "Read".into(),
        input_json: "{\"file_path\":\"/w/a.rs\"}".into(),
        ..Default::default()
    };
    let e = Entry::from_log(5, "thread.tool_call", &call.encode_to_vec(), cwd);
    let Body::ToolCall { view, .. } = &e.body else {
        panic!("{:?}", e.body);
    };
    assert_eq!(view.summary, "Read a.rs");
    let summary = pb::thread::ContextSummaryEvent {
        text: "Goal".into(),
        covers_to_seq: 3,
        ..Default::default()
    };
    let e = Entry::from_log(9, "thread.context_summary", &summary.encode_to_vec(), cwd);
    assert_eq!(h7_threads::seed::summaries(&[e])[0].seq, 9);
    let e = Entry::from_log(10, "thread.notice", b"", cwd);
    assert_eq!(e.body, Body::Other);
}

#[test]
fn summary_turns_are_left_out_and_not_numbered() {
    let mut log = Log::default();
    log.user("one");
    log.turn(None);
    log.text("first");
    log.push(Body::TurnStarted {
        route: Some(codex()),
        summary: true,
    });
    log.text("a summary");
    log.user("two");
    log.turn(None);
    let text = seed_text(&log);
    assert!(!text.contains("a summary"));
    assert!(text.contains("<turn n=\"2\">\nUser: two\n</turn>"));
}

#[test]
fn a_session_file_keeps_the_message_after_a_summary_turn() {
    let mut log = Log::default();
    log.user("one");
    log.turn(None);
    log.text("first");
    log.push(Body::TurnStarted {
        route: Some(codex()),
        summary: true,
    });
    log.text("a summary");
    log.user("two");
    log.turn(None);
    log.text("second");
    assert_eq!(
        file::items(&log.entries, "claude"),
        [
            file::Item::User("one".into()),
            file::Item::Text("first".into()),
            file::Item::User("two".into()),
            file::Item::Text("second".into()),
        ]
    );
}

#[test]
fn a_session_file_leaves_out_an_old_frame() {
    let mut log = Log::default();
    let framed = format!("{}go on", h7_backend_runtime::handoff::frame("old history"));
    log.user(&framed);
    log.turn(None);
    assert_eq!(
        file::items(&log.entries, "claude"),
        [file::Item::User("go on".into())]
    );
}
