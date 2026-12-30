#![allow(clippy::unwrap_used, clippy::expect_used)]

//! The parser lists Codex's models itself: it asks for every page and
//! reports the whole list once.

use h7_backend_codex::CodexParser;
use h7_backend_contract::*;
use serde_json::{Value, json};

const PAGES: &str = include_str!("../fixtures/codex-0.178.0/model_list.json");
/// The notification Codex 0.178.0 sends when the account, and so the
/// models it may use, changed.
const CHANGED: &[u8] = b"{\"method\":\"account/updated\",\"params\":{\"authMode\":\"chatgpt\",\"planType\":\"plus\",\"reason\":null}}\n";

fn pages(name: &str) -> Vec<Value> {
    let all: Value = serde_json::from_str(PAGES).unwrap();
    all[name].as_array().unwrap().clone()
}

fn parser() -> Lines<CodexParser> {
    Lines::new(CodexParser::new(Some("t".into()), 0))
}

/// A request line as JSON, checked to be a `model/list` request.
fn listing(line: &str) -> Value {
    let request: Value = serde_json::from_str(line).unwrap();
    assert_eq!(request["method"], "model/list", "{line}");
    request
}

/// Answers `request` with `result`: the events, and the request lines the
/// parser queued.
fn answer(
    parser: &mut Lines<CodexParser>,
    request: &Value,
    result: Value,
) -> (Vec<EventBody>, Vec<String>) {
    let line = format!("{}\n", json!({"id": request["id"], "result": result}));
    let events = bodies(parser.feed(line.as_bytes()));
    (events, parser.take_replies())
}

/// Answers each page of a listing in turn, starting from `first`. Returns
/// the events and the cursor each queued request asked for.
fn run(
    parser: &mut Lines<CodexParser>,
    first: &str,
    pages: Vec<Value>,
) -> (Vec<EventBody>, Vec<Value>) {
    let mut request = listing(first);
    let mut events = Vec::new();
    let mut cursors = Vec::new();
    for page in pages {
        let (more, queued) = answer(parser, &request, page);
        events.extend(more);
        assert!(queued.len() <= 1, "{queued:?}");
        if let Some(next) = queued.first() {
            request = listing(next);
            cursors.push(request["params"]["cursor"].clone());
        }
    }
    (events, cursors)
}

fn offered(events: &[EventBody]) -> Vec<Vec<ProviderModel>> {
    events
        .iter()
        .filter_map(|event| match event {
            EventBody::ModelsOffered { models } => Some(models.clone()),
            _ => None,
        })
        .collect()
}

fn ids(models: &[ProviderModel]) -> Vec<&str> {
    models.iter().map(|m| m.id.as_str()).collect()
}

fn warning_codes(events: &[EventBody]) -> Vec<String> {
    events
        .iter()
        .filter_map(|event| match event {
            EventBody::Notice {
                level: Level::Warn,
                code,
                ..
            } => code.clone(),
            _ => None,
        })
        .collect()
}

#[test]
fn a_listing_reports_the_whole_list_once_or_warns() {
    struct Case {
        name: &'static str,
        pages: &'static str,
        /// The cursors of the requests queued after the first.
        cursors: &'static [&'static str],
        /// The ids of the one list reported; `None`: no list, one warning.
        offered: Option<&'static [&'static str]>,
    }
    let cases = [
        Case {
            name: "one page, a second preset of a model dropped",
            pages: "one_page",
            cursors: &[],
            offered: Some(&["gpt-5.5-codex", "codex-mini", "legacy"]),
        },
        Case {
            name: "two pages, joined; a model repeated on page two dropped",
            pages: "two_pages",
            cursors: &["c1"],
            offered: Some(&["gpt-5.5-codex", "gpt-5.5"]),
        },
        Case {
            name: "a repeated cursor abandons the list",
            pages: "repeated_cursor",
            cursors: &["c1"],
            offered: None,
        },
    ];
    for case in cases {
        let mut parser = parser();
        let first = parser.handler_mut().list_models();
        let (events, cursors) = run(&mut parser, &first, pages(case.pages));
        assert_eq!(cursors, case.cursors, "{}", case.name);
        let lists = offered(&events);
        match case.offered {
            Some(expected) => {
                assert_eq!(lists.len(), 1, "{}: {events:?}", case.name);
                assert_eq!(ids(&lists[0]), expected, "{}", case.name);
                assert!(
                    warning_codes(&events).is_empty(),
                    "{}: {events:?}",
                    case.name
                );
            }
            None => {
                assert!(lists.is_empty(), "{}: {events:?}", case.name);
                assert_eq!(warning_codes(&events).len(), 1, "{}: {events:?}", case.name);
            }
        }
        assert!(parser.take_responses().is_empty(), "{}", case.name);
    }
}

