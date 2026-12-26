//! Edge cases found by mutation testing (cargo-mutants): each test pins a
//! boundary or a branch the other tests left free to change.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::{Path, PathBuf};

use h7_backend_claude::history::{
    Entry, KEY_CUT, find_chat, find_commands, has_chat, is_project_folder, last_context,
    list_chats, load_transcript, project_key, rfc3339_ms, scan, split_context, usage,
};
use serde_json::json;

/// Writes `lines` as chat `id` of project `dir`.
fn write_chat(claude_dir: &Path, dir: &Path, id: &str, lines: &[serde_json::Value]) -> PathBuf {
    let project = claude_dir.join("projects").join(project_key(dir));
    fs::create_dir_all(&project).unwrap();
    let path = project.join(format!("{id}.jsonl"));
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    fs::write(&path, text).unwrap();
    path
}

fn user(content: &str) -> serde_json::Value {
    json!({"type":"user","cwd":"/work/demo","message":{"role":"user","content":content}})
}

// A key of exactly KEY_CUT characters is kept whole by Claude Code: only a
// longer one is cut, so a folder of it plus `-hash` is another project's.
#[test]
fn only_a_key_longer_than_the_cut_matches_a_cut_folder() {
    let key = format!("-{}", "a".repeat(KEY_CUT - 1));
    assert_eq!(key.len(), KEY_CUT);
    assert!(!is_project_folder(&format!("{key}-abc"), &key));
    assert!(is_project_folder(&key, &key));
}

#[test]
fn a_cut_folder_needs_its_dash_its_hash_and_the_same_start() {
    let key = format!("-{}", "a".repeat(249));
    let head = &key[..KEY_CUT];
    assert!(is_project_folder(&format!("{head}-h"), &key));
    // No hash after the dash.
    assert!(!is_project_folder(&format!("{head}-"), &key));
    // No dash.
    assert!(!is_project_folder(&format!("{head}xhash"), &key));
    // Another start.
    let other = format!("-{}", "b".repeat(KEY_CUT - 1));
    assert!(!is_project_folder(&format!("{other}-hash"), &key));
}

// A long folder name never matches a short key, and a folder name with a
// character across the cut does not panic.
#[test]
fn odd_folder_names_do_not_match_or_panic() {
    assert!(!is_project_folder(&"x".repeat(300), "-home-me"));
    let key = format!("-{}", "a".repeat(249));
    let folder = format!("-{}\u{e9}-hash", "a".repeat(KEY_CUT - 2));
    assert!(!folder.is_char_boundary(KEY_CUT));
    assert!(!is_project_folder(&folder, &key));
}

#[test]
fn rfc3339_weighs_every_field() {
    assert_eq!(rfc3339_ms("1970-01-02T01:02:03Z"), Some(90_123_000));
    assert_eq!(rfc3339_ms("1970-01-01T23:59:59Z"), Some(86_399_000));
    assert_eq!(rfc3339_ms("1970-12-31T00:00:00Z"), Some(31_449_600_000));
    // A leap second is a time; a 61st second is not.
    assert_eq!(rfc3339_ms("1970-01-01T00:00:60Z"), Some(60_000));
    assert_eq!(rfc3339_ms("1970-01-01T00:00:61Z"), None);
    // Lower case and a space are RFC 3339 too.
    assert_eq!(rfc3339_ms("1970-01-01t00:00:01z"), Some(1_000));
    assert_eq!(rfc3339_ms("1970-01-01 00:00:01Z"), Some(1_000));
}

#[test]
fn rfc3339_milliseconds_are_the_first_three_digits() {
    assert_eq!(rfc3339_ms("1970-01-01T00:00:00.1Z"), Some(100));
    assert_eq!(rfc3339_ms("1970-01-01T00:00:00.12Z"), Some(120));
    assert_eq!(rfc3339_ms("1970-01-01T00:00:00.1239Z"), Some(123));
    assert_eq!(rfc3339_ms("1970-01-01T00:00:00.5"), None);
}

