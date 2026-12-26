//! h7-history against fixture Claude folders in temp dirs.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use h7_history::{
    Entry, Kind, Source, chat_ids, find_chat, find_commands, last_context, list_chats,
    list_folder_chats, load_marked_transcript, load_timed_transcript, load_transcript, one_line,
    project_key, rfc3339_ms, with_cli_commands,
};
use serde_json::json;

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures")
}

/// Puts fixture session `name` into `claude_dir` as chat `id` of project
/// `dir`, last changed `age_secs` ago.
fn add_chat(claude_dir: &Path, dir: &Path, name: &str, id: &str, age_secs: u64) -> PathBuf {
    let project = claude_dir.join("projects").join(project_key(dir));
    fs::create_dir_all(&project).unwrap();
    let path = project.join(format!("{id}.jsonl"));
    fs::copy(fixtures().join("sessions").join(name), &path).unwrap();
    let time = SystemTime::now() - Duration::from_secs(age_secs);
    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(time)
        .unwrap();
    path
}

struct Setup {
    _temp: tempfile::TempDir,
    claude: PathBuf,
    here: PathBuf,
    other: PathBuf,
}

fn setup() -> Setup {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join(".claude");
    let here = temp.path().join("work").join("demo");
    let other = temp.path().join("work").join("other");
    add_chat(&claude, &here, "summary.jsonl", "chat-summary", 300);
    add_chat(&claude, &here, "tools.jsonl", "chat-tools", 100);
    add_chat(&claude, &here, "empty.jsonl", "chat-empty", 10);
    add_chat(&claude, &other, "renamed.jsonl", "chat-renamed", 5);
    add_chat(&claude, &other, "command.jsonl", "chat-command", 200);
    // A subagent transcript in a subfolder is not a chat.
    let sub = claude
        .join("projects")
        .join(project_key(&here))
        .join("chat-tools")
        .join("subagents");
    fs::create_dir_all(&sub).unwrap();
    fs::copy(
        fixtures().join("sessions/summary.jsonl"),
        sub.join("agent-1.jsonl"),
    )
    .unwrap();
    Setup {
        _temp: temp,
        claude,
        here,
        other,
    }
}

#[test]
fn chats_of_this_folder_come_first_then_the_rest_newest_first() {
    let s = setup();
    let ids: Vec<_> = list_chats(&s.claude, &s.here)
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(
        ids,
        ["chat-tools", "chat-summary", "chat-renamed", "chat-command"]
    );
    let from_other: Vec<_> = list_chats(&s.claude, &s.other)
        .into_iter()
        .map(|c| c.here)
        .collect();
    assert_eq!(from_other, [true, true, false, false]);
}

#[test]
fn titles_prefer_a_given_name_then_the_generated_title_then_summary_then_first_message() {
    let s = setup();
    let chats = list_chats(&s.claude, &s.here);
    let title = |id: &str| chats.iter().find(|c| c.id == id).unwrap().title.clone();
    assert_eq!(title("chat-renamed"), "Release 0.2");
    assert_eq!(title("chat-tools"), "Listing files");
    assert_eq!(title("chat-summary"), "Fix the login bug");
    assert_eq!(title("chat-command"), "/h7probe alpha");
}

#[test]
fn an_id_that_is_not_a_plain_name_finds_no_chat() {
    let s = setup();
    // Files outside the projects folder: one beside it, one anywhere.
    let beside = s.claude.join("secret.jsonl");
    fs::copy(fixtures().join("sessions/summary.jsonl"), &beside).unwrap();
    let anywhere = s.claude.parent().unwrap().join("loose.jsonl");
    fs::copy(fixtures().join("sessions/summary.jsonl"), &anywhere).unwrap();
    let absolute = anywhere.with_extension("");
    let absolute = absolute.to_string_lossy();
    for id in [
        "../../secret",
        "..",
        "",
        absolute.as_ref(),
        "a/b",
        "a\\b",
        "C:x",
    ] {
        assert!(find_chat(&s.claude, id).is_none(), "{id}");
    }
    assert!(find_chat(&s.claude, "chat-summary").is_some());
}

#[test]
fn a_chat_knows_its_folder_from_its_first_message() {
    let s = setup();
    let chat = find_chat(&s.claude, "chat-command").unwrap();
    assert_eq!(chat.cwd, Some(PathBuf::from("/work/demo")));
    assert!(chat.path.ends_with("chat-command.jsonl"));
    assert!(find_chat(&s.claude, "missing").is_none());
}

#[test]
fn a_folder_list_has_only_that_folders_chats_newest_first() {
    let s = setup();
    let ids: Vec<_> = list_folder_chats(&s.claude, &s.here)
        .into_iter()
        .map(|c| (c.id, c.here))
        .collect();
    assert_eq!(
        ids,
        [
            ("chat-tools".to_owned(), true),
            ("chat-summary".to_owned(), true)
        ]
    );
}

