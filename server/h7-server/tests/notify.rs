//! The `notify` permission, and the v2 Notify service, through a real
//! server. The harness sends notes to a file (`H7_NOTIFY_SINK`): a test
//! never shows a real notification.
#![allow(clippy::expect_used, clippy::unwrap_used)]

mod support;

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use support::{Client, Server};

/// Only the test's plugin.
const QUIET: &str = "[plugins]\ndisabled = [\"motion\", \"themes\", \"status\", \"agents\", \"thinking\", \"git\", \"chats\", \"models\", \"working\", \"saver\", \"autotitle\", \"approvals\", \"fork\", \"notifications\", \"discord\"]\n";

const NOTER: &str = r#"--! permissions: notify
h7.command("note", "Note", function(args, ctx)
  local ok, err = h7.os.notify({ title = args, body = "the body", tag = "h7-test" })
  ctx.notify(if ok then "ok" else ("error: " .. err.message))
end)"#;

fn notes(path: &Path) -> Vec<Value> {
    (fs::read_to_string(path).unwrap_or_default().lines())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

/// Runs `/note <title>` until the server has loaded the script (it may
/// have looked before the test wrote it).
async fn note(client: &mut support::Client, dir: &Path, title: &str) {
    let start = Instant::now();
    loop {
        let run = json!({"type":"command.run","cwd":dir,"name":"note","args":title});
        if client.request(run).await.unwrap()["handled"] == true {
            return;
        }
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "the script never loaded"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

async fn until(what: &str, done: impl Fn() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(
            start.elapsed() < Duration::from_secs(10),
            "timed out: {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_allowed_plugin_notifies_and_the_note_goes_to_the_sink() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(
        &config,
        format!("{text}{QUIET}\n[plugins.allowed]\nnoter = [\"notify\"]\n"),
    )
    .unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("noter.luau"), NOTER).unwrap();
    let dir = server.temp.path().join("work");
    fs::create_dir_all(&dir).unwrap();
    let mut client = server.client().await;
    note(&mut client, &dir, "Needs you").await;
    let sink = server.temp.path().join("notes.jsonl");
    until("the note", || notes(&sink).len() == 1).await;
    let note = &notes(&sink)[0];
    assert_eq!(note["title"], "Needs you");
    assert_eq!(note["body"], "the body");
    assert_eq!(note["tag"], "h7-test");
    assert_eq!(note["urgency"], "normal");
    assert_eq!(note["plugin"], "noter");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_plugin_is_asked_for_first_and_shows_nothing_meanwhile() {
    let server = Server::start();
    let config = server.home.join("config.toml");
    let text = fs::read_to_string(&config).unwrap();
    fs::write(&config, format!("{text}{QUIET}")).unwrap();
    let scripts = server.home.join("scripts");
    fs::create_dir_all(&scripts).unwrap();
    fs::write(scripts.join("noter.luau"), NOTER).unwrap();
    let dir = server.temp.path().join("work");
    fs::create_dir_all(&dir).unwrap();
    let mut client = server.client().await;
    note(&mut client, &dir, "first").await;
    let pick = loop {
        let message = client.next().await.expect("connection closed");
        if message["type"] == "ui" && message["piece"]["kind"] == "pick" {
            break message;
        }
    };
    let title = pick["piece"]["title"].as_str().unwrap();
    assert!(
        title.starts_with("Let the noter plugin show notifications on this computer?"),
        "{title}"
    );
    let reply = json!({"type":"ui.reply","ui_id":pick["ui_id"],"value":0});
    client.request(reply).await.unwrap();
    let config = server.home.join("config.toml");
    until("the grant", || {
        fs::read_to_string(&config)
            .unwrap()
            .contains("noter = [\"notify\"]")
    })
    .await;
    let sink = server.temp.path().join("notes.jsonl");
    assert!(notes(&sink).is_empty(), "the note that asked is dropped");
    note(&mut client, &dir, "second").await;
    until("the note", || notes(&sink).len() == 1).await;
    assert_eq!(notes(&sink)[0]["title"], "second");
}

/// A schema 3 plugin `name` that declares Notify, with `init` as its
/// `src/init.luau` and the command `/<name>`, whose result it says
/// through its Log problem `said`.
fn v2_plugin(scripts: &Path, name: &str, init: &str) {
    let dir = scripts.join(name);
    fs::create_dir_all(dir.join("src")).unwrap();
    fs::write(
        dir.join("plugin.toml"),
        format!(
            "schema = 3\nname = \"{name}\"\nversion = \"0.5.0\"\n\
             description = \"Test only: Notify\"\nauthors = [\"h7\"]\n\
             [h7]\nmin = \"0.5.0\"\n\
             [services]\ninput = \"^2.0\"\nlog = \"^2.0\"\nnotify = \"^2.0\"\n\
             [load]\neager = true\n\
             [commands.{name}]\ndescription = \"Notify\"\n\
             [errors.said]\nlevel = \"warn\"\nmessage = \"said {{text}}.\"\nhelp = \"Test only.\"\n"
        ),
    )
    .unwrap();
    fs::write(dir.join("src/init.luau"), init).unwrap();
}

/// Sends a note with a Session that is not one, then 7 notes: the 7th is
/// over the limit. Says the code of each failure.
const SENDER: &str = r#"local Input = h7:GetService("Input")
local Log = h7:GetService("Log")
local Notify = h7:GetService("Notify")

Input:Command({
	Name = "sender",
	Description = "Notify",
	Run = function(_inv)
		local said = {}
		local ok, err = pcall(function()
			return Notify:Send({ Title = "t", Body = "b", Session = {} :: any })
		end)
		table.insert(said, "session=" .. (if ok then "taken" else (string.match(tostring(err), "h7/[%w_]+") or "?")))
		local sent = 0
		for i = 1, 7 do
			local shown, e = Notify:Send({ Title = "Note " .. i, Body = "the body", Tag = "h7-t", Urgency = "critical" })
			if shown then
				sent += 1
			else
				local message = if e and type(e.message) == "string" and e.message ~= "" then "yes" else "no"
				table.insert(said, "refused=" .. tostring(e and e.code) .. " message=" .. message)
			end
		end
		table.insert(said, "sent=" .. sent)
		Log:Problem("said", { text = table.concat(said, " ") })
	end,
})
"#;

/// Declares Notify with no consent recorded.
const MUTE: &str = r#"local Input = h7:GetService("Input")
local Log = h7:GetService("Log")

Input:Command({
	Name = "mute",
	Description = "Notify",
	Run = function(_inv)
		local ok, err = pcall(function()
			return h7:GetService("Notify")
		end)
		Log:Problem("said", { text = if ok then "granted" else (string.match(tostring(err), "h7/[%w_]+") or "?") })
	end,
})
"#;

/// Reads until a notice containing `want`; its text.
async fn notice(client: &mut Client, want: &str) -> String {
    loop {
        let message = client.next().await.expect("a notice");
        let text = message["piece"]["text"].as_str().unwrap_or_default();
        if message["piece"]["kind"] == "notice" && text.contains(want) {
            return text.to_string();
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_v2_plugin_sends_notes_and_the_one_over_the_limit_is_an_h7_error_value() {
    let server = Server::start_prepared(&[], |home| {
        let config = home.join("config.toml");
        let text = fs::read_to_string(&config).unwrap();
        fs::write(&config, format!("{text}{QUIET}")).unwrap();
        let scripts = home.join("scripts");
        v2_plugin(&scripts, "sender", SENDER);
        v2_plugin(&scripts, "mute", MUTE);
        // What the install prompt recorded for `sender`; nothing for `mute`.
        fs::write(
            home.join("consent.toml"),
            "[plugins.sender]\nversion = \"0.5.0\"\nitems = [\"notify\"]\n",
        )
        .unwrap();
    });
    let mut client = Client::connect(&server.endpoint).await;
    let window = json!({"kind":"qa","name":"h7-qa","version":"0.5.0","caps":["view"],
                        "instance":"0123456789abcdef",
                        "view":{"components":["Text"],"surfaces":["segment"]}});
    client.hello_v8(window).await.unwrap();
    let dir = server.temp.path().join("work");
    fs::create_dir_all(&dir).unwrap();

    let run = json!({"type":"command.run","cwd":dir,"name":"sender","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let text = notice(&mut client, "sender/said:").await;
    assert!(
        text.contains("said session=h7/bad_argument refused=h7/too_many message=yes sent=6."),
        "{text}"
    );
    let sink = server.temp.path().join("notes.jsonl");
    let mine = || {
        (notes(&sink).into_iter())
            .filter(|n| n["plugin"] == "sender")
            .collect::<Vec<_>>()
    };
    until("the notes", || mine().len() == 6).await;
    let shown = mine();
    for (i, note) in shown.iter().enumerate() {
        assert_eq!(note["title"], format!("Note {}", i + 1));
        assert_eq!(note["body"], "the body");
        assert_eq!(note["tag"], "h7-t");
        assert_eq!(note["urgency"], "critical");
    }

    // No consent: Notify is left out of the grant.
    let run = json!({"type":"command.run","cwd":dir,"name":"mute","args":""});
    assert_eq!(client.request(run).await.unwrap(), json!({"handled": true}));
    let text = notice(&mut client, "mute/said:").await;
    assert!(text.contains("said h7/service_undeclared."), "{text}");
}