#[test]
fn rfc3339_offsets_count_hours_and_minutes() {
    assert_eq!(rfc3339_ms("1970-01-01T05:30:00+05:30"), Some(0));
    assert_eq!(rfc3339_ms("1970-01-01T00:00:00-01:15"), Some(4_500_000));
    for bad in [
        "1970-01-01T05:30:00+0530",
        "1970-01-01T05:30:00+05-30",
        "1970-01-01T05:30:00+05:30x",
        "1970-01-01T05:30:00 05:30",
        "1970-01-01T05:30:00+05:3x",
    ] {
        assert_eq!(rfc3339_ms(bad), None, "{bad}");
    }
}

#[test]
fn rfc3339_rejects_fields_out_of_range_and_wrong_separators() {
    for bad in [
        "1970-01-01T24:00:00Z",
        "1970-01-01T00:60:00Z",
        "1970-00-01T00:00:00Z",
        "1970-01-00T00:00:00Z",
        "1970-01-32T00:00:00Z",
        "1970/01-01T00:00:00Z",
        "1970-01/01T00:00:00Z",
        "1970-01-01X00:00:00Z",
        "1970-01-01T00-00:00Z",
        "1970-01-01T00:00-00Z",
        "1970-01-01T00:00:00",
        // Before 1970 is no Unix millisecond.
        "1969-12-31T23:59:59Z",
        // Not ASCII where digits or the zone go: no panic.
        "1970-01-01T00:00:0\u{20ac}Z",
        "1970-01-01T00:00:00Z\u{e9}",
        "1970-01-01T00:00:00+00\u{20ac}",
        "\u{20ac}970-01-01T00:00:00Z",
    ] {
        assert_eq!(rfc3339_ms(bad), None, "{bad}");
    }
}

#[test]
fn context_blocks_are_split_and_their_sources_unescaped() {
    let text = "<context source=\"a &quot;b&quot; &lt;c&gt; &amp;lt;\">\nbody\n</context>\n\n\
                <context source=\"e\">\nmore\n</context>\n\nhello";
    let (sources, rest) = split_context(text);
    assert_eq!(sources, ["a \"b\" <c> &lt;", "e"]);
    assert_eq!(rest, "hello");
}

#[test]
fn a_malformed_context_block_is_left_as_typed() {
    for text in [
        "plain",
        "<context source=\"a\">\nbody",
        "<context source=\"a\nb\">\nbody\n</context>\n\nhi",
        "<context source=\"a\"b\">\nbody\n</context>\n\nhi",
        "<context source=\"a\">\nbody\n</context>\nhi",
    ] {
        assert_eq!(split_context(text), (Vec::new(), text), "{text:?}");
    }
    // A good block, then a bad one: the good one is split off.
    let text = "<context source=\"a\">\nx\n</context>\n\n<context source=\"b\">\ny";
    assert_eq!(
        split_context(text),
        (vec!["a".to_string()], "<context source=\"b\">\ny")
    );
}

#[test]
fn a_title_takes_the_first_summary_and_skips_blank_names_and_side_chats() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let dir = Path::new("/work/demo");
    let mut side = user("from a subagent");
    side["isSidechain"] = json!(true);
    write_chat(
        &claude,
        dir,
        "titled",
        &[
            side,
            json!({"type":"summary","summary":"First summary"}),
            json!({"type":"summary","summary":"Second summary"}),
            json!({"type":"ai-title","aiTitle":"   "}),
            user("typed"),
        ],
    );
    assert_eq!(find_chat(&claude, "titled").unwrap().title, "First summary");
    write_chat(
        &claude,
        dir,
        "plain",
        &[
            {
                let mut side = user("from a subagent");
                side["isSidechain"] = json!(true);
                side
            },
            user("typed"),
        ],
    );
    assert_eq!(find_chat(&claude, "plain").unwrap().title, "typed");
    write_chat(
        &claude,
        dir,
        "named",
        &[
            json!({"type":"custom-title","customTitle":"Old name"}),
            json!({"type":"ai-title","aiTitle":"Generated"}),
            json!({"type":"custom-title","customTitle":"New name"}),
            user("typed"),
        ],
    );
    assert_eq!(find_chat(&claude, "named").unwrap().title, "New name");
}