// Every chat list read every byte of every chat ever stored. A file whose
// time and length are unchanged is now not read again; one that grew is.
#[test]
fn an_unchanged_chat_file_is_not_read_again_and_a_changed_one_is() {
    let s = setup();
    let title = || {
        list_chats(&s.claude, &s.here)
            .into_iter()
            .find(|c| c.id == "chat-renamed")
            .unwrap()
            .title
    };
    assert_eq!(title(), "Release 0.2");
    let path = s
        .claude
        .join("projects")
        .join(project_key(&s.other))
        .join("chat-renamed.jsonl");
    let modified = fs::metadata(&path).unwrap().modified().unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert!(text.contains("Release 0.2"));
    // Same length, same time: only a read of the file would see this.
    fs::write(&path, text.replace("Release 0.2", "Release 9.9")).unwrap();
    let set_time = |time| {
        fs::File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(time)
            .unwrap();
    };
    set_time(modified);
    assert_eq!(title(), "Release 0.2");
    // A later change, as Claude appends to the chat, is read.
    set_time(modified + Duration::from_secs(1));
    assert_eq!(title(), "Release 9.9");
}

#[test]
fn a_missing_claude_folder_has_no_chats() {
    let temp = tempfile::tempdir().unwrap();
    assert!(list_chats(&temp.path().join("nope"), temp.path()).is_empty());
}

#[test]
fn a_transcript_has_user_messages_text_and_tools_but_not_subagents_or_meta() {
    let entries = load_transcript(&fixtures().join("sessions/tools.jsonl")).unwrap();
    assert_eq!(
        entries,
        vec![
            Entry::User("List the files here, please.\nThen say done.".into()),
            Entry::ToolCall {
                id: "toolu_c1".into(),
                name: "Bash".into(),
                input: json!({"command": "ls", "description": "List files"}),
            },
            Entry::ToolResult {
                id: "toolu_c1".into(),
                output: "a.txt\nb.txt".into(),
                is_error: false,
            },
            Entry::Text("Done: `a.txt` and `b.txt`.".into()),
            Entry::Compacted,
            Entry::User("/compact".into()),
            Entry::User("Thanks".into()),
        ]
    );
}

#[test]
fn a_slash_command_turn_shows_as_the_command_typed() {
    let entries = load_transcript(&fixtures().join("sessions/command.jsonl")).unwrap();
    assert_eq!(
        entries,
        vec![
            Entry::User("/h7probe alpha".into()),
            Entry::Text("PROBE-OK alpha".into())
        ]
    );
}

// A rewind or an edited prompt appends a new branch from an earlier
// message; the turns it left behind stay in the file. They used to be
// shown as if they had happened, before the new branch.
#[test]
fn a_transcript_shows_only_the_branch_claude_resumes() {
    let entries = load_transcript(&fixtures().join("sessions/rewound.jsonl")).unwrap();
    assert_eq!(
        entries,
        vec![
            Entry::User("Hello".into()),
            Entry::Text("Hi.".into()),
            Entry::User("Do B instead".into()),
            Entry::Text("B is done.".into()),
        ]
    );
}

