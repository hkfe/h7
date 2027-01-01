//! Moves with agents that H7 runs for the thread, over `logins.rs`.

use super::*;

impl Shop {
    async fn child(&mut self, prompt: &str) -> Address {
        let at = self.at.clone();
        let spawn = ThreadMsg::Spawn(SpawnChild {
            kind: ThreadKind::Agent,
            id: "x".into(),
            title: "tests".into(),
            backend: "agent".into(),
            model: None,
            prompt: prompt.into(),
            ask: ChildAsk::default(),
        });
        let ThreadReply::Spawned { child, .. } = self.rig.call(&at, spawn).await else {
            panic!("a child")
        };
        for _ in 0..500 {
            let kinds = self.rig.kinds(&child).await;
            if kinds.iter().any(|k| k == "thread.turn_started") {
                return child;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        panic!("the child never ran");
    }

    async fn moves_within(&mut self, to: &str, tries: usize) -> Answer<(bool, Vec<String>)> {
        let mut got = self.use_account(to, &[]).await;
        let at = self.at.clone();
        for _ in 0..tries {
            if got.is_ok() && self.on().await == to {
                return Ok(yes(true));
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            match &got {
                // It waits, and looks again with each letter.
                Ok(_) => _ = self.rig.call(&at, ThreadMsg::Status).await,
                Err(_) => got = self.use_account(to, &[]).await,
            }
        }
        got
    }
}

#[tokio::test]
async fn an_agent_cut_by_a_dead_server_does_not_block_for_ever() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    let child = s.child("hang").await;
    let at = s.at.clone();
    // The server dies: neither actor stops its process or says anything.
    for one in [&child, &at] {
        s.rig.kernel.park(one).await.unwrap();
    }
    // Both wake as after a start.
    s.rig.call(&child, ThreadMsg::Status).await;
    let got = s.moves_within(work.id.as_str(), 20).await;
    assert_eq!(got.map_err(|e| e.message), Ok(yes(true)));
}

#[tokio::test]
async fn an_agent_that_was_closed_does_not_block_for_ever() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    let child = s.child("hang").await;
    let at = std::mem::replace(&mut s.at, child);
    let grant = s.rig.grant.clone();
    s.ask_as(grant, "close", t::CloseRequest::default())
        .await
        .unwrap();
    s.at = at;
    let got = s.moves_within(work.id.as_str(), 20).await;
    assert_eq!(got.map_err(|e| e.message), Ok(yes(true)));
}

#[tokio::test]
async fn an_agent_that_was_interrupted_lets_the_thread_go() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut s = shop(&home, "agent").await;
    let child = s.child("hang").await;
    s.rig.call(&child, ThreadMsg::Interrupt).await;
    let got = s.moves_within(work.id.as_str(), 40).await;
    assert_eq!(got.map_err(|e| e.message), Ok(yes(true)));
    assert_eq!(s.state(&child).await.login(), "agent");
}

/// The server dies while an agent's program starts: its log ends before the
/// prompt, which was only in memory.
#[tokio::test]
async fn an_agent_whose_prompt_was_lost_does_not_block_for_ever() {
    let home = home();
    let work = home.add("agent", "Work");
    let mut first = shop(&home, "agent").await;
    let child = first.child("hang").await;
    let mut s = shop(&home, "agent").await;
    assert_eq!(s.at, first.at);
    let store: Arc<dyn ActorStore> = Arc::new(s.rig.store.logs().clone());
    for at in [&first.at, &child] {
        let genesis = h7_kernel::genesis_hash(at);
        let logs = first.rig.store.logs();
        let CatchUp::Entries { entries, .. } = logs.catch_up(at, 0, genesis, 999).await.unwrap()
        else {
            panic!("entries")
        };
        // The new server's thread has its own `thread.created`.
        let skip = usize::from(*at == first.at);
        for e in entries.iter().skip(skip) {
            if e.entry.kind == "thread.user_message" {
                break;
            }
            let e = NewEntry::new(at.clone(), &*e.entry.kind, e.entry.payload.clone());
            store.append(at, &e).await.unwrap();
        }
    }
    s.rig.kernel.park(&s.at).await.unwrap();
    let kinds = s.rig.kinds(&child).await;
    let got = s.moves_within(work.id.as_str(), 40).await;
    assert_eq!(got.map_err(|e| e.message), Ok(yes(true)), "{kinds:?}");
}