// Meta lines are the CLI's, not the user's: a chat of them alone is not
// listed, and its folder is not taken from them.
#[test]
fn meta_user_lines_alone_do_not_list_a_chat() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    let dir = Path::new("/work/demo");
    let meta = json!({"type":"user","isMeta":true,"cwd":"/meta",
                      "message":{"role":"user","content":"caveat"}});
    write_chat(&claude, dir, "meta", &[meta]);
    assert!(list_chats(&claude, dir).is_empty());
    let chat = find_chat(&claude, "meta").unwrap();
    assert_eq!((chat.title.as_str(), chat.cwd), ("meta", None));
    // CLI output alone is a user line with nothing to show: listed by id,
    // in the folder it gives.
    let output = json!({"type":"user","cwd":"/out","message":{"role":"user",
        "content":"<local-command-stdout>done</local-command-stdout>"}});
    write_chat(&claude, dir, "output", &[output]);
    let chat = find_chat(&claude, "output").unwrap();
    assert_eq!(chat.title, "output");
    assert_eq!(chat.cwd, Some(PathBuf::from("/out")));
}

// Only a compact boundary shows as one: other system lines are not shown.
#[test]
fn other_system_lines_are_not_compactions() {
    let temp = tempfile::tempdir().unwrap();
    let path = write_chat(
        temp.path(),
        Path::new("/w"),
        "s",
        &[
            json!({"type":"system","subtype":"api_error","content":"retrying"}),
            json!({"type":"system","subtype":"compact_boundary"}),
            json!({"type":"system","subtype":"local_command","content":"x"}),
        ],
    );
    assert_eq!(load_transcript(&path).unwrap(), [Entry::Compacted]);
}

fn command_file(dir: &Path, name: &str, bytes: &[u8]) {
    let commands = dir.join("commands");
    fs::create_dir_all(&commands).unwrap();
    fs::write(commands.join(format!("{name}.md")), bytes).unwrap();
}

fn descriptions(claude: &Path) -> Vec<(String, String)> {
    let repo = claude.parent().unwrap().join("repo");
    fs::create_dir_all(repo.join(".git")).unwrap();
    find_commands(claude, &repo)
        .into_iter()
        .map(|c| (c.name, c.description))
        .collect()
}

#[test]
fn a_command_s_description_falls_back_to_its_first_body_line() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join("claude");
    command_file(
        &claude,
        "a",
        b"---\nallowed-tools: Bash\n---\n\n# Deploy it\n\nmore\n",
    );
    command_file(&claude, "b", b"Title line\n\nmore\n");
    command_file(
        &claude,
        "c",
        b"\xEF\xBB\xBF---\ndescription: 5\n---\nbody\n",
    );
    command_file(&claude, "d", b"---\ndescription: >x\n---\nbody\n");
    let mut be = vec![0xFE, 0xFF];
    for unit in "---\ndescription: Big end\n---\n".encode_utf16() {
        be.extend_from_slice(&unit.to_be_bytes());
    }
    command_file(&claude, "e", &be);
    let found = descriptions(&claude);
    let want = [
        ("a", "Deploy it"),
        ("b", "Title line"),
        ("c", "5"),
        ("d", ">x"),
        ("e", "Big end"),
    ];
    let want: Vec<(String, String)> = want
        .iter()
        .map(|(n, d)| (n.to_string(), d.to_string()))
        .collect();
    assert_eq!(found, want);
}

fn reply(id: &str, at: &str, model: &str, output: u64) -> serde_json::Value {
    json!({"type":"assistant","timestamp":at,
           "message":{"id":id,"model":model,"usage":{"output_tokens":output}}})
}

// A reply's time is its earliest line's, wherever that line is in the file.
#[test]
fn a_later_line_with_an_earlier_time_moves_the_reply_back() {
    let temp = tempfile::tempdir().unwrap();
    write_chat(
        temp.path(),
        Path::new("/w"),
        "a",
        &[
            reply("m1", "2026-12-18T00:00:01Z", "opus", 3),
            reply("m1", "2026-12-17T23:59:59Z", "opus", 2),
            // No model is no reply.
            reply("m2", "2026-12-18T00:00:01Z", "", 9),
        ],
    );
    let rows = usage(temp.path(), None).unwrap();
    let rows: Vec<_> = (rows.iter())
        .map(|r| {
            (
                r.day.as_str(),
                r.model.as_str(),
                r.output_tokens,
                r.messages,
            )
        })
        .collect();
    assert_eq!(rows, [("2026-12-17", "opus", 3, 1)]);
}