/// A copy of `from` in `to`.
fn copy_tree(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.file_type().unwrap().is_dir() {
            copy_tree(&entry.path(), &target);
        } else {
            fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// The fixture repository, copied out of H7's own (whose .claude has
/// skills of its own) as a repository root: a folder with a `.git`.
fn fixture_repo() -> (tempfile::TempDir, PathBuf) {
    let temp = tempfile::tempdir().unwrap();
    let repo = temp.path().join("repo");
    copy_tree(&fixtures().join("repo"), &repo);
    fs::create_dir(repo.join(".git")).unwrap();
    (temp, repo)
}

#[test]
fn commands_and_skills_come_from_the_user_and_the_project() {
    let (_temp, repo) = fixture_repo();
    let found = find_commands(&fixtures().join("claude-home"), &repo);
    let summary: Vec<_> = found
        .iter()
        .map(|c| {
            (
                c.name.as_str(),
                c.description.as_str(),
                c.folder.as_deref(),
                c.source,
                c.kind,
            )
        })
        .collect();
    // Claude Code names `commands/git/commit.md` `commit`; the folder is
    // only a label.
    assert_eq!(
        summary,
        [
            (
                "commit",
                "Write a commit message for the staged changes.",
                Some("git"),
                Source::User,
                Kind::Command
            ),
            (
                "deploy",
                "Deploy to staging",
                None,
                Source::Project,
                Kind::Command
            ),
            (
                "review",
                "Review the current diff",
                None,
                Source::User,
                Kind::Command
            ),
            (
                "ship-it",
                "Ship the branch",
                None,
                Source::Project,
                Kind::Skill
            ),
            (
                "tidy",
                "Tidy up imports and formatting",
                None,
                Source::User,
                Kind::Skill
            ),
        ]
    );
}

#[test]
fn cli_commands_that_are_not_found_are_claude_s_or_a_plugin_s() {
    let (_temp, repo) = fixture_repo();
    let found = find_commands(&fixtures().join("claude-home"), &repo);
    let cli = ["review", "compact", "example-plugin:hello", "commit"].map(String::from);
    let all = with_cli_commands(&found, &cli);
    let extra: Vec<_> = all[found.len()..]
        .iter()
        .map(|c| (c.name.as_str(), c.source))
        .collect();
    assert_eq!(
        extra,
        [
            ("compact", Source::Claude),
            ("example-plugin:hello", Source::Plugin)
        ]
    );
}

#[test]
fn reading_never_changes_the_claude_folder() {
    let s = setup();
    let before = snapshot(&s.claude);
    list_chats(&s.claude, &s.here);
    find_chat(&s.claude, "chat-tools").unwrap();
    load_transcript(&find_chat(&s.claude, "chat-tools").unwrap().path).unwrap();
    find_commands(&s.claude, &s.here);
    assert_eq!(before, snapshot(&s.claude));
}

fn snapshot(dir: &Path) -> Vec<(PathBuf, SystemTime, u64)> {
    let mut all = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for entry in fs::read_dir(&dir).unwrap().flatten() {
            let meta = entry.metadata().unwrap();
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                all.push((entry.path(), meta.modified().unwrap(), meta.len()));
            }
        }
    }
    all.sort();
    all
}

// Titles were cut by code point: an emoji made of several (a ZWJ
// sequence) or a letter with a combining accent could be split, and
// control characters reached the terminal.
#[test]
fn a_title_is_one_clean_line_cut_by_what_a_person_sees_as_a_character() {
    assert_eq!(
        one_line("\n\n  fix\tthe   build \u{1b}[31m\nmore"),
        "fix the build [31m"
    );
    let coder = "\u{1f469}\u{200d}\u{1f4bb}";
    let long = format!("{}{coder}tail", "a".repeat(79));
    assert_eq!(one_line(&long), format!("{}{coder}…", "a".repeat(79)));
    let accent = format!("{}e\u{301}tail", "a".repeat(79));
    assert_eq!(one_line(&accent), format!("{}e\u{301}…", "a".repeat(79)));
    assert_eq!(one_line(&"b".repeat(80)), "b".repeat(80));
}

// One line cut mid-character used to fail the whole chat: a thread on it
// could never wake again.
#[test]
fn a_line_that_is_not_utf8_skips_only_itself() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("c.jsonl");
    let user = json!({"type":"user","message":{"role":"user","content":"hello"}});
    let mut bytes = format!("{user}\n").into_bytes();
    bytes.extend_from_slice(b"{\"type\":\"assistant\",\"x\":\"\xe2\x82\"}\n");
    bytes.extend_from_slice(format!("{user}\n").as_bytes());
    fs::write(&path, bytes).unwrap();
    let entries = load_transcript(&path).unwrap();
    assert_eq!(
        entries,
        vec![Entry::User("hello".into()), Entry::User("hello".into())]
    );
}

#[test]
fn chat_ids_lists_every_stored_chat_without_reading_it() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    add_chat(&claude, Path::new("/a"), "tools.jsonl", "id-a", 0);
    add_chat(&claude, Path::new("/b"), "tools.jsonl", "id-b", 0);
    let ids = chat_ids(&claude).unwrap();
    assert_eq!(ids.len(), 2);
    assert!(ids.contains("id-a") && ids.contains("id-b"));
    // No projects folder (a wrong Claude folder, say) is an error, not
    // "no chats": the server would drop every thread it keeps.
    assert!(chat_ids(&temp.path().join("nothing")).is_err());
    fs::create_dir_all(temp.path().join("empty/projects")).unwrap();
    assert!(chat_ids(&temp.path().join("empty")).unwrap().is_empty());
}

/// Writes `lines` as chat `id` of project `dir`.
fn write_chat(claude_dir: &Path, dir: &Path, id: &str, lines: &[serde_json::Value]) -> PathBuf {
    let project = claude_dir.join("projects").join(project_key(dir));
    fs::create_dir_all(&project).unwrap();
    let path = project.join(format!("{id}.jsonl"));
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    fs::write(&path, text).unwrap();
    path
}

fn user(content: serde_json::Value) -> serde_json::Value {
    json!({"type":"user","isSidechain":false,"cwd":"/work/demo",
           "message":{"role":"user","content":content}})
}

