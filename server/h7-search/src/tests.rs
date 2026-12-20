use super::*;
use serde_json::json;
use std::io::Write;
use std::path::PathBuf;

fn chat(dir: &Path, id: &str, lines: &str) -> PathBuf {
    let project = dir.join("projects").join("work");
    fs::create_dir_all(&project).unwrap();
    let path = project.join(format!("{id}.jsonl"));
    fs::write(&path, lines).unwrap();
    path
}

fn user(text: &str) -> String {
    let line = json!({"type": "user", "message": {"content": text}});
    format!("{line}\n")
}

fn open(dir: &Path) -> Index {
    Index::open(&dir.join("index").join("chats.sqlite"), dir).unwrap()
}

#[test]
fn small_batches_resume_across_opens_and_search_returns_the_line_details() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let line = json!({
        "type": "user", "cwd": "/work", "uuid": "entry",
        "timestamp": "1970-01-01T00:00:01.234Z",
        "message": {"content": "meet at the café tomorrow"}
    });
    chat(root, "first", &format!("{line}\n{}", user("later")));
    chat(root, "second", &user("meet elsewhere"));
    let mut progress = open(root).stats().unwrap();
    assert!(!progress.done);
    for items in 1..=3 {
        let mut index = open(root);
        assert_eq!(index.stats().unwrap(), progress);
        progress = index.update(root, 1).unwrap();
        assert_eq!(progress.items, items);
        assert_eq!(progress.done, items == 3);
    }
    let index = open(root);
    assert_eq!(index.stats().unwrap(), progress);
    assert_eq!(progress.chats, 2);
    let hits = index.search("CAFE", 50).unwrap();
    assert_eq!(hits.len(), 1);
    let hit = &hits[0];
    assert_eq!(hit.chat_id, "first");
    assert_eq!(hit.cwd.as_deref(), Some("/work"));
    assert_eq!(hit.entry_id.as_deref(), Some("entry"));
    assert_eq!(hit.at_ms, Some(1234));
    assert_eq!(hit.role, "user");
    assert_eq!(hit.snippet, "meet at the [café] tomorrow");
    assert!(hit.score.is_finite());
    let prefix = index.search("  meet\tcaf  ", 50).unwrap();
    assert_eq!(prefix.len(), 1);
    assert_eq!(prefix[0].snippet, "[meet] at the [café] tomorrow");
    assert!(index.search("mee cafe", 50).unwrap().is_empty());
    // The chat id, cwd and entry id are returned but only text is indexed.
    for metadata in ["first", "work", "entry"] {
        assert!(index.search(metadata, 50).unwrap().is_empty());
    }
}

#[test]
fn punctuation_quotes_and_operators_are_never_query_syntax() {
    let dir = tempfile::tempdir().unwrap();
    chat(dir.path(), "chat", &user("salt AND pepper"));
    let mut index = open(dir.path());
    index.update(dir.path(), u64::MAX).unwrap();
    for query in ["", "  \t\n", "\0"] {
        assert!(index.search(query, 50).unwrap().is_empty());
    }
    for query in ["\"", "(", ")", "NEAR(", "*", "AND", "a\"b", "a\0b"] {
        index.search(query, 50).unwrap();
    }
    index.search("\"foo\" ( AND NEAR(*", 50).unwrap();
    assert_eq!(index.search("AND", 50).unwrap().len(), 1);
    assert!(index.search("salt OR pepper", 50).unwrap().is_empty());
}

#[test]
fn hits_are_ranked_and_limits_are_clamped() {
    let dir = tempfile::tempdir().unwrap();
    chat(dir.path(), "a", &user("rain or shine").repeat(201));
    chat(dir.path(), "b", &user("rain rain rain"));
    let mut index = open(dir.path());
    index.update(dir.path(), u64::MAX).unwrap();
    let hits = index.search("rain", usize::MAX).unwrap();
    assert_eq!(hits.len(), 200);
    assert_eq!(hits[0].chat_id, "b");
    assert!(hits[0].score < hits[1].score);
    let first = index.search("rain", 0).unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0], hits[0]);
}

#[test]
fn appends_shrinks_and_deletions_only_affect_the_changed_chat() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let path = chat(root, "a", &user("original message"));
    chat(root, "b", &user("untouched"));
    let mut index = open(root);
    assert_eq!(index.update(root, u64::MAX).unwrap().items, 2);
    fs::File::options()
        .append(true)
        .open(&path)
        .unwrap()
        .write_all(user("another").as_bytes())
        .unwrap();
    let progress = index.update(root, u64::MAX).unwrap();
    assert_eq!(progress.items, 3);
    assert_eq!(progress.chats, 2);
    assert_eq!(index.update(root, u64::MAX).unwrap(), progress);
    assert_eq!(index.search("original", 50).unwrap().len(), 1);
    assert_eq!(index.search("another", 50).unwrap().len(), 1);

    fs::write(&path, user("short")).unwrap();
    let progress = index.update(root, u64::MAX).unwrap();
    assert_eq!(progress.items, 2);
    assert_eq!(progress.chats, 2);
    assert!(index.search("original", 50).unwrap().is_empty());
    assert!(index.search("another", 50).unwrap().is_empty());
    assert_eq!(index.search("short", 50).unwrap().len(), 1);

    fs::remove_file(path).unwrap();
    let progress = index.update(root, u64::MAX).unwrap();
    assert_eq!(progress.items, 1);
    assert_eq!(progress.chats, 1);
    assert!(index.search("short", 50).unwrap().is_empty());
    assert_eq!(index.search("untouched", 50).unwrap()[0].chat_id, "b");
}