// Days at the ends of centuries and 400-year eras.
#[test]
fn usage_days_are_right_across_century_and_era_ends() {
    let temp = tempfile::tempdir().unwrap();
    let days = [
        "2100-02-28",
        "2100-03-01",
        "2399-12-31",
        "2400-02-29",
        "2400-03-01",
        "1999-12-31",
        "2000-01-01",
    ];
    let lines: Vec<_> = (days.iter().enumerate())
        .map(|(i, day)| reply(&format!("m{i}"), &format!("{day}T12:00:00Z"), "opus", 1))
        .collect();
    write_chat(temp.path(), Path::new("/w"), "a", &lines);
    let mut want = days.to_vec();
    want.sort_unstable();
    let rows = usage(temp.path(), None).unwrap();
    let got: Vec<_> = rows.iter().map(|r| r.day.as_str()).collect();
    assert_eq!(got, want);
}

// A budget that ends exactly at a line's end stops there: the next line is
// not glued to it (which would lose both).
#[test]
fn a_budget_that_ends_at_a_newline_reads_just_that_line() {
    let temp = tempfile::tempdir().unwrap();
    let one = format!("{}\n", user("one"));
    let two = format!("{}\n", user("two"));
    let project = temp.path().join("projects").join("p");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("c.jsonl"), format!("{one}{two}")).unwrap();
    let first = scan(temp.path(), None, one.len() as u64).unwrap();
    let texts: Vec<_> = first.items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(texts, ["one"]);
    assert!(!first.done);
    let next = scan(temp.path(), Some(&first.cursor), two.len() as u64).unwrap();
    let texts: Vec<_> = next.items.iter().map(|i| i.text.as_str()).collect();
    assert_eq!(texts, ["two"]);
    assert!(next.done);
}

#[test]
fn has_chat_looks_for_a_plain_id_in_every_project() {
    let temp = tempfile::tempdir().unwrap();
    write_chat(temp.path(), Path::new("/w/one"), "c1", &[user("hi")]);
    write_chat(temp.path(), Path::new("/w/two"), "c2", &[]);
    assert!(has_chat(temp.path(), "c1"));
    assert!(has_chat(temp.path(), "c2"));
    for id in ["nope", "", "../c1", "a/c1", "a\\c1", "c:1"] {
        assert!(!has_chat(temp.path(), id), "{id:?}");
    }
}

// Only `.jsonl` files are chats.
#[test]
fn other_files_in_a_project_folder_are_not_chats() {
    let temp = tempfile::tempdir().unwrap();
    let dir = Path::new("/work/demo");
    let path = write_chat(temp.path(), dir, "real", &[user("hi")]);
    fs::copy(&path, path.with_file_name("notes.txt")).unwrap();
    let ids: Vec<_> = (list_chats(temp.path(), dir).into_iter())
        .map(|c| c.id)
        .collect();
    assert_eq!(ids, ["real"]);
}

// With no message to show, the folder is the first user line's.
#[test]
fn an_untitled_chat_keeps_its_first_folder() {
    let temp = tempfile::tempdir().unwrap();
    let output = |cwd: &str| {
        json!({"type":"user","cwd":cwd,"message":{"role":"user",
            "content":"<local-command-stdout>done</local-command-stdout>"}})
    };
    write_chat(
        temp.path(),
        Path::new("/w"),
        "out",
        &[output("/first"), output("/later")],
    );
    let chat = find_chat(temp.path(), "out").unwrap();
    assert_eq!(chat.cwd, Some(PathBuf::from("/first")));
}