// The context chips that went with the first message are not its title.
#[test]
fn a_title_skips_the_context_blocks_of_chips() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let dir = Path::new("/work/demo");
    let text = "<context source=\"git: PR #212\">\nerror: tail\n</context>\n\nfix the checks";
    write_chat(&claude, dir, "chips", &[user(json!(text))]);
    assert_eq!(find_chat(&claude, "chips").unwrap().title, "fix the checks");
    let (sources, typed) = h7_history::split_context(text);
    assert_eq!(
        (sources, typed),
        (vec!["git: PR #212".to_string()], "fix the checks")
    );
}

// A message that starts with `<` used to be taken for CLI output and
// dropped, and with it any chat that had no other message.
#[test]
fn a_message_that_starts_with_a_tag_is_kept_and_cli_wrappers_are_not() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let dir = Path::new("/work/demo");
    let path = write_chat(
        &claude,
        dir,
        "angle",
        &[
            user(json!("<div class=x> is misaligned, why?")),
            user(json!([
                {"type":"text","text":"<ide_opened_file>The user opened a.rs</ide_opened_file>"},
                {"type":"text","text":"fix the login bug"}
            ])),
            user(json!([
                {"type":"image","source":{"type":"base64","media_type":"image/png","data":"AA=="}},
                {"type":"text","text":""}
            ])),
            user(json!("<local-command-stdout>done</local-command-stdout>")),
            user(json!("<system-reminder>be brief</system-reminder>\nhello")),
        ],
    );
    assert_eq!(
        load_transcript(&path).unwrap(),
        vec![
            Entry::User("<div class=x> is misaligned, why?".into()),
            Entry::User("fix the login bug".into()),
            Entry::User("[image]".into()),
            Entry::User("hello".into()),
        ]
    );
    let chat = find_chat(&claude, "angle").unwrap();
    assert_eq!(chat.title, "<div class=x> is misaligned, why?");

    // Only IDE context: the chat is still listed and found, by its text.
    write_chat(
        &claude,
        dir,
        "ide",
        &[user(json!([
            {"type":"text","text":"<ide_selection>fn a()</ide_selection>"},
            {"type":"text","text":"rename this"}
        ]))],
    );
    assert_eq!(find_chat(&claude, "ide").unwrap().title, "rename this");

    // Only CLI output: listed and found, titled by its id.
    write_chat(
        &claude,
        dir,
        "bash",
        &[user(json!("<bash-input>ls</bash-input>"))],
    );
    let chat = find_chat(&claude, "bash").unwrap();
    assert_eq!(chat.title, "bash");
    assert_eq!(chat.cwd, Some(PathBuf::from("/work/demo")));
    let ids: Vec<_> = list_chats(&claude, dir).into_iter().map(|c| c.id).collect();
    assert_eq!(ids.len(), 3);
}

// A message that only quotes Claude Code's command tags was shown, and
// titled, as that command.
#[test]
fn a_message_that_quotes_command_tags_is_the_user_s() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let quoted = "why does the log say <command-name>/x</command-name> here?";
    let path = write_chat(
        &claude,
        Path::new("/work/demo"),
        "quoted",
        &[
            user(json!(quoted)),
            user(json!(
                "<command-message>x</command-message>\n<command-name>/x</command-name>\n<command-args>a</command-args>"
            )),
        ],
    );
    assert_eq!(
        load_transcript(&path).unwrap(),
        vec![Entry::User(quoted.into()), Entry::User("/x a".into())]
    );
    assert_eq!(find_chat(&claude, "quoted").unwrap().title, quoted);
}

// Claude Code's note of an interrupted turn came back as a typed message.
#[test]
fn the_interrupted_note_is_not_a_user_message() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let path = write_chat(
        &claude,
        Path::new("/work/demo"),
        "stopped",
        &[
            user(json!("do it")),
            user(json!([{"type":"text","text":"[Request interrupted by user]"}])),
            user(json!([{"type":"text","text":"[Request interrupted by user for tool use]"}])),
        ],
    );
    assert_eq!(
        load_transcript(&path).unwrap(),
        vec![Entry::User("do it".into())]
    );
}

// A string cut in the middle of an emoji holds a lone `\ud83d` escape,
// which serde_json refuses: the whole line was lost on reopen.
#[test]
fn a_line_with_a_lone_surrogate_escape_is_kept() {
    let temp = tempfile::tempdir().unwrap();
    let project = temp.path().join("projects").join("p");
    fs::create_dir_all(&project).unwrap();
    let path = project.join("cut.jsonl");
    fs::write(
        &path,
        concat!(
            r#"{"type":"user","message":{"role":"user","content":"cut \ud83d"}}"#,
            "\n",
            r#"{"type":"user","message":{"role":"user","content":"whole \ud83d\ude00"}}"#,
            "\n"
        ),
    )
    .unwrap();
    assert_eq!(
        load_transcript(&path).unwrap(),
        vec![
            Entry::User("cut \u{fffd}".into()),
            Entry::User("whole \u{1F600}".into())
        ]
    );
}