#[test]
fn cursor_documents_and_counts_commit_or_roll_back_together() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    chat(root, "chat", &(user("one") + &user("two")));
    let mut index = open(root);
    let first = index.update(root, 1).unwrap();
    let batch = h7_history::scan(root, None, 1).unwrap();
    let cursor = Some(batch.cursor);
    assert_eq!(meta(&index.conn, "cursor").unwrap(), cursor);
    index
        .conn
        .execute_batch(
            "CREATE TEMP TRIGGER fail_cursor BEFORE INSERT ON meta WHEN new.key = 'cursor'
             BEGIN SELECT raise(ABORT, 'cursor write failed'); END;",
        )
        .unwrap();
    assert!(index.update(root, 1).is_err());
    assert_eq!(meta(&index.conn, "cursor").unwrap(), cursor);
    assert_eq!(index.stats().unwrap(), first);
    assert!(index.search("two", 50).unwrap().is_empty());
    drop(index);
    let mut index = open(root);
    assert!(index.update(root, 1).unwrap().done);
    assert_eq!(index.search("two", 50).unwrap().len(), 1);
}

#[test]
fn an_unreadable_cursor_or_different_format_discards_the_old_index() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    chat(root, "chat", &(user("one") + &user("two")));
    let mut index = open(root);
    index.update(root, u64::MAX).unwrap();
    index
        .conn
        .execute("UPDATE meta SET value = 'bad' WHERE key = 'cursor'", [])
        .unwrap();
    let progress = index.update(root, 1).unwrap();
    assert_eq!(progress.items, 1);
    assert!(!progress.done);
    assert_eq!(index.search("one", 50).unwrap().len(), 1);
    assert!(index.search("two", 50).unwrap().is_empty());
    index
        .conn
        .execute("UPDATE meta SET value = '0' WHERE key = 'format'", [])
        .unwrap();
    drop(index);
    let mut index = open(root);
    assert_eq!(index.stats().unwrap().items, 0);
    assert!(index.search("one", 50).unwrap().is_empty());
    assert_eq!(index.update(root, u64::MAX).unwrap().items, 2);
}

#[test]
fn garbage_is_replaced_and_purge_removes_the_database_and_sidecars() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("chats.sqlite");
    fs::write(&path, b"not a database").unwrap();
    let index = Index::open(&path, dir.path()).unwrap();
    assert_eq!(index.stats().unwrap().items, 0);
    drop(index);
    let wal = dir.path().join("chats.sqlite-wal");
    let shm = dir.path().join("chats.sqlite-shm");
    fs::write(&wal, b"wal").unwrap();
    fs::write(&shm, b"shm").unwrap();
    purge(&path).unwrap();
    assert!(!path.exists() && !wal.exists() && !shm.exists());
    purge(&path).unwrap();
}

#[test]
fn another_claude_folder_never_sees_this_index() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let path = first.path().join("chats.sqlite");
    chat(first.path(), "mine", &user("private plans"));
    let mut index = Index::open(&path, first.path()).unwrap();
    index.update(first.path(), u64::MAX).unwrap();
    assert_eq!(index.search("private", 50).unwrap().len(), 1);
    drop(index);
    let index = Index::open(&path, second.path()).unwrap();
    assert!(index.search("private", 50).unwrap().is_empty());
    assert_eq!(index.stats().unwrap().items, 0);
}

#[test]
fn long_text_is_cut_and_nuls_are_spaces() {
    let dir = tempfile::tempdir().unwrap();
    let long = format!("needle {}", "-".repeat(100_000));
    chat(
        dir.path(),
        "a",
        &(user(&long) + &user("some\u{0}embedded salt")),
    );
    let mut index = open(dir.path());
    index.update(dir.path(), u64::MAX).unwrap();
    let hits = index.search("needle", 50).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(
        hits[0].snippet.chars().count() <= MAX_SNIPPET,
        "{}",
        hits[0].snippet.len()
    );
    let hits = index.search("salt", 50).unwrap();
    assert_eq!(hits[0].snippet, "some embedded [salt]");
    assert_eq!(kept_text(&"é".repeat(MAX_TEXT)).len(), MAX_TEXT);
}

#[test]
fn punctuation_terms_do_not_count() {
    let dir = tempfile::tempdir().unwrap();
    chat(dir.path(), "chat", &user("salt AND pepper"));
    let mut index = open(dir.path());
    index.update(dir.path(), u64::MAX).unwrap();
    assert_eq!(index.search("pep #", 50).unwrap().len(), 1);
    assert!(index.search("# ! ?", 50).unwrap().is_empty());
}

#[test]
fn corruption_is_recognised() {
    let error = Error::other(rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CORRUPT),
        None,
    ));
    assert!(is_corrupt(&error));
    assert!(!is_corrupt(&Error::other("busy")));
}