// A parent chain that loops ends; it does not spin forever.
#[test]
fn a_parent_loop_ends_the_walk() {
    let temp = tempfile::tempdir().unwrap();
    let path = write_chat(
        temp.path(),
        Path::new("/w"),
        "loop",
        &[
            json!({"type":"user","uuid":"u1","parentUuid":"u2",
                   "message":{"role":"user","content":"one"}}),
            json!({"type":"assistant","uuid":"u2","parentUuid":"u1",
                   "message":{"content":[{"type":"text","text":"two"}]}}),
        ],
    );
    assert_eq!(
        load_transcript(&path).unwrap(),
        [Entry::User("one".into()), Entry::Text("two".into())]
    );
}

// Lone surrogate escapes are replaced; every other escape, paired
// surrogates and an escaped backslash before hex digits are kept.
#[test]
fn only_lone_surrogate_escapes_are_replaced() {
    let temp = tempfile::tempdir().unwrap();
    let path = temp.path().join("chat.jsonl");
    let line = r#"{"type":"user","message":{"role":"user","content":"a\"b\\c\n \u00e9 \ud83d\ude00 \\d800 \ud83dxudc00 \ud83d end"}}"#;
    fs::write(&path, format!("{line}\n")).unwrap();
    let want = "a\"b\\c\n \u{e9} \u{1F600} \\d800 \u{fffd}xudc00 \u{fffd} end";
    assert_eq!(load_transcript(&path).unwrap(), [Entry::User(want.into())]);
}

#[test]
fn the_context_ignores_subagents_and_empty_usage() {
    let temp = tempfile::tempdir().unwrap();
    let answer = |tokens: u64, side: bool| {
        json!({"type":"assistant","isSidechain":side,"message":{"content":[],
               "usage":{"input_tokens":tokens}}})
    };
    let empty = json!({"type":"assistant","message":{"content":[],"usage":{}}});
    let path = write_chat(
        temp.path(),
        Path::new("/w"),
        "c",
        &[user("hi"), answer(100, false), answer(999, true), empty],
    );
    assert_eq!(last_context(&path), Some(100));
}

fn note(task: &str) -> String {
    format!(
        "<task-notification>\n<task-id>{task}</task-id>\n<status>completed</status>\n\
         <summary>s</summary>\n</task-notification>"
    )
}

// A tool result's line is a tool result, even with a note beside it.
#[test]
fn a_tool_result_line_is_not_read_for_task_notes() {
    let temp = tempfile::tempdir().unwrap();
    let path = write_chat(
        temp.path(),
        Path::new("/w"),
        "t",
        &[json!({"type":"user","message":{"role":"user","content":[
            {"type":"text","text":note("a")},
            {"type":"tool_result","tool_use_id":"t1","content":"out"}
        ]}})],
    );
    assert_eq!(
        load_transcript(&path).unwrap(),
        [Entry::ToolResult {
            id: "t1".into(),
            output: "out".into(),
            is_error: false,
        }]
    );
}

#[test]
fn wrapped_text_alone_is_nothing_and_images_alone_are_an_image() {
    let temp = tempfile::tempdir().unwrap();
    let entries = |id: &str, content: serde_json::Value| {
        let line = json!({"type":"user","message":{"role":"user","content":content}});
        load_transcript(&write_chat(temp.path(), Path::new("/w"), id, &[line])).unwrap()
    };
    let wrapped = json!([{"type":"text","text":"<system-reminder>x</system-reminder>"}]);
    assert!(entries("wrapped", wrapped).is_empty());
    let image = json!([{"type":"image","source":{}}]);
    assert_eq!(entries("image", image), [Entry::User("[image]".into())]);
    // Command tags with more after them are the user's text.
    let more = json!("<command-name>/x</command-name> and more words");
    assert_eq!(
        entries("more", more),
        [Entry::User("and more words".into())]
    );
}

// `since` is inclusive: a reply at that very millisecond counts.
#[test]
fn a_reply_at_the_since_time_counts() {
    let temp = tempfile::tempdir().unwrap();
    let at = "2026-12-18T00:00:00Z";
    write_chat(
        temp.path(),
        Path::new("/w"),
        "a",
        &[reply("m1", at, "opus", 1)],
    );
    let rows = usage(temp.path(), rfc3339_ms(at)).unwrap();
    assert_eq!(rows.len(), 1);
}