// The context shown after a compaction was the size before it.
#[test]
fn the_context_after_a_compaction_is_what_it_left() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let dir = Path::new("/work/demo");
    let answer = json!({"type":"assistant","message":{"role":"assistant","content":[],
        "usage":{"input_tokens":10,"cache_creation_input_tokens":0,"cache_read_input_tokens":90000}}});
    let boundary = |meta: serde_json::Value| json!({"type":"system","subtype":"compact_boundary","compactMetadata":meta});
    let path = write_chat(&claude, dir, "a", &[user(json!("hi")), answer.clone()]);
    assert_eq!(last_context(&path), Some(90010));
    let path = write_chat(
        &claude,
        dir,
        "b",
        &[
            user(json!("hi")),
            answer.clone(),
            boundary(json!({"trigger":"auto","preTokens":90010,"postTokens":4000})),
        ],
    );
    assert_eq!(last_context(&path), Some(4000));
    let path = write_chat(
        &claude,
        dir,
        "c",
        &[
            user(json!("hi")),
            answer.clone(),
            boundary(json!({"trigger":"manual","preTokens":90010})),
        ],
    );
    assert_eq!(last_context(&path), None);
    // An answer after the compaction says again.
    let path = write_chat(
        &claude,
        dir,
        "d",
        &[
            user(json!("hi")),
            answer.clone(),
            boundary(json!({"trigger":"manual","preTokens":90010})),
            answer,
        ],
    );
    assert_eq!(last_context(&path), Some(90010));
}

// Windows and macOS ignore case: Claude Code reuses the project folder
// made first (`C--x`) for a session started from `c:\x`.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn a_folder_s_chats_are_found_whatever_case_its_project_folder_has() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let cwd = temp.path().join("Work").join("App");
    let key = project_key(&cwd);
    let project = claude.join("projects").join(key.to_lowercase());
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("lower.jsonl"),
        format!("{}\n", user(json!("hello"))),
    )
    .unwrap();
    let here: Vec<_> = list_folder_chats(&claude, &cwd)
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(here, ["lower"]);
    assert!(list_chats(&claude, &cwd)[0].here);
}

// Claude Code cuts a project folder name over 200 characters and adds a
// hash; such a folder's chats are this folder's.
#[test]
fn a_long_folder_s_chats_are_found_in_its_cut_project_folder() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let cwd = temp.path().join("d".repeat(240));
    let key = project_key(&cwd);
    let project = claude
        .join("projects")
        .join(format!("{}-abc123", &key[..200]));
    fs::create_dir_all(&project).unwrap();
    fs::write(
        project.join("long.jsonl"),
        format!("{}\n", user(json!("hi"))),
    )
    .unwrap();
    let here: Vec<_> = list_folder_chats(&claude, &cwd)
        .into_iter()
        .map(|c| c.id)
        .collect();
    assert_eq!(here, ["long"]);
}

// The title reader stopped at the first line that was not UTF-8: a later
// rename was lost, and a bad line before the first message hid the chat.
#[test]
fn a_bad_line_does_not_hide_a_chat_or_its_later_title() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let dir = Path::new("/work/demo");
    let path = write_chat(&claude, dir, "bad-first", &[]);
    let mut bytes = b"{\"type\":\"system\",\"x\":\"\xe2\x82\"}\n".to_vec();
    bytes.extend_from_slice(format!("{}\n", user(json!("hello"))).as_bytes());
    let title = json!({"type":"custom-title","customTitle":"Renamed later"});
    bytes.extend_from_slice(format!("{title}\n").as_bytes());
    fs::write(&path, bytes).unwrap();
    assert_eq!(
        find_chat(&claude, "bad-first").unwrap().title,
        "Renamed later"
    );
    let listed = list_chats(&claude, dir);
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].title, "Renamed later");
}

// A chat with no user message has nothing to title it by: lists leave it
// out, but it is still found, so a thread on it is not told it is gone.
#[test]
fn a_chat_with_no_user_message_is_found_but_not_listed() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let dir = Path::new("/work/demo");
    let reply = json!({"type":"assistant","message":{"role":"assistant",
                       "content":[{"type":"text","text":"hi"}]}});
    write_chat(&claude, dir, "no-user", &[reply]);
    let chat = find_chat(&claude, "no-user").unwrap();
    assert_eq!((chat.title.as_str(), chat.cwd), ("no-user", None));
    assert!(list_chats(&claude, dir).is_empty());
}

