//! A chat too long for one line still opens: its transcript comes in
//! parts, and a huge tool result is cut to fit.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::io::Write;

use serde_json::json;
use support::{Server, project_key};

const CHAT: &str = "11111111-1111-1111-1111-111111111111";

#[tokio::test]
async fn a_chat_with_a_huge_tool_result_opens_in_parts() {
    let server = Server::start();
    let dir = server.folder("long", "text.jsonl");
    let project = server.claude_dir().join("projects").join(project_key(&dir));
    fs::create_dir_all(&project).unwrap();
    let mut file = fs::File::create(project.join(format!("{CHAT}.jsonl"))).unwrap();
    let user = json!({"type":"user","message":{"role":"user","content":"read it all"},
                      "cwd":dir,"sessionId":CHAT});
    writeln!(file, "{user}").unwrap();
    // About 21 MiB of answers, more than a line holds.
    for i in 0..24 {
        let text = format!("answer {i} {}", "a".repeat(900 * 1024));
        let reply = json!({"type":"assistant","message":{"role":"assistant",
                           "content":[{"type":"text","text":text}]}});
        writeln!(file, "{reply}").unwrap();
    }
    let call = json!({"type":"assistant","message":{"role":"assistant","content":[
        {"type":"tool_use","id":"t1","name":"Bash","input":{"command":"cat big"}}]}});
    let huge = "z".repeat(20 * 1024 * 1024);
    let result = json!({"type":"user","message":{"role":"user","content":[
        {"type":"tool_result","tool_use_id":"t1","content":huge}]}});
    writeln!(file, "{call}\n{result}").unwrap();
    drop(file);

    let mut a = server.client().await;
    let t0 = std::time::Instant::now();
    let opened = a
        .request(json!({"type":"session.open","chat_id":CHAT,"cwd":dir}))
        .await
        .unwrap();
    eprintln!("H7PROF test open reply {:?}", t0.elapsed());
    assert_eq!(opened["more"], true);
    let mut transcript = Vec::new();
    loop {
        let part = a.next().await.expect("a transcript part");
        if part["type"] != "transcript" {
            continue;
        }
        assert_eq!(part["session_id"], opened["session"]["session_id"]);
        transcript.extend(part["events"].as_array().unwrap().iter().cloned());
        if part["last"] == true {
            eprintln!("H7PROF test last part {:?}", t0.elapsed());
            break;
        }
    }
    transcript.extend(opened["transcript"].as_array().unwrap().iter().cloned());
    assert_eq!(transcript[0]["text"], "read it all");
    let answers: Vec<_> = (transcript.iter())
        .filter(|e| e["kind"] == "text")
        .collect();
    assert_eq!(answers.len(), 24);
    assert!(
        answers[23]["text"]
            .as_str()
            .unwrap()
            .starts_with("answer 23")
    );
    let output = (transcript.iter())
        .find(|e| e["kind"] == "tool_result")
        .unwrap()["output"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(output.starts_with("zzz") && output.ends_with("more bytes cut]"));
    assert!(output.len() < 1024 * 1024);
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        panic!("DIAG end of test");
    }
}
