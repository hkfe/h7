//! The hub's part of changing a thread's agent in place: what is kept,
//! named and listed of the thread, end to end over the socket. A testkit
//! build has a command for it (`testkit-swap`, its argument the backend);
//! no other build does.

#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

/// The way in for tests is in no normal build.
#[cfg(not(feature = "testkit"))]
#[tokio::test]
async fn a_normal_build_has_no_test_command() {
    use serde_json::json;
    use support::Server;

    let server = Server::start();
    let dir = server.folder("app", "text.jsonl");
    let mut client = server.client().await;
    let opened = client
        .request(json!({"type":"session.open","cwd":dir}))
        .await
        .unwrap();
    let id = &opened["session"]["session_id"];
    let ran = client
        .request(
            json!({"type":"command.run","cwd":dir,"session_id":id,"name":"testkit-swap",
                        "args":"codex"}),
        )
        .await
        .unwrap();
    assert_eq!(ran["handled"], false);
}

#[cfg(feature = "testkit")]
mod swapped {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{Duration, Instant};

    use serde_json::{Value, json};

    use crate::support::{Client, Server, project_key};

    const FIRST: &str = "fake-claude-chat";
    const CODEX: &str = "fake-codex-thread";

    /// A trusted folder where both agents answer any number of turns, and
    /// Claude's chats have ids of their own.
    fn ready(server: &Server) -> PathBuf {
        let path = server.home.join("config.toml");
        let claude = fs::read_to_string(&path).unwrap();
        let program = claude.trim_start_matches("claude =").trim();
        let codex = format!("{claude}[backends.codex]\nenabled = true\nprogram = {program}\n");
        fs::write(path, codex).unwrap();
        let dir = server.trusted_folder("app", "text.jsonl");
        let script = dir.join("fake-claude.jsonl");
        let turn = fs::read_to_string(&script).unwrap();
        fs::write(&script, format!("{}\n", turn.trim_end()).repeat(5)).unwrap();
        let control = json!({"chat_ids":true}).to_string();
        fs::write(dir.join("fake-claude.control.json"), control).unwrap();
        dir
    }

    /// Claude's own file of chat `id`, which fake-claude does not write.
    fn claude_file(server: &Server, dir: &Path, id: &str) -> PathBuf {
        let project = server.claude_dir().join("projects").join(project_key(dir));
        fs::create_dir_all(&project).unwrap();
        let line = json!({"type":"user","cwd":dir,"sessionId":id,
                          "message":{"role":"user","content":"Claude's title"}});
        let file = project.join(format!("{id}.jsonl"));
        fs::write(&file, format!("{line}\n")).unwrap();
        file
    }

    async fn open(client: &mut Client, dir: &Path) -> String {
        let opened = client
            .request(json!({"type":"session.open","cwd":dir}))
            .await
            .unwrap();
        opened["session"]["session_id"].as_str().unwrap().into()
    }

    async fn turn(client: &mut Client, id: &str, text: &str) {
        client
            .request(json!({"type":"session.send","session_id":id,"text":text}))
            .await
            .unwrap();
        client.events_until("turn_ended").await;
    }

    async fn swap(client: &mut Client, id: &str, to: &str) -> Result<Value, Value> {
        client
            .request(
                json!({"type":"command.run","cwd":"","session_id":id,"name":"testkit-swap",
                            "args":to}),
            )
            .await
    }

    async fn session(client: &mut Client, id: &str) -> Value {
        let all = client
            .request(json!({"type":"sessions.list"}))
            .await
            .unwrap();
        (all["sessions"].as_array().unwrap().iter())
            .find(|s| s["session_id"] == id)
            .unwrap_or_else(|| panic!("no {id} in {all}"))
            .clone()
    }

    async fn on_chat(client: &mut Client, id: &str, chat: &str) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let now = session(client, id).await;
            if now["chat_id"] == chat {
                return now;
            }
            assert!(Instant::now() < deadline, "not on {chat}: {now}");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    async fn chats(client: &mut Client, dir: &Path) -> Vec<Value> {
        let listed = client
            .request(json!({"type":"chats.list","cwd":dir,"scope":"here"}))
            .await
            .unwrap();
        listed["chats"].as_array().unwrap().clone()
    }