fn command(dir: &Path, name: &str) {
    let commands = dir.join(".claude/commands");
    fs::create_dir_all(&commands).unwrap();
    let from = dir.file_name().unwrap().to_string_lossy();
    let text = format!("Run {name} from {from}\n");
    fs::write(commands.join(format!("{name}.md")), text).unwrap();
}

fn found(claude: &Path, repo: &Path) -> Vec<(String, Source)> {
    find_commands(claude, repo)
        .into_iter()
        .map(|c| (c.name, c.source))
        .collect()
}

// Opened in the home folder, `~/.claude` is the user's folder, not also a
// project's: each command was listed twice.
#[test]
fn the_home_folder_lists_the_user_commands_once() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path().join("home");
    fs::create_dir_all(home.join(".git")).unwrap();
    command(&home, "mine");
    assert_eq!(
        found(&home.join(".claude"), &home),
        [("mine".to_string(), Source::User)]
    );
}

// Claude Code reads project commands from the folders above too, up to the
// repository's root; the nearer one wins a shared name.
#[test]
fn project_commands_come_from_the_folders_up_to_the_repository_root() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let outside = temp.path().join("outside");
    let repo = outside.join("repo");
    let sub = repo.join("sub");
    let deeper = sub.join("deeper");
    fs::create_dir_all(repo.join(".git")).unwrap();
    fs::create_dir_all(&deeper).unwrap();
    command(&outside, "beyond");
    command(&repo, "top");
    command(&repo, "shared");
    command(&sub, "near");
    command(&sub, "shared");
    let all = find_commands(&claude, &deeper);
    let names: Vec<_> = all.iter().map(|c| (c.name.as_str(), c.source)).collect();
    assert_eq!(
        names,
        [
            ("near", Source::Project),
            ("shared", Source::Project),
            ("top", Source::Project)
        ]
    );
    let shared = all.iter().find(|c| c.name == "shared").unwrap();
    assert_eq!(shared.description, "Run shared from sub");
    assert_eq!(found(&claude, &sub).len(), 3);
}

#[test]
fn transcript_entries_carry_their_line_times() {
    let entries = load_timed_transcript(&fixtures().join("sessions/tools.jsonl")).unwrap();
    // 2026-12-03T10:00:00.000Z
    let first = 1_796_292_000_000;
    assert_eq!(entries[0].0, Some(first));
    assert_eq!(
        entries[0].1,
        Entry::User("List the files here, please.\nThen say done.".into())
    );
    assert!(
        entries
            .iter()
            .all(|(at, _)| at.is_some_and(|at| at >= first))
    );
    let plain: Vec<Entry> = entries.into_iter().map(|(_, e)| e).collect();
    assert_eq!(
        plain,
        load_transcript(&fixtures().join("sessions/tools.jsonl")).unwrap()
    );
}

#[test]
fn a_line_without_a_timestamp_has_none() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("chat.jsonl");
    let timed = json!({"type":"user","message":{"role":"user","content":"one"},"timestamp":"2026-12-03T10:00:00Z"});
    let bare = json!({"type":"user","message":{"role":"user","content":"two"}});
    let bad =
        json!({"type":"user","message":{"role":"user","content":"three"},"timestamp":"yesterday"});
    fs::write(&path, format!("{timed}\n{bare}\n{bad}\n")).unwrap();
    let times: Vec<Option<u64>> = (load_timed_transcript(&path).unwrap().into_iter())
        .map(|(at, _)| at)
        .collect();
    assert_eq!(times, [Some(1_796_292_000_000), None, None]);
}

#[test]
fn marked_entries_carry_their_message_uuid() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("chat.jsonl");
    let user = json!({"type":"user","uuid":"u1","message":{"role":"user","content":"one"}});
    let reply = json!({"type":"assistant","uuid":"a1","parentUuid":"u1",
        "message":{"role":"assistant","content":[{"type":"text","text":"two"}]}});
    let bare = json!({"type":"system","subtype":"compact_boundary"});
    fs::write(&path, format!("{user}\n{reply}\n{bare}\n")).unwrap();
    let ids: Vec<Option<String>> = (load_marked_transcript(&path).unwrap().into_iter())
        .map(|(_, id, _)| id)
        .collect();
    assert_eq!(ids, [Some("u1".into()), Some("a1".into()), None]);
}