#[test]
fn every_page_request_asks_for_hidden_models_too() {
    let mut parser = parser();
    let first = listing(&parser.handler_mut().list_models());
    assert_eq!(first["params"], json!({"includeHidden": true}));
    let page = pages("two_pages").remove(0);
    let (_, queued) = answer(&mut parser, &first, page);
    let [next] = queued.as_slice() else {
        panic!("one page request: {queued:?}")
    };
    let next = listing(next);
    assert_eq!(
        next["params"],
        json!({"cursor": "c1", "includeHidden": true})
    );
}

#[test]
fn an_entry_maps_to_a_model_with_codexs_own_wording() {
    let mut parser = parser();
    let first = parser.handler_mut().list_models();
    let (events, _) = run(&mut parser, &first, pages("one_page"));
    let models = offered(&events).remove(0);

    let codex = &models[0];
    assert_eq!(
        (codex.label.as_str(), codex.help.as_str()),
        ("GPT-5.5 Codex", "Tuned for coding.")
    );
    assert!(codex.is_default && codex.images && !codex.hidden);
    let [effort] = codex.options.as_slice() else {
        panic!("one effort option: {:?}", codex.options)
    };
    assert_eq!(effort.id, "effort");
    assert_eq!(effort.kind, OptionKind::Choice);
    assert_eq!(effort.default.as_deref(), Some("medium"));
    let choices: Vec<(&str, &str)> = effort
        .choices
        .iter()
        .map(|c| (c.value.as_str(), c.help.as_str()))
        .collect();
    assert_eq!(
        choices,
        [
            ("low", "Fast answers."),
            ("medium", "Balanced."),
            ("high", "Thinks longer.")
        ]
    );

    // `model` names it over `id`; an empty display name falls back to it.
    let mini = &models[1];
    assert_eq!(mini.label, "codex-mini");
    assert!(mini.hidden && !mini.images && !mini.is_default);

    // An older Codex leaves out the input kinds: text and images.
    assert!(models[2].images);
}

#[test]
fn a_model_with_no_listed_efforts_has_no_effort_option() {
    let mut parser = parser();
    let first = parser.handler_mut().list_models();
    let (events, _) = run(&mut parser, &first, pages("one_page"));
    let models = offered(&events).remove(0);
    let legacy = models.iter().find(|m| m.id == "legacy").unwrap();
    assert!(legacy.options.is_empty(), "{:?}", legacy.options);
}

#[test]
fn paging_stops_after_twenty_pages() {
    let mut parser = parser();
    let first = parser.handler_mut().list_models();
    let endless: Vec<Value> = (0..21)
        .map(|n| json!({"data": [{"id": format!("m{n}")}], "nextCursor": format!("c{n}")}))
        .collect();
    let (events, cursors) = run(&mut parser, &first, endless);
    // Twenty pages asked for: the first and nineteen more.
    assert_eq!(cursors.len(), 19);
    assert!(offered(&events).is_empty(), "{events:?}");
    assert_eq!(warning_codes(&events).len(), 1, "{events:?}");
}

#[test]
fn an_account_change_reports_a_second_whole_list() {
    let mut parser = parser();
    let first = parser.handler_mut().list_models();
    run(&mut parser, &first, pages("one_page"));

    assert!(parser.feed(CHANGED).is_empty());
    let queued = parser.take_replies();
    let [again] = queued.as_slice() else {
        panic!("one request: {queued:?}")
    };
    assert_eq!(listing(again)["params"], json!({"includeHidden": true}));
    let (events, _) = run(&mut parser, again, pages("after_change"));
    let lists = offered(&events);
    assert_eq!(lists.len(), 1, "{events:?}");
    assert_eq!(ids(&lists[0]), ["gpt-5.5"]);
}

