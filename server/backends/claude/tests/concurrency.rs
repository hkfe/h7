//! Chat lists racing Claude Code appending to a chat. The title cache is
//! shared by every caller in the process; whatever the interleaving, a
//! caller never sees a title go back to an older one, and once the writes
//! stop the list shows the last one.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use h7_backend_claude::history::{find_chat, list_chats, list_folder_chats, project_key};

const NAMES: u32 = 200;

fn title_line(n: u32) -> String {
    format!("{{\"type\":\"custom-title\",\"customTitle\":\"Name {n}\",\"sessionId\":\"s\"}}\n")
}

/// The number in a `Name N` title; 0 for the first message's title.
fn number(title: &str) -> u32 {
    title
        .strip_prefix("Name ")
        .map_or(0, |n| n.parse().unwrap())
}

// Thread stress with real file IO: nightly. The rule stays in layer 1 as
// cache::a_value_is_served_only_for_the_stamp_it_was_read_at, and in the
// loom models (nightly, `--cfg h7_loom`).
#[test]
#[ignore = "nightly"]
fn titles_never_go_back_while_a_chat_grows() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join(".claude");
    let cwd = temp.path().join("work");
    let project = claude.join("projects").join(project_key(&cwd));
    fs::create_dir_all(&project).unwrap();
    let path = project.join("grow.jsonl");
    fs::write(
        &path,
        "{\"type\":\"user\",\"message\":{\"role\":\"user\",\"content\":\"start\"},\"cwd\":\"/w\"}\n",
    )
    .unwrap();
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for reader in 0..8 {
            let (claude, cwd, done) = (&claude, &cwd, &done);
            scope.spawn(move || {
                let mut last = 0;
                while !done.load(Ordering::SeqCst) {
                    let title = match reader % 3 {
                        0 => find_chat(claude, "grow").unwrap().title,
                        1 => list_chats(claude, cwd)[0].title.clone(),
                        _ => list_folder_chats(claude, cwd)[0].title.clone(),
                    };
                    let n = number(&title);
                    assert!(n >= last, "reader {reader}: title went from {last} to {n}");
                    last = n;
                }
            });
        }
        let mut file = fs::File::options().append(true).open(&path).unwrap();
        for n in 1..=NAMES {
            file.write_all(title_line(n).as_bytes()).unwrap();
            file.flush().unwrap();
        }
        done.store(true, Ordering::SeqCst);
    });
    let last = format!("Name {NAMES}");
    assert_eq!(find_chat(&claude, "grow").unwrap().title, last);
    assert_eq!(list_chats(&claude, &cwd)[0].title, last);
    assert_eq!(list_folder_chats(&claude, &cwd)[0].title, last);
}

// Many chats listed by many threads at once: every thread sees every
// chat with its own title, the same as one thread alone.
#[test]
#[cfg_attr(miri, ignore = "many threads of file IO: too slow under miri")]
fn parallel_lists_agree_with_a_single_list() {
    let temp = tempfile::tempdir().unwrap();
    let claude = temp.path().join(".claude");
    let cwd = temp.path().join("work");
    let project = claude.join("projects").join(project_key(&cwd));
    fs::create_dir_all(&project).unwrap();
    for i in 0..40 {
        let text = format!(
            "{{\"type\":\"user\",\"message\":{{\"role\":\"user\",\"content\":\"chat {i}\"}}}}\n"
        );
        fs::write(project.join(format!("c{i}.jsonl")), text).unwrap();
    }
    let titles = |claude: &Path, cwd: &Path| {
        let mut titles: Vec<_> = list_chats(claude, cwd)
            .into_iter()
            .map(|c| (c.id, c.title))
            .collect();
        titles.sort();
        titles
    };
    let alone = titles(&claude, &cwd);
    assert_eq!(alone.len(), 40);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..16)
            .map(|_| scope.spawn(|| titles(&claude, &cwd)))
            .collect();
        for handle in handles {
            assert_eq!(handle.join().unwrap(), alone);
        }
    });
}