#[test]
fn rfc3339_parses_fractions_and_zulu() {
    assert_eq!(rfc3339_ms("1970-01-01T00:00:00Z"), Some(0));
    assert_eq!(rfc3339_ms("1970-01-01T00:00:01.5Z"), Some(1_500));
    assert_eq!(
        rfc3339_ms("2026-12-03T10:00:00.123456Z"),
        Some(1_796_292_000_123)
    );
    assert_eq!(
        rfc3339_ms("2000-02-29T12:00:00.000Z"),
        Some(951_825_600_000)
    );
    // An offset is taken away.
    assert_eq!(
        rfc3339_ms("2026-12-03T12:00:00+02:00"),
        Some(1_796_292_000_000)
    );
    assert_eq!(
        rfc3339_ms("2026-12-03T05:00:00-05:00"),
        Some(1_796_292_000_000)
    );
    for bad in [
        "",
        "2026-12-03",
        "2026-13-03T10:00:00Z",
        "2026-12-03T10:00:00",
        "2026-12-03T10:00:00.Z",
        "x026-12-03T10:00:00Z",
    ] {
        assert_eq!(rfc3339_ms(bad), None, "{bad}");
    }
}

// A background subagent's end is only in Claude Code's note of it, which
// was skipped: reopened, the chat said the subagent had failed.
#[test]
fn a_background_tasks_end_is_read_from_each_line_that_tells_it() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("chat.jsonl");
    let note = |task: &str, status: &str| {
        format!(
            "<task-notification>\n<task-id>{task}</task-id>\n<tool-use-id>toolu_{task}</tool-use-id>\n\
             <status>{status}</status>\n<summary>Agent \"{task}\" ended</summary>\n\
             <result>said <status>odd</status></result>\n</task-notification>"
        )
    };
    let ended = |task: &str, status: &str| Entry::TaskEnded {
        task_id: task.into(),
        tool_use_id: Some(format!("toolu_{task}")),
        status: status.into(),
        summary: format!("Agent \"{task}\" ended"),
    };
    let user = |content: serde_json::Value| json!({"type":"user","message":{"role":"user","content":content}});
    let lines = [
        json!({"type":"queue-operation","operation":"enqueue","content":note("a", "completed"),
               "timestamp":"2026-12-03T10:00:00Z"}),
        user(json!(note("a", "completed"))),
        json!({"type":"attachment","attachment":{"type":"queued_command","prompt":note("b", "failed")}}),
        user(
            json!([{"type":"text","text":format!("{}\n{}\nand go on", note("c", "completed"), note("d", "killed"))}]),
        ),
        // Not the end of a task: a message queued, a note quoted, one of progress.
        json!({"type":"queue-operation","operation":"enqueue","content":"typed"}),
        json!({"type":"queue-operation","operation":"dequeue"}),
        user(json!(format!("what is {}", note("e", "completed")))),
        user(json!(
            "<task-notification>\n<task-id>f</task-id>\n</task-notification>"
        )),
        user(json!([{"type":"tool_result","tool_use_id":"t","content":note("g", "completed")}])),
    ];
    fs::write(&path, lines.map(|l| l.to_string()).join("\n")).unwrap();
    let entries = load_timed_transcript(&path).unwrap();
    assert_eq!(entries[0].0, Some(1_796_292_000_000));
    let entries: Vec<Entry> = entries.into_iter().map(|(_, e)| e).collect();
    assert_eq!(
        entries,
        [
            ended("a", "completed"),
            ended("a", "completed"),
            ended("b", "failed"),
            ended("c", "completed"),
            ended("d", "killed"),
            Entry::User("and go on".into()),
            Entry::User(format!("what is {}", note("e", "completed"))),
            Entry::ToolResult {
                id: "t".into(),
                output: note("g", "completed"),
                is_error: false,
            },
        ]
    );
}