    /// What a thread or chat on Codex says of its agent.
    fn codex_tag() -> Value {
        json!({"id":"codex","name":"Codex CLI"})
    }

    /// The one chat listed is `chat`, the thread named `Mine`, on `backend`.
    async fn one_row(client: &mut Client, dir: &Path, chat: &str, backend: Value) {
        let rows = chats(client, dir).await;
        assert_eq!(rows.len(), 1, "{rows:?}");
        let row = &rows[0];
        assert_eq!((&row["id"], &row["title"]), (&json!(chat), &json!("Mine")));
        assert_eq!(row["backend"], backend, "{row}");
    }

    /// The user and agent texts of the thread's transcript.
    async fn said(client: &mut Client, dir: &Path, target: Value) -> (String, Vec<String>) {
        let mut request = json!({"type":"session.open","cwd":dir});
        request
            .as_object_mut()
            .unwrap()
            .extend(target.as_object().unwrap().clone());
        let opened = client.request(request).await.unwrap();
        let texts = (opened["transcript"].as_array().unwrap().iter())
            .filter(|e| e["kind"] == "user" || e["kind"] == "text")
            .map(|e| e["text"].as_str().unwrap().to_string())
            .collect();
        let id = opened["session"]["session_id"].as_str().unwrap().into();
        (id, texts)
    }

