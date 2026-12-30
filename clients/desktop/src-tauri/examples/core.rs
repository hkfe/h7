//! The app's Rust core without its window, for the robot (test/robot): it
//! reads the page's commands from stdin, a JSON line each, and answers on
//! stdout. All that is left out is Tauri and the system's own dialogs, which
//! the robot answers in place of the user.
//!
//! In: `{"call":1,"cmd":"wire_open","args":{..}}`, `{"box":1,"yes":true}`,
//! `{"box":2,"folder":"/a"}`, `{"page":"gone"}`.
//! Out: `{"call":1,"ok":..}` or `{"call":1,"error":..}`,
//! `{"channel":3,"message":..}`, `{"box":1,"title":..,"text":..,"yes":..}`,
//! `{"box":2,"pick":true}`, `{"opened":"https://.."}`.

#![allow(clippy::unwrap_used)]

use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use h7_desktop::dialogs::{Answer, Asker, Dialogs, Question};
use h7_desktop::drafts::Drafts;
use h7_desktop::error::OpenError;
use h7_desktop::folders::Folders;
use h7_desktop::wire;
use h7_desktop::wire::home::Home;
use h7_desktop::wire::relay::{Page, Relay};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::sync::oneshot;

fn say(line: &Value) {
    let mut out = std::io::stdout().lock();
    writeln!(out, "{line}").unwrap();
    out.flush().unwrap();
}

struct WebPage {
    channel: u64,
}

impl WebPage {
    fn say(&self, message: &Value) {
        say(&json!({"channel": self.channel, "message": message}));
    }
}

impl Page for WebPage {
    fn frame(&self, envelope: &[u8]) -> bool {
        self.say(&json!({"type": "frame", "data": STANDARD.encode(envelope)}));
        true
    }

    fn closed(&self, error: Option<String>) {
        self.say(&json!({"type": "closed", "error": error}));
    }
}

enum Open {
    Confirm(oneshot::Sender<Answer>, Instant),
    Pick(oneshot::Sender<Option<PathBuf>>),
}

/// The boxes that wait for the robot.
#[derive(Default)]
struct Boxes(Mutex<(u64, HashMap<u64, Open>)>);

impl Boxes {
    fn put(&self, open: Open) -> u64 {
        let mut boxes = self.0.lock().unwrap();
        boxes.0 += 1;
        let id = boxes.0;
        boxes.1.insert(id, open);
        id
    }

    fn answer(&self, line: &Value) {
        let open = (line["box"].as_u64()).and_then(|id| self.0.lock().unwrap().1.remove(&id));
        match open {
            Some(Open::Confirm(tell, shown)) => {
                let _ = tell.send(match line["yes"] == true {
                    true => Answer::Yes(shown.elapsed()),
                    false => Answer::No,
                });
            }
            Some(Open::Pick(tell)) => {
                let _ = tell.send(line["folder"].as_str().map(PathBuf::from));
            }
            None => {}
        }
    }
}

struct Robot(Arc<Boxes>);

impl Dialogs for Robot {
    fn confirm(&self, question: Question) -> oneshot::Receiver<Answer> {
        let (tell, told) = oneshot::channel();
        let id = self.0.put(Open::Confirm(tell, Instant::now()));
        say(
            &json!({"box": id, "title": question.title, "text": question.text, "yes": question.yes}),
        );
        told
    }

    fn pick_folder(&self) -> oneshot::Receiver<Option<PathBuf>> {
        let (tell, told) = oneshot::channel();
        let id = self.0.put(Open::Pick(tell));
        say(&json!({"box": id, "pick": true}));
        told
    }

    fn open_link(&self, url: &str) -> Result<(), String> {
        say(&json!({"opened": url}));
        Ok(())
    }
}

fn reply<T: Serialize>(call: &Value, result: Result<T, OpenError>) {
    say(&match result {
        Ok(ok) => json!({"call": call, "ok": ok}),
        Err(error) => json!({"call": call, "error": error}),
    });
}

/// What the commands share, as `app.rs` manages it.
struct Core {
    relay: Arc<Relay>,
    folders: Folders,
    asker: Asker,
    drafts: Drafts,
}

async fn run(core: Arc<Core>, call: Value, cmd: String, args: Value) {
    let text = |name: &str| args[name].as_str().unwrap_or_default().to_owned();
    let failed = |e: std::io::Error| OpenError::failed(e.to_string());
    match cmd.as_str() {
        "app_info" => reply(&call, Ok(json!({"version": "robot", "smoke": false}))),
        "wire_open" => {
            // What `Channel` is as JSON: `__CHANNEL__:3`.
            let channel = text("onMessage");
            let channel = channel.rsplit(':').next().and_then(|id| id.parse().ok());
            let page = WebPage {
                channel: channel.unwrap(),
            };
            reply(
                &call,
                wire::open(&core.relay, args["start"] == true, page).await,
            );
        }
        "pick_folder" => reply(&call, core.folders.pick().await.map_err(OpenError::failed)),
        "list_files" => {
            let files = core.folders.files(text("folder")).await;
            reply(&call, files.map_err(OpenError::failed));
        }
        "open_link" => {
            let opened = core.asker.dialogs().open_link(&text("url"));
            reply(&call, opened.map_err(OpenError::failed));
        }
        "drafts_load" => reply(&call, core.drafts.load().map_err(failed)),
        "drafts_keep" => {
            let kept = core.drafts.keep(&text("name"), args["text"].as_str());
            reply(&call, kept.map_err(failed));
        }
        "zoom" => reply(&call, Ok(())),
        // Not the name of whoever runs the robot.
        "account_name" => reply(&call, Ok("")),
        other => reply::<()>(&call, Err(OpenError::failed(format!("no command {other}")))),
    }
}

#[tokio::main]
async fn main() {
    let boxes = Arc::new(Boxes::default());
    let asker = Asker::new(Arc::new(Robot(boxes.clone())));
    let core = Arc::new(Core {
        relay: Arc::new(Relay::new(asker.clone())),
        folders: Folders::new(asker.clone()),
        asker,
        drafts: Drafts::new(Home::find().path),
    });
    let (lines, mut read) = tokio::sync::mpsc::unbounded_channel();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let _ = lines.send(serde_json::from_str::<Value>(&line).unwrap());
        }
    });
    while let Some(mut line) = read.recv().await {
        if line["page"] == "gone" {
            core.relay.close_all();
        } else if line.get("box").is_some() {
            boxes.answer(&line);
        } else {
            let (call, args) = (line["call"].take(), line["args"].take());
            let link = u32::try_from(args["link"].as_u64().unwrap_or(0)).unwrap();
            let bytes = |name: &str| STANDARD.decode(args[name].as_str().unwrap_or_default());
            // In the order they came, as Tauri runs a command that is not async.
            match line["cmd"].as_str().unwrap() {
                "wire_send" => {
                    core.relay.send(link, bytes("data").unwrap_or_default());
                    reply(&call, Ok(()));
                }
                "wire_sign" => {
                    let signed = core.relay.sign(link, &bytes("msg").unwrap_or_default());
                    let signed = signed.map(|signature| STANDARD.encode(signature));
                    reply(&call, signed.map_err(OpenError::failed));
                }
                "wire_close" => {
                    core.relay.close(link);
                    reply(&call, Ok(()));
                }
                cmd => {
                    tokio::spawn(run(core.clone(), call, cmd.into(), args));
                }
            }
        }
    }
    core.relay.close_all();
}