// A workflow that was stopped leaves no note: reopened days later, the chat
// said it had run until now.
#[test]
fn a_background_task_without_a_note_ended_where_it_last_wrote() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("chat.jsonl");
    let start = rfc3339_ms("2026-12-03T10:00:00Z").unwrap();
    let minute = |n: u64| format!("2026-12-03T10:{n:02}:00Z");
    // Each call, and its answer on a branch of its own but for the last, as
    // of calls made together.
    let call = |n: u64, id: &str| {
        json!({"type":"assistant","timestamp":minute(n),"uuid":format!("call-{id}"),"parentUuid":null,
               "message":{"role":"assistant","content":[{"type":"tool_use","id":id,"name":"Task","input":{}}]}})
    };
    let launch = |n: u64, call: &str, result: serde_json::Value| {
        json!({"type":"user","timestamp":minute(n),"toolUseResult":result,
               "uuid":format!("answer-{call}"),"parentUuid":format!("call-{call}"),
               "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":call,"content":"launched"}]}})
    };
    let run = |id: &str| json!({"status":"async_launched","runId":id});
    let agent = |id: &str| json!({"status":"async_launched","agentId":id});
    let said = |n: u64, text: &str| json!({"type":"user","timestamp":minute(n),"uuid":format!("said-{n}"),"message":{"role":"user","content":text}});
    let order = [
        "first", "single", "told", "gone", "outside", "works", "again",
    ];
    let mut lines: Vec<serde_json::Value> =
        (order.iter().zip(1..)).map(|(id, n)| call(n, id)).collect();
    for i in 1..lines.len() {
        lines[i]["parentUuid"] = lines[i - 1]["uuid"].clone();
    }
    // It goes on where the first left off, in the same folder.
    lines[6]["timestamp"] = json!(minute(30));
    let mut again = launch(30, "again", run("wf_1"));
    let mut told = said(
        45,
        "<task-notification>\n<task-id>a2</task-id>\n<tool-use-id>told</tool-use-id>\n<status>completed</status>\n</task-notification>",
    );
    let mut hello = said(50, "hello");
    again["parentUuid"] = json!("call-again");
    told["parentUuid"] = again["uuid"].clone();
    hello["parentUuid"] = told["uuid"].clone();
    lines.extend([
        launch(1, "first", run("wf_1")),
        launch(2, "single", agent("a1")),
        launch(3, "told", agent("a2")),
        launch(4, "gone", agent("a3")),
        launch(5, "outside", agent("../../a1")),
        launch(6, "works", agent("a4")),
        again,
        told,
        hello,
    ]);
    // Claude Code writes each line as it happens.
    lines.sort_by_key(|line| line["timestamp"].as_str().map(str::to_string));
    let text: Vec<String> = lines.iter().map(|l| l.to_string()).collect();
    fs::write(&path, text.join("\n")).unwrap();
    let wrote = |place: &str, n: u64| {
        let file = temp.path().join("chat/subagents").join(place);
        fs::create_dir_all(file.parent().unwrap()).unwrap();
        fs::write(&file, "{}").unwrap();
        let time = SystemTime::UNIX_EPOCH + Duration::from_millis(start + n * 60_000);
        fs::File::options()
            .write(true)
            .open(&file)
            .unwrap()
            .set_modified(time)
            .unwrap();
    };
    wrote("workflows/wf_1/agent-x.jsonl", 40);
    wrote("workflows/wf_1/agent-y.jsonl", 35);
    wrote("agent-a1.jsonl", 10);
    wrote("agent-a2.jsonl", 12);
    // After the chat's last line: it may still work.
    wrote("agent-a4.jsonl", 55);
    let entries = load_timed_transcript(&path).unwrap();
    let ends: Vec<(u64, &str, &str)> = (entries.iter())
        .filter_map(|(at, entry)| match entry {
            Entry::TaskEnded {
                tool_use_id,
                status,
                ..
            } => Some((
                (at.unwrap() - start) / 60_000,
                tool_use_id.as_deref().unwrap(),
                status.as_str(),
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        ends,
        [
            (10, "single", "stopped"),
            (30, "first", "stopped"),
            (40, "again", "stopped"),
            (45, "told", "completed"),
        ]
    );
    // Each stands among the lines of its time.
    let times: Vec<u64> = entries.iter().filter_map(|(at, _)| *at).collect();
    assert!(times.is_sorted(), "{times:?}");
}

// Of calls made together Claude Code goes on from the last one's answer: the
// others are on branches of their own, and those calls seemed to go on.
#[test]
fn each_of_several_calls_made_together_has_its_answer() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("chat.jsonl");
    let call = |uuid: &str, parent: Option<&str>, id: &str| {
        json!({"type":"assistant","uuid":uuid,"parentUuid":parent,
               "message":{"role":"assistant","content":[{"type":"tool_use","id":id,"name":"Task","input":{}}]}})
    };
    let answer = |uuid: &str, parent: &str, id: &str, text: &str| {
        json!({"type":"user","uuid":uuid,"parentUuid":parent,
               "message":{"role":"user","content":[{"type":"tool_result","tool_use_id":id,"content":text}]}})
    };
    let lines = [
        call("c1", None, "one"),
        call("c2", Some("c1"), "two"),
        answer("r1", "c1", "one", "first"),
        answer("r2", "c2", "two", "second"),
        // A turn that was rewound: it is not part of the chat.
        call("c3", Some("r2"), "gone"),
        answer("r3", "c3", "gone", "rewound"),
        json!({"type":"user","uuid":"u1","parentUuid":"r2","message":{"role":"user","content":"go on"}}),
    ];
    fs::write(&path, lines.map(|l| l.to_string()).join("\n")).unwrap();
    let told: Vec<String> = (load_transcript(&path).unwrap().into_iter())
        .map(|entry| match entry {
            Entry::ToolCall { id, .. } => id,
            Entry::ToolResult { output, .. } => output,
            Entry::User(text) => text,
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(told, ["one", "two", "first", "second", "go on"]);
}