    fn log(dir: &Path, agent: &str) -> Vec<Value> {
        (fs::read_to_string(dir.join(format!("fake-{agent}.log"))).unwrap_or_default())
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// The whole texts Codex was sent.
    fn to_codex(dir: &Path) -> Vec<String> {
        (log(dir, "codex").iter())
            .filter(|l| l["method"] == "turn/start")
            .map(|l| l["params"]["input"][0]["text"].as_str().unwrap().into())
            .collect()
    }

    /// The last text Claude was sent, and the chat its process resumed.
    fn to_claude(dir: &Path) -> (String, Option<String>) {
        let log = log(dir, "claude");
        let sent = (log.iter().rev()).find(|l| l["type"] == "user").unwrap();
        let content = &sent["message"]["content"];
        let text = (content.as_str().map(String::from)).unwrap_or_else(|| content.to_string());
        // Not those of a one-off call, such as the one for a title.
        let args = (log.iter().rev().filter_map(Value::as_array))
            .find(|args| args.iter().any(|a| a == "--input-format"))
            .unwrap();
        let resumed = (args.windows(2))
            .find(|w| w[0] == "--resume")
            .map(|w| w[1].as_str().unwrap().into());
        (text, resumed)
    }

    /// The kept record of thread `id`, once `done` holds for it.
    fn kept(server: &Server, file: &str, done: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let text = fs::read_to_string(server.home.join(file)).unwrap_or_default();
            let list: Value = serde_json::from_str(&text).unwrap_or_default();
            let found = (list["threads"].as_array().into_iter().flatten()).find(|t| done(t));
            if let Some(found) = found {
                return found.clone();
            }
            assert!(Instant::now() < deadline, "{file}: {text}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// How many messages (the user's and the agents') the transcript that
    /// `record` names has. A record can say that a turn ended a moment
    /// before its transcript has the turn's last text: a test that kills the
    /// server waits for both.
    fn messages(server: &Server, record: &Value) -> usize {
        let file = record["transcript_file"].as_str().unwrap_or_default();
        let text = fs::read_to_string(server.home.join(file)).unwrap_or_default();
        let events: Value = serde_json::from_str(&text).unwrap_or_default();
        (events.as_array().into_iter().flatten())
            .filter(|e| e["kind"] == "user" || e["kind"] == "text")
            .count()
    }

    /// Names and pins chat `chat`, as `/rename` and `/pin` keep it.
    fn name(server: &Server, chat: &str) {
        let extras = json!({chat: {"name":"Mine","pinned":true}});
        fs::write(server.home.join("chats.json"), extras.to_string()).unwrap();
    }

    #[tokio::test]
    async fn testkit_there_and_back_is_one_thread() {
        let mut server = Server::start();
        let dir = ready(&server);
        claude_file(&server, &dir, FIRST);
        name(&server, FIRST);
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        turn(&mut client, &id, "one").await;
        on_chat(&mut client, &id, FIRST).await;

        swap(&mut client, &id, "codex").await.unwrap();
        let seen = client.events_until("notice").await;
        let notice = seen.last().unwrap()["event"]["text"].as_str().unwrap();
        assert!(notice.contains("Codex"), "{notice}");
        // Pending: still on the chat that works, in a file older versions
        // do not read.
        let now = session(&mut client, &id).await;
        assert_eq!(now["chat_id"], FIRST);
        // The agent is the one that gets the next message.
        assert_eq!(now["backend"], codex_tag());
        one_row(&mut client, &dir, FIRST, codex_tag()).await;
        let record = kept(&server, "backend-threads.json", |t| t["id"] == id.as_str());
        assert_eq!(record["backend"], Value::Null, "{record}");
        assert_eq!(record["swap"]["pending"]["backend"], "codex", "{record}");
        assert!(swap(&mut client, &id, "codex").await.is_err());

        turn(&mut client, &id, "two").await;
        let now = on_chat(&mut client, &id, CODEX).await;
        assert_eq!(now["aliases"], json!([FIRST]));
        assert_eq!(
            (&now["name"], &now["pinned"]),
            (&json!("Mine"), &json!(true))
        );
        let sent = to_codex(&dir);
        assert!(sent[0].starts_with("<h7-handoff>") && sent[0].contains("> one"));
        assert!(sent[0].ends_with("</h7-handoff>\n\ntwo"), "{}", sent[0]);
        assert_eq!(now["backend"], codex_tag());
        one_row(&mut client, &dir, CODEX, codex_tag()).await;

        // Settled: no handoff any more. Back: only what Claude missed.
        turn(&mut client, &id, "three").await;
        assert_eq!(to_codex(&dir)[1], "three");
        swap(&mut client, &id, "claude").await.unwrap();
        assert_eq!(session(&mut client, &id).await["backend"], Value::Null);
        one_row(&mut client, &dir, CODEX, Value::Null).await;
        turn(&mut client, &id, "four").await;
        let now = on_chat(&mut client, &id, FIRST).await;
        assert_eq!(now["aliases"], json!([CODEX]));
        assert_eq!(now["name"], "Mine");
        let (text, resumed) = to_claude(&dir);
        assert_eq!(resumed.as_deref(), Some(FIRST));
        assert!(text.contains("two") && text.contains("three") && text.contains("four"));
        assert!(!text.contains("> one"), "{text}");
        one_row(&mut client, &dir, FIRST, Value::Null).await;

        // H7's own transcript has all of it, also after a restart.
        let all = [
            "one",
            "pong",
            "two",
            "Codex echo: two",
            "three",
            "Codex echo: three",
            "four",
            "pong",
        ];
        kept(&server, "backend-threads.json", |t| {
            t["chat_id"] == FIRST
                && t["swap"]["pending"].is_null()
                && t["interrupted"].is_null()
                && messages(&server, t) == all.len()
        });
        server.restart();
        let mut client = server.client().await;
        let by_old = json!({"chat_id": CODEX});
        assert_eq!(
            said(&mut client, &dir, by_old).await,
            (id.clone(), all.map(String::from).to_vec())
        );
        turn(&mut client, &id, "five").await;
        let (text, resumed) = to_claude(&dir);
        assert!(!text.contains("h7-handoff"), "{text}");
        assert_eq!(resumed.as_deref(), Some(FIRST));
    }

    /// A turn that fails leaves the swap pending, over a restart too: the
    /// next message brings along everything, the failed message included.
    #[tokio::test]
    async fn testkit_a_failed_first_turn_hands_over_again_after_a_restart() {
        let mut server = Server::start();
        let dir = ready(&server);
        claude_file(&server, &dir, FIRST);
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        turn(&mut client, &id, "one").await;
        swap(&mut client, &id, "codex").await.unwrap();
        turn(&mut client, &id, "fail").await;
        assert_eq!(session(&mut client, &id).await["chat_id"], FIRST);
        // Its text is renewed at once: no message overtakes it.
        turn(&mut client, &id, "fail").await;
        let again = &to_codex(&dir)[1];
        assert!(
            again.contains("> one") && again.contains("> fail"),
            "{again}"
        );
        kept(&server, "backend-threads.json", |t| {
            t["interrupted"].is_null()
                && messages(&server, t) == 4
                && (t["aliases"].as_array()).is_some_and(|a| a.contains(&json!(CODEX)))
        });

        server.restart();
        let mut client = server.client().await;
        // The chat that was given up finds the thread.
        let (found, _) = said(&mut client, &dir, json!({"chat_id": CODEX})).await;
        assert_eq!(found, id);
        turn(&mut client, &id, "again").await;
        let last = to_codex(&dir).pop().unwrap();
        assert!(last.contains("> one") && last.contains("> fail"), "{last}");
        assert!(last.ends_with("\n\nagain"), "{last}");
        let started = |m: &str| {
            log(&dir, "codex")
                .iter()
                .filter(|l| l["method"] == m)
                .count()
        };
        assert_eq!((started("thread/start"), started("thread/resume")), (2, 0));
        let now = on_chat(&mut client, &id, "fake-codex-thread-2").await;
        assert_eq!(now["aliases"], json!([CODEX, FIRST]));
    }

    /// The server restarts, and Claude's file of the thread is gone by
    /// then: it is held all the same, and goes on in a new chat.
    #[tokio::test]
    async fn testkit_a_held_thread_whose_claude_chat_is_gone_goes_on() {
        let mut server = Server::start();
        let dir = ready(&server);
        let file = claude_file(&server, &dir, FIRST);
        claude_file(&server, &dir, "another");
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        turn(&mut client, &id, "one").await;
        swap(&mut client, &id, "codex").await.unwrap();
        turn(&mut client, &id, "two").await;
        swap(&mut client, &id, "claude").await.unwrap();
        turn(&mut client, &id, "three").await;
        kept(&server, "backend-threads.json", |t| {
            t["chat_id"] == FIRST
                && t["swap"]["pending"].is_null()
                && t["interrupted"].is_null()
                && messages(&server, t) == 6
        });

        fs::remove_file(file).unwrap();
        server.restart();
        let mut client = server.client().await;
        let (found, texts) = said(&mut client, &dir, json!({"session_id": id})).await;
        assert_eq!((found, texts.len()), (id.clone(), 6), "{texts:?}");
        turn(&mut client, &id, "four").await;
        let (text, resumed) = to_claude(&dir);
        assert_eq!(resumed, None);
        assert!(text.contains("> one") && text.contains("> three"), "{text}");
        on_chat(&mut client, &id, "fake-claude-chat-2").await;
    }

    /// Claude died before it gave the thread a chat, and the first turn on
    /// Codex fails: the thread is kept from then on, awake, asleep and over
    /// a restart, with all that was said.
    #[tokio::test]
    async fn testkit_a_thread_that_never_had_a_chat_is_kept() {
        let mut server = Server::start_with(&[("H7_IDLE_TIMEOUT_MS", "200")]);
        let dir = ready(&server);
        let dies = json!({"truncate_line":1}).to_string();
        fs::write(dir.join("fake-claude.chaos.json"), dies).unwrap();
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        client
            .request(json!({"type":"session.send","session_id":id,"text":"one"}))
            .await
            .unwrap();
        client.events_until("ended").await;
        assert_eq!(session(&mut client, &id).await["chat_id"], Value::Null);

        swap(&mut client, &id, "codex").await.unwrap();
        turn(&mut client, &id, "fail").await;
        on_chat(&mut client, &id, CODEX).await;
        asleep(&mut client, &id).await;
        kept(&server, "backend-threads.json", |t| {
            t["chat_id"] == CODEX && messages(&server, t) == 2
        });
        server.restart();
        let mut client = server.client().await;
        let (found, texts) = said(&mut client, &dir, json!({"session_id": id})).await;
        assert_eq!(found, id);
        assert_eq!(texts[..2], ["one", "fail"], "{texts:?}");
        turn(&mut client, &id, "again").await;
        let last = to_codex(&dir).pop().unwrap();
        assert!(last.contains("> one") && last.contains("> fail"), "{last}");
        on_chat(&mut client, &id, "fake-codex-thread-2").await;
    }

    /// Closed on Claude, whose file is then removed: it is listed with the
    /// thread's title and goes on in a new chat, with the conversation.
    #[tokio::test]
    async fn testkit_a_closed_thread_whose_claude_chat_is_gone_goes_on() {
        let server = Server::start();
        let dir = ready(&server);
        let file = claude_file(&server, &dir, FIRST);
        claude_file(&server, &dir, "another");
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        turn(&mut client, &id, "one").await;
        swap(&mut client, &id, "codex").await.unwrap();
        turn(&mut client, &id, "two").await;
        swap(&mut client, &id, "claude").await.unwrap();
        turn(&mut client, &id, "three").await;
        on_chat(&mut client, &id, FIRST).await;
        // The title Claude's file has now is not the thread's.
        let changed = fs::read_to_string(&file).unwrap();
        fs::write(&file, changed.replace("Claude's title", "Not the thread's")).unwrap();
        client
            .request(json!({"type":"session.close","session_id":id}))
            .await
            .unwrap();
        kept(&server, "closed-threads.json", |t| t["chat_id"] == FIRST);
        let listed = chats(&mut client, &dir).await;
        let rows: Vec<&Value> = listed.iter().filter(|c| c["id"] == FIRST).collect();
        assert_eq!(rows.len(), 1, "{listed:?}");
        assert_ne!(rows[0]["title"], "Not the thread's");

        fs::remove_file(file).unwrap();
        let (id, texts) = said(&mut client, &dir, json!({"chat_id": FIRST})).await;
        assert_eq!(texts[0], "one");
        assert_eq!(texts.len(), 6, "{texts:?}");
        turn(&mut client, &id, "four").await;
        let (text, resumed) = to_claude(&dir);
        assert_eq!(resumed, None);
        assert!(text.contains("one") && text.contains("three"), "{text}");
        let now = on_chat(&mut client, &id, "fake-claude-chat-2").await;
        let aliases = now["aliases"].as_array().unwrap();
        assert!(aliases.contains(&json!(FIRST)) && aliases.contains(&json!(CODEX)));
    }

    /// The server dies once a swap settled, before the record is saved, or
    /// before the name moves: the thread has both after a restart.
    #[tokio::test]
    async fn testkit_a_kill_while_a_swap_settles_keeps_the_name() {
        for (point, chat) in [("hub.settled", FIRST), ("hub.move_chat", CODEX)] {
            let mut server = Server::start_with(&[("H7_CHAOS", &format!("{point}=pause"))]);
            let dir = ready(&server);
            claude_file(&server, &dir, FIRST);
            name(&server, FIRST);
            let mut client = server.client().await;
            let id = open(&mut client, &dir).await;
            turn(&mut client, &id, "one").await;
            swap(&mut client, &id, "codex").await.unwrap();
            kept(&server, "backend-threads.json", |t| t["id"] == id.as_str());
            client
                .request(json!({"type":"session.send","session_id":id,"text":"two"}))
                .await
                .unwrap();
            let reached = server.home.join(format!("chaos.{point}.reached"));
            let deadline = Instant::now() + Duration::from_secs(10);
            while !reached.exists() {
                assert!(Instant::now() < deadline, "{point} was not reached");
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            server.kill();
            server.clear_env();
            server.restart();
            let mut client = server.client().await;
            let now = session(&mut client, &id).await;
            assert_eq!(now["chat_id"], chat, "{point}");
            assert_eq!(
                (&now["name"], &now["pinned"]),
                (&json!("Mine"), &json!(true)),
                "{point}"
            );
            let (found, _) = said(&mut client, &dir, json!({"chat_id": FIRST})).await;
            assert_eq!(found, id, "{point}");
        }
    }

    /// A slash command goes to Claude alone. The swap stays pending, and
    /// what the command did is handed over with the next message.
    #[tokio::test]
    async fn testkit_a_command_first_is_part_of_the_next_handoff() {
        for between in ["mode", "effort", "sleep", "restart"] {
            a_command_then(between).await;
        }
    }

    /// What `between` does to the process before the next message must not
    /// lose what the command did: none of it ends a turn or a process.
    async fn a_command_then(between: &str) {
        let idle = [("H7_IDLE_TIMEOUT_MS", "200")];
        let mut server = Server::start_with(if between == "sleep" { &idle } else { &[] });
        let dir = ready(&server);
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        // A new, empty thread just becomes one on the other agent.
        swap(&mut client, &id, "codex").await.unwrap();
        turn(&mut client, &id, "one").await;
        assert_eq!(to_codex(&dir), ["one"]);
        on_chat(&mut client, &id, CODEX).await;
        swap(&mut client, &id, "claude").await.unwrap();
        turn(&mut client, &id, "/context").await;
        assert!(to_claude(&dir).0.contains("/context"));
        assert!(!to_claude(&dir).0.contains("h7-handoff"));
        // The new chat the command was in is not gone on in when a new
        // process starts.
        let mut chat = "fake-claude-chat-2";
        match between {
            "mode" => {
                client
                    .request(json!({"type":"session.set_mode","session_id":id,"mode":"plan"}))
                    .await
                    .unwrap();
                chat = FIRST;
            }
            "effort" => {
                client
                    .request(
                        json!({"type":"command.run","cwd":dir,"session_id":id,"name":"model",
                               "args":"opus high"}),
                    )
                    .await
                    .unwrap();
                let deadline = Instant::now() + Duration::from_secs(10);
                while session(&mut client, &id).await["effort"] != "high" {
                    assert!(Instant::now() < deadline, "the effort did not change");
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            }
            "sleep" => asleep(&mut client, &id).await,
            _ => {
                kept(&server, "backend-threads.json", |t| {
                    t["interrupted"].is_null()
                        && messages(&server, t) == 4
                        && t["aliases"]
                            .as_array()
                            .is_some_and(|a| a.contains(&json!(FIRST)))
                });
                server.restart();
                client = server.client().await;
            }
        }
        if between == "sleep" || between == "restart" {
            said(&mut client, &dir, json!({"session_id": id})).await;
        }
        turn(&mut client, &id, "two").await;
        let (text, resumed) = to_claude(&dir);
        assert!(
            text.contains("> one") && text.contains("> /context"),
            "{between}: {text}"
        );
        assert_eq!(resumed, None, "{between}");
        on_chat(&mut client, &id, chat).await;
    }

    /// Back on Claude, and asleep: Claude's file is not read for it, as H7
    /// has all of the conversation.
    #[tokio::test]
    async fn testkit_a_thread_that_changed_agent_sleeps_with_its_transcript() {
        let server = Server::start_with(&[("H7_IDLE_TIMEOUT_MS", "200")]);
        let dir = ready(&server);
        claude_file(&server, &dir, FIRST);
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        turn(&mut client, &id, "one").await;
        swap(&mut client, &id, "codex").await.unwrap();
        turn(&mut client, &id, "two").await;
        swap(&mut client, &id, "claude").await.unwrap();
        asleep(&mut client, &id).await;
        let (_, texts) = said(&mut client, &dir, json!({"session_id": id})).await;
        assert_eq!(texts, ["one", "pong", "two", "Codex echo: two"]);
        turn(&mut client, &id, "three").await;
        let (text, resumed) = to_claude(&dir);
        assert!(text.contains("> two") && !text.contains("> one"), "{text}");
        assert_eq!(resumed.as_deref(), Some(FIRST));
        asleep(&mut client, &id).await;
        let (_, texts) = said(&mut client, &dir, json!({"session_id": id})).await;
        assert_eq!(texts.len(), 6, "{texts:?}");
    }

    /// Where the thread changed agent stays on its record: while the swap
    /// back is pending, asleep, closed, reopened, and after a restart.
    #[tokio::test]
    async fn testkit_the_swaps_of_a_thread_stay_on_record() {
        let mut server = Server::start_with(&[("H7_IDLE_TIMEOUT_MS", "200")]);
        let dir = ready(&server);
        claude_file(&server, &dir, FIRST);
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        turn(&mut client, &id, "one").await;
        swap(&mut client, &id, "codex").await.unwrap();
        const HELD: &str = "backend-threads.json";
        let waiting = kept(&server, HELD, |t| t["swap"]["pending"].is_object());
        assert_eq!(waiting["swap"].get("points"), None, "not settled");
        let start = &waiting["swap"]["pending"]["start"];
        assert_eq!(
            (&start["from"], &start["at"]),
            (&json!("claude"), &json!(2))
        );
        turn(&mut client, &id, "two").await;
        let there = json!({"from":"claude","to":"codex","at":2,"time_ms":start["time_ms"]});
        let settled = kept(&server, HELD, |t| t["chat_id"] == CODEX);
        assert_eq!(settled["swap"]["points"], json!([there]));

        // Back, and all that can come before the next message.
        swap(&mut client, &id, "claude").await.unwrap();
        asleep(&mut client, &id).await;
        client
            .request(json!({"type":"session.close","session_id":id}))
            .await
            .unwrap();
        let closed = kept(&server, "closed-threads.json", |t| t["chat_id"] == CODEX);
        assert_eq!(closed["swap"]["points"], json!([there]));
        let (id, _) = said(&mut client, &dir, json!({"chat_id": CODEX})).await;
        client.request(json!({"type":"server.stop"})).await.unwrap();
        server.wait_exit();
        server.restart();
        let mut client = server.client().await;
        said(&mut client, &dir, json!({"session_id": id})).await;
        turn(&mut client, &id, "three").await;
        let back = kept(&server, HELD, |t| {
            t["chat_id"] == FIRST && t["swap"].get("pending").is_none()
        });
        let points = back["swap"]["points"].as_array().unwrap();
        assert_eq!((points.len(), &points[0]), (2, &there));
        let last = &points[1];
        assert_eq!(
            json!([last["from"], last["to"], last["at"]]),
            json!(["codex", "claude", 4])
        );
        assert!(last["time_ms"].as_u64() >= there["time_ms"].as_u64());
    }

    /// Leaves thread `id`, and waits until it sleeps.
    async fn asleep(client: &mut Client, id: &str) {
        client
            .request(json!({"type":"session.detach","session_id":id}))
            .await
            .unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        while session(client, id).await["dormant"] != true {
            assert!(Instant::now() < deadline, "{id} does not sleep");
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    /// Claude's file of the chat is gone: there is nothing to hand over,
    /// and the thread stays as it is, however often it is tried.
    #[tokio::test]
    async fn testkit_a_thread_with_nothing_to_read_is_refused() {
        let server = Server::start_with(&[("H7_IDLE_TIMEOUT_MS", "200")]);
        let dir = ready(&server);
        fs::write(dir.join("fake-claude.no-store"), "").unwrap();
        let mut client = server.client().await;
        let id = open(&mut client, &dir).await;
        turn(&mut client, &id, "one").await;
        asleep(&mut client, &id).await;
        for _ in 0..2 {
            let refused = swap(&mut client, &id, "codex").await.unwrap_err();
            let why = refused["message"].as_str().unwrap();
            assert!(why.contains("cannot be read"), "{refused}");
        }
        // Nor with a window on it, which woke it.
        said(&mut client, &dir, json!({"session_id": id})).await;
        let refused = swap(&mut client, &id, "codex").await.unwrap_err();
        let why = refused["message"].as_str().unwrap();
        assert!(why.contains("cannot be read"), "{refused}");
        assert!(!dir.join("fake-codex.log").exists());
    }

    /// The user chose plan mode, and the agent was changed before the old one
    /// confirmed it (here it never does): the new one is not looser.
    #[tokio::test]
    async fn testkit_a_stricter_mode_not_confirmed_yet_goes_along() {
        for (before, asked) in [("acceptEdits", "plan"), ("plan", "acceptEdits")] {
            let server = Server::start();
            let dir = ready(&server);
            let mut client = server.client().await;
            let id = open(&mut client, &dir).await;
            let mode = |mode: &str| json!({"type":"session.set_mode","session_id":id,"mode":mode});
            client.request(mode(before)).await.unwrap();
            turn(&mut client, &id, "one").await;
            let control = json!({"chat_ids":true,"refuse":"not now"}).to_string();
            fs::write(dir.join("fake-claude.control.json"), control).unwrap();
            client.request(mode(asked)).await.unwrap();
            swap(&mut client, &id, "codex").await.unwrap();
            assert_eq!(
                session(&mut client, &id).await["mode"],
                "plan",
                "asked: {asked}"
            );
        }
    }

    /// The status line names no model of the agent that left, also when it
    /// has nothing else to show: the first turn failed and cost nothing.
    #[tokio::test]
    async fn testkit_the_status_line_forgets_the_old_agents_model() {
        let server = Server::start();
        let dir = ready(&server);
        let control = json!({"chat_ids":true,"limit_turns":1}).to_string();
        fs::write(dir.join("fake-claude.control.json"), control).unwrap();
        let mut client = Client::connect(&server.endpoint).await;
        let window = json!({"kind":"qa","name":"h7-qa","version":"0.5.0",
                            "instance":"0123456789abcdef","caps":["view","ui.keys"],
                            "view":{"components":["Text","Row","Column"],
                                    "surfaces":["segment"]}});
        client.hello_v8(window).await.unwrap();
        let id = open(&mut client, &dir).await;
        client
            .request(json!({"type":"session.send","session_id":id,"text":"one"}))
            .await
            .unwrap();
        let mut tree = None;
        status_line(&mut client, &mut tree, |text| text.contains("fable")).await;
        swap(&mut client, &id, "codex").await.unwrap();
        status_line(&mut client, &mut tree, |text| !text.contains("fable")).await;
    }

    /// Waits until the `status` plugin's segment, as a window keeps it from
    /// its mounts and patches, draws a line that is `right`.
    async fn status_line(
        client: &mut Client,
        tree: &mut Option<h7_protocol::view::Node>,
        right: impl Fn(&str) -> bool,
    ) {
        fn texts(node: &h7_protocol::view::Node, out: &mut String) {
            out.push_str(node.p.get("text").and_then(Value::as_str).unwrap_or(""));
            for child in &node.c {
                texts(child, out);
            }
        }
        let deadline = Instant::now() + Duration::from_secs(10);
        let mut seen = Vec::new();
        loop {
            let mut line = String::new();
            if let Some(tree) = &*tree {
                texts(tree, &mut line);
            }
            if right(&line) {
                return;
            }
            seen.push(line);
            let left = deadline.saturating_duration_since(Instant::now());
            let Some(message) = client.next_within(left).await else {
                panic!("the server closed; the status line drew {seen:?}");
            };
            if !(message["view"].as_str()).is_some_and(|v| v.starts_with("status/status#")) {
                continue;
            }
            match message["type"].as_str() {
                Some("view.mount") => {
                    *tree = Some(serde_json::from_value(message["tree"].clone()).unwrap());
                }
                Some("view.patch") => {
                    for op in message["ops"].as_array().unwrap() {
                        let op = serde_json::from_value(op.clone()).unwrap();
                        h7_protocol::view::apply(tree.as_mut().unwrap(), &op).unwrap();
                    }
                }
                Some("view.unmount") => *tree = None,
                _ => {}
            }
        }
    }
}
