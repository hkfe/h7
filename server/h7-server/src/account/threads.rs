//! Which threads are on a login, read from the logs on disk: a server may
//! be running or not. Nothing is written. A log that cannot be read is
//! left out; the numbers only inform.

use std::path::Path;

use h7_kernel::Address;
use h7_store::StoreConfig;
use h7_store::frame::{ChainStart, read_header, scan_file};
use h7_threads::facts::SchemaFacts;
use h7_threads::state::ThreadState;

/// Entries held in memory at a time.
const BATCH: usize = 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) struct OnLogin {
    pub(super) threads: usize,
    /// Threads that were started by another thread, and cannot move.
    pub(super) agents: usize,
    /// Of both, those whose log ends inside a turn.
    pub(super) turns: usize,
}

pub(super) fn on_login(home: &Path, id: &str) -> OnLogin {
    let mut found = OnLogin::default();
    let logs = std::fs::read_dir(StoreConfig::new(home).logs_dir());
    for file in logs.into_iter().flatten().flatten() {
        let path = file.path();
        if path.extension().is_none_or(|e| e != "log") {
            continue;
        }
        let Some(state) = last_state(&path) else {
            continue;
        };
        let Some(created) = state.created.as_ref().filter(|c| !c.mirrored) else {
            continue;
        };
        if state.backend() != id {
            continue;
        }
        if created.parent.is_some() {
            found.agents += 1;
        } else {
            found.threads += 1;
        }
        found.turns += usize::from(state.turn_open);
    }
    found
}

/// The thread as its log leaves it.
fn last_state(log: &Path) -> Option<ThreadState> {
    let header = read_header(log).ok()??;
    let me: Address = header.address.parse().ok()?;
    let mut state = ThreadState::new(&me);
    let (mut at, mut start) = (header.len, ChainStart::genesis(&me));
    loop {
        let scan = scan_file(log, at, None, start, Some(start.seq), BATCH).ok()?;
        for e in &scan.entries {
            state.apply(&me, &e.entry, e.hash, &SchemaFacts);
        }
        if !scan.limited || scan.entries.is_empty() {
            return Some(state);
        }
        (at, start) = (scan.end, scan.head);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_services_api::pb::thread::{BackendSwappedEvent, CreatedEvent};
    use h7_store::log::{LogOptions, LogStore, NewEntry};
    use h7_threads::kinds::{backend, thread};
    use prost::Message;

    async fn write(logs: &LogStore, name: &str, entries: Vec<(&str, Vec<u8>)>) {
        let me: Address = format!("h7://o/n/thread/{name}").parse().unwrap();
        for (kind, payload) in entries {
            let entry = NewEntry::new(me.clone(), kind, payload);
            logs.append(&me, entry).await.unwrap();
        }
    }

    fn created(id: &str, parent: Option<&str>, mirrored: bool) -> (&'static str, Vec<u8>) {
        let event = CreatedEvent {
            backend: id.to_owned(),
            cwd: "/w".to_owned(),
            parent: parent.map(|p| format!("h7://o/n/thread/{p}")),
            mirrored: Some(mirrored),
            ..CreatedEvent::default()
        };
        (thread::CREATED, event.encode_to_vec())
    }

    fn swapped(from: &str, to: &str) -> (&'static str, Vec<u8>) {
        let event = BackendSwappedEvent {
            from: from.to_owned(),
            backend: to.to_owned(),
            ..BackendSwappedEvent::default()
        };
        (thread::BACKEND_SWAPPED, event.encode_to_vec())
    }

    #[tokio::test]
    async fn threads_are_counted_where_their_log_leaves_them() {
        const WORK: &str = "claude.k7fm2q9x";
        let home = tempfile::tempdir().unwrap();
        assert_eq!(on_login(home.path(), WORK), OnLogin::default());
        let cfg = StoreConfig::new(home.path());
        let dir = cfg.logs_dir();
        let logs = LogStore::open(&dir, LogOptions::from(&cfg)).unwrap();
        let turn = (backend::TURN_STARTED, b"{}".to_vec());
        write(&logs, "a", vec![created(WORK, None, false), turn.clone()]).await;
        // More than one read of the log.
        let mut long = vec![created("claude", None, false)];
        long.extend((0..BATCH + 10).map(|_| ("other.kind", Vec::new())));
        long.push(swapped("claude", WORK));
        write(&logs, "b", long).await;
        write(
            &logs,
            "left",
            vec![created(WORK, None, false), swapped(WORK, "claude")],
        )
        .await;
        write(&logs, "main", vec![created("claude", None, false), turn]).await;
        write(&logs, "child", vec![created(WORK, Some("a"), false)]).await;
        write(&logs, "inside", vec![created(WORK, Some("a"), true)]).await;
        logs.flush_all().await.unwrap();
        // A log nobody can read does not hide the others.
        std::fs::write(dir.join("broken.log"), "not a log at all").unwrap();
        let want = OnLogin {
            threads: 2,
            agents: 1,
            turns: 1,
        };
        // The server still has the logs open.
        assert_eq!(on_login(home.path(), WORK), want);
    }
}