#[test]
fn a_change_mid_listing_replaces_the_listing_under_way() {
    let mut parser = parser();
    let old = listing(&parser.handler_mut().list_models());
    let two = pages("two_pages");
    let (_, queued) = answer(&mut parser, &old, two[0].clone());
    let old_next = listing(&queued[0]);

    parser.feed(CHANGED);
    let fresh = listing(&parser.take_replies()[0]);
    // The old listing's next page is ignored, not handed over.
    let (events, queued) = answer(&mut parser, &old_next, two[1].clone());
    assert!(
        events.is_empty() && queued.is_empty(),
        "{events:?} {queued:?}"
    );
    assert!(parser.take_responses().is_empty());

    let (events, _) = answer(&mut parser, &fresh, pages("after_change").remove(0));
    assert_eq!(ids(&offered(&events)[0]), ["gpt-5.5"]);
}

#[test]
fn an_error_reply_is_a_coded_warning_and_no_list() {
    let mut parser = parser();
    let request = listing(&parser.handler_mut().list_models());
    let line = format!(
        "{}\n",
        json!({"id": request["id"], "error": {"code": -32600, "message": "restart Codex"}})
    );
    let events = bodies(parser.feed(line.as_bytes()));
    assert!(offered(&events).is_empty(), "{events:?}");
    assert_eq!(warning_codes(&events), [codes::REFUSED]);
    assert!(parser.take_replies().is_empty());
    assert!(parser.take_responses().is_empty());
}

#[test]
fn replies_to_other_requests_are_handed_over_unchanged() {
    let mut parser = parser();
    parser.handler_mut().list_models();
    parser.feed(b"{\"id\":7,\"result\":{\"data\":[],\"nextCursor\":null}}\n");
    let responses = parser.take_responses();
    assert_eq!(responses.len(), 1);
    assert_eq!(responses[0].id, rpc::RpcId::Num(7));
    assert_eq!(
        responses[0].result,
        Ok(json!({"data": [], "nextCursor": null}))
    );
}

/// Each model's window (routes spec 7.3): the one `model/list` gives,
/// else `[seed.windows]`, else the last one Codex reported for that model
/// in a turn's usage. A model with none of them has no window.
#[test]
fn a_model_carries_the_window_its_usage_reported() {
    let mut parser = parser();
    parser.handler_mut().set_windows(
        [("legacy".to_owned(), 64_000), ("listed".to_owned(), 1)]
            .into_iter()
            .collect(),
    );
    parser.handler_mut().set_model("gpt-5.5-codex");
    let usage = json!({"method": "thread/tokenUsage/updated", "params": {
        "threadId": "t", "turnId": "a", "tokenUsage": {
            "last": {"totalTokens": 60}, "total": {"totalTokens": 60},
            "modelContextWindow": 258_400}}});
    parser.feed(format!("{usage}\n").as_bytes());
    let first = parser.handler_mut().list_models();
    let mut page = pages("one_page").remove(0);
    page["data"]
        .as_array_mut()
        .unwrap()
        .push(json!({"model": "listed", "contextWindow": 400_000}));
    let (events, _) = run(&mut parser, &first, vec![page]);
    let models = offered(&events).remove(0);
    let windows: Vec<(&str, Option<u64>)> = models
        .iter()
        .map(|m| (m.id.as_str(), m.context_window))
        .collect();
    assert_eq!(
        windows,
        [
            ("gpt-5.5-codex", Some(258_400)),
            ("codex-mini", None),
            ("legacy", Some(64_000)),
            ("listed", Some(400_000)),
        ]
    );
}

/// The model a thread runs is the one Codex names when the thread starts,
/// so its usage gives that model's window.
#[test]
fn the_started_threads_model_takes_the_reported_window() {
    let mut parser = parser();
    let started = json!({"id": 1, "result": {"thread": {"id": "t"}, "model": "codex-mini"}});
    parser.feed(format!("{started}\n").as_bytes());
    let usage = json!({"method": "thread/tokenUsage/updated", "params": {
        "threadId": "t", "turnId": "a",
        "tokenUsage": {"last": {"totalTokens": 9}, "modelContextWindow": 8192}}});
    parser.feed(format!("{usage}\n").as_bytes());
    let first = parser.handler_mut().list_models();
    let (events, _) = run(&mut parser, &first, pages("one_page"));
    let models = offered(&events).remove(0);
    let mini = models.iter().find(|m| m.id == "codex-mini").unwrap();
    assert_eq!(mini.context_window, Some(8192));
}
