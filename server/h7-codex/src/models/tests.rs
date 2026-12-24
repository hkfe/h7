use std::io::{BufRead, BufReader, PipeReader, PipeWriter, Write, pipe};

use h7_backend::rpc::{Incoming, Options};
use std::sync::mpsc::Receiver;

use super::*;

const WAIT: Duration = Duration::from_secs(10);

/// The app-server's side of a connection: it reads H7's requests and
/// writes the answers.
fn connect() -> (Peer, Receiver<Incoming>, BufReader<PipeReader>, PipeWriter) {
    let (requests, writer) = pipe().unwrap();
    let (reader, answers) = pipe().unwrap();
    let options = Options {
        omit_version: true,
        ..Options::default()
    };
    let (peer, incoming) = Peer::start(reader, writer, options);
    (peer, incoming, BufReader::new(requests), answers)
}

/// What [`list`] makes of `answers`, sent one for each request, and the
/// cursors it asked with.
fn listed(answers: Vec<Value>) -> (Option<List>, Vec<Value>) {
    let (peer, _incoming, mut requests, mut output) = connect();
    let server = thread::spawn(move || {
        let mut answers = answers.into_iter();
        let mut cursors = Vec::new();
        let mut line = String::new();
        while requests.read_line(&mut line).unwrap() > 0 {
            let request: Value = serde_json::from_str(&line).unwrap();
            line.clear();
            assert_eq!(request["method"], "model/list");
            cursors.push(request["params"]["cursor"].clone());
            let mut answer = answers.next().expect("asked for one page too many");
            answer["id"] = request["id"].clone();
            writeln!(output, "{answer}").unwrap();
        }
        cursors
    });
    let list = list(&peer, WAIT);
    drop(peer);
    (list, server.join().unwrap())
}

fn page(ids: &[&str], next: Value) -> Value {
    let data: Vec<Value> = ids.iter().map(|id| json!({"model": id})).collect();
    json!({"result": {"data": data, "nextCursor": next}})
}

#[test]
fn an_entry_keeps_what_a_picker_needs() {
    let entry = json!({
        "id": "preset", "model": "gpt-x", "displayName": "GPT X", "description": "For hard work",
        "supportedReasoningEfforts": [
            {"reasoningEffort": "low", "description": "Fast"},
            {"reasoningEffort": "ultra", "description": "Slow"},
            {"description": "no name"}, "high"
        ],
        "defaultReasoningEffort": "low", "hidden": true, "isDefault": true,
        "inputModalities": ["text"]
    });
    assert_eq!(
        model(&entry),
        Some(ModelInfo {
            id: "gpt-x".into(),
            name: "GPT X".into(),
            description: "For hard work".into(),
            efforts: vec!["low".into(), "ultra".into()],
            default_effort: Some("low".into()),
            images: false,
            hidden: true,
        })
    );
}

#[test]
fn an_entry_with_only_an_id_is_named_by_it_and_takes_images() {
    let expected = ModelInfo {
        id: "gpt-x".into(),
        name: "gpt-x".into(),
        images: true,
        ..ModelInfo::default()
    };
    assert_eq!(model(&json!({"id": "gpt-x"})), Some(expected));
    for entry in [json!({}), json!({"model": "", "id": 7}), json!("gpt-x")] {
        assert_eq!(model(&entry), None);
    }
}

#[test]
fn pages_are_followed_to_the_end() {
    let (list, cursors) = listed(vec![
        json!({"result": {"nextCursor": "more", "data": [
            {"model": "one"}, {"displayName": "no id"}
        ]}}),
        json!({"result": {"data": [
            {"model": "two", "isDefault": true}, {"id": "one-fast", "model": "one"}
        ]}}),
    ]);
    let (models, default_model) = list.unwrap();
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, ["one", "two"]);
    assert_eq!(default_model.as_deref(), Some("two"));
    assert_eq!(cursors, [Value::Null, json!("more")]);
}

#[test]
fn a_list_that_does_not_come_whole_is_none() {
    for answers in [
        vec![json!({"error": {"code": -32601, "message": "unknown method"}})],
        vec![json!({"result": null})],
        vec![json!({"result": {"data": "gpt-x"}})],
        vec![page(&["one"], json!(2))],
        // The second page fails, or leads back to itself.
        vec![
            page(&["one"], json!("a")),
            json!({"error": {"code": -1, "message": "no"}}),
        ],
        vec![
            page(&["one"], json!("a")),
            page(&["two"], json!("b")),
            page(&["three"], json!("a")),
        ],
        // It never ends.
        (0..MAX_PAGES)
            .map(|n| page(&["one"], json!(n.to_string())))
            .collect(),
    ] {
        let asked = answers.len();
        let (list, cursors) = listed(answers.clone());
        assert_eq!(list, None, "{answers:?}");
        assert_eq!(cursors.len(), asked);
    }
}

#[test]
fn silence_ends_at_the_limit_and_a_closed_connection_at_once() {
    let (peer, _incoming, _requests, output) = connect();
    assert_eq!(list(&peer, Duration::from_millis(50)), None);

    let start = Instant::now();
    let waiting = thread::spawn(move || list(&peer, WAIT * 6));
    drop(output);
    assert_eq!(waiting.join().unwrap(), None);
    assert!(start.elapsed() < WAIT);
}

#[test]
fn default_is_the_model_codex_marked() {
    let program = Path::new("models-tests/default");
    assert_eq!(resolve("gpt-x", None).as_deref(), Some("gpt-x"));
    assert_eq!(resolve("default", None), None);
    assert_eq!(resolve("default", Some(program)), None);
    let one = model(&json!({"id": "one"})).unwrap();
    live::learn(ID, program, vec![one], Some("one".into()));
    assert_eq!(resolve("default", Some(program)).as_deref(), Some("one"));
}
