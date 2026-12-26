#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_identity::Level;
use h7_kernel::Address;
use h7_services_api::pb::storage as s;
use h7_services_host::own_log::read_all;
use h7_services_host::testing::{TestEnv, unary};
use h7_services_host::{CallCtx, Hosted};
use h7_svc_storage::{MAX_VALUE, Storage};
use prost::Message;

async fn call<R: Message + Default>(
    svc: &Storage,
    ctx: &CallCtx,
    method: &str,
    req: impl Message,
) -> Result<R, String> {
    unary(svc.dispatch(ctx, method, &req.encode_to_vec()))
        .await
        .map(|b| R::decode(b.as_slice()).unwrap())
        .map_err(|e| e.code)
}

async fn set(svc: &Storage, ctx: &CallCtx, key: &str, value: &[u8]) -> Result<s::SetReply, String> {
    call(
        svc,
        ctx,
        "set",
        s::SetRequest {
            key: key.into(),
            value: value.to_vec(),
        },
    )
    .await
}

async fn get(svc: &Storage, ctx: &CallCtx, key: &str) -> Result<Option<Vec<u8>>, String> {
    call::<s::GetReply>(svc, ctx, "get", s::GetRequest { key: key.into() })
        .await
        .map(|r| r.value)
}

async fn keys(svc: &Storage, ctx: &CallCtx) -> Vec<String> {
    call::<s::KeysReply>(svc, ctx, "keys", s::KeysRequest { prefix: None })
        .await
        .unwrap()
        .keys
}

async fn usage(svc: &Storage, ctx: &CallCtx) -> (u32, u64) {
    let u: s::UsageReply = call(svc, ctx, "usage", s::UsageRequest {}).await.unwrap();
    (u.keys, u.bytes)
}

fn plugin(env: &TestEnv, name: &str) -> CallCtx {
    env.ctx(name, env.limits(Level::I1, &["*"], false))
}

fn log_of(env: &TestEnv, name: &str) -> Address {
    env.node
        .child("svc", "storage")
        .unwrap()
        .child("store", name)
        .unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_keeps_its_own_data() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Storage::new(store.clone());
    let notes = env.ctx("plugin/notes/agent/1", env.limits(Level::I1, &["*"], false));
    let other = env.ctx("plugin/other", env.limits(Level::I1, &["*"], false));
    call::<s::SetReply>(
        &svc,
        &notes,
        "set",
        s::SetRequest {
            key: "a/1".into(),
            value: b"one".to_vec(),
        },
    )
    .await
    .unwrap();
    call::<s::SetReply>(
        &svc,
        &notes,
        "set",
        s::SetRequest {
            key: "a/2".into(),
            value: b"two".to_vec(),
        },
    )
    .await
    .unwrap();
    call::<s::SetReply>(
        &svc,
        &notes,
        "set",
        s::SetRequest {
            key: "b".into(),
            value: b"x".to_vec(),
        },
    )
    .await
    .unwrap();
    let got: s::GetReply = call(&svc, &notes, "get", s::GetRequest { key: "a/1".into() })
        .await
        .unwrap();
    assert_eq!(got.value.as_deref(), Some(&b"one"[..]));
    assert!(
        call::<s::GetReply>(&svc, &other, "get", s::GetRequest { key: "a/1".into() })
            .await
            .unwrap()
            .value
            .is_none(),
        "stores are per plugin"
    );
    let keys: s::KeysReply = call(
        &svc,
        &notes,
        "keys",
        s::KeysRequest {
            prefix: Some("a/".into()),
        },
    )
    .await
    .unwrap();
    assert_eq!(keys.keys, ["a/1", "a/2"]);
    assert!(
        call::<s::RemoveReply>(
            &svc,
            &notes,
            "remove",
            s::RemoveRequest { key: "a/1".into() }
        )
        .await
        .unwrap()
        .removed
    );
    let usage: s::UsageReply = call(&svc, &notes, "usage", s::UsageRequest {})
        .await
        .unwrap();
    assert_eq!((usage.keys, usage.bytes), (2, 3 + 3 + 1 + 1));
    let fresh = Storage::new(store);
    let keys: s::KeysReply = call(&fresh, &notes, "keys", s::KeysRequest { prefix: None })
        .await
        .unwrap();
    assert_eq!(keys.keys, ["a/2", "b"], "the log is the state");
}

#[tokio::test(flavor = "multi_thread")]
async fn owners_keys_and_quotas() {
    let env = TestEnv::new();
    let svc = Storage::new(env.store());
    let thread = env.i1(&["storage:read", "storage:write"]);
    assert_eq!(
        call::<s::GetReply>(&svc, &thread, "get", s::GetRequest { key: "a".into() })
            .await
            .unwrap_err(),
        "h7/storage_no_owner"
    );
    let notes = env.ctx("plugin/notes", env.limits(Level::I1, &["*"], false));
    assert_eq!(
        call::<s::SetReply>(
            &svc,
            &notes,
            "set",
            s::SetRequest {
                key: String::new(),
                value: vec![]
            }
        )
        .await
        .unwrap_err(),
        "h7/storage_bad_key"
    );
    let big = vec![0u8; usize::try_from(MAX_VALUE).unwrap() + 1];
    assert_eq!(
        call::<s::SetReply>(
            &svc,
            &notes,
            "set",
            s::SetRequest {
                key: "big".into(),
                value: big
            }
        )
        .await
        .unwrap_err(),
        "h7/storage_quota"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_derived_map_is_rebuilt_from_the_log() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Storage::new(store.clone());
    let notes = plugin(&env, "plugin/notes");
    set(&svc, &notes, "a", b"1").await.unwrap();
    assert_eq!(keys(&svc, &notes).await, ["a"]);
    let old = store
        .index()
        .state("storage/notes")
        .unwrap()
        .expect("a read saves the derived map");
    set(&svc, &notes, "b", b"2").await.unwrap();
    set(&svc, &notes, "c", b"3").await.unwrap();

    store.index().put_state("storage/notes", &old).unwrap();
    assert_eq!(
        keys(&Storage::new(store.clone()), &notes).await,
        ["a", "b", "c"],
        "a stale map catches up"
    );

    store.index().put_state("storage/notes", b"junk").unwrap();
    let fresh = Storage::new(store.clone());
    assert_eq!(
        keys(&fresh, &notes).await,
        ["a", "b", "c"],
        "an unreadable map is refolded from the log"
    );
    assert_eq!(
        get(&fresh, &notes, "b").await.unwrap().as_deref(),
        Some(&b"2"[..])
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn the_quota_covers_all_keys_and_a_refused_write_keeps_the_old_value() {
    let env = TestEnv::new();
    let svc = Storage::with_limits(env.store(), 64, 100);
    let notes = plugin(&env, "plugin/notes");
    set(&svc, &notes, "a", &[1; 40]).await.unwrap();
    set(&svc, &notes, "b", &[2; 40]).await.unwrap();
    assert_eq!(usage(&svc, &notes).await, (2, 82));

    assert_eq!(
        set(&svc, &notes, "v", &[0; 65]).await.unwrap_err(),
        "h7/storage_quota",
        "one value is at most max_value"
    );
    assert_eq!(
        set(&svc, &notes, "c", &[3; 20]).await.unwrap_err(),
        "h7/storage_quota",
        "82 + 21 is over 100"
    );
    assert_eq!(get(&svc, &notes, "c").await.unwrap(), None);
    assert_eq!(
        set(&svc, &notes, "a", &[4; 60]).await.unwrap_err(),
        "h7/storage_quota",
        "82 - 41 + 61 is over 100"
    );
    assert_eq!(
        get(&svc, &notes, "a").await.unwrap().as_deref(),
        Some(&[1u8; 40][..]),
        "a refused write keeps the old value"
    );
    assert_eq!(usage(&svc, &notes).await, (2, 82));

    assert_eq!(set(&svc, &notes, "a", &[5; 10]).await.unwrap().size, 10);
    assert_eq!(
        usage(&svc, &notes).await,
        (2, 52),
        "a shorter value frees room"
    );
    set(&svc, &notes, "c", &[3; 20]).await.unwrap();

    let other = plugin(&env, "plugin/other");
    assert_eq!(usage(&svc, &other).await, (0, 0), "the quota is per plugin");

    assert_eq!(
        get(&svc, &notes, &"k".repeat(257)).await.unwrap_err(),
        "h7/storage_bad_key"
    );
    assert_eq!(get(&svc, &notes, &"k".repeat(256)).await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn remove_of_a_missing_key_appends_nothing() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Storage::new(store.clone());
    let notes = plugin(&env, "plugin/notes");
    let log = log_of(&env, "notes");
    let (before, _) = store.logs().head(&log).await.unwrap();
    assert!(
        !call::<s::RemoveReply>(
            &svc,
            &notes,
            "remove",
            s::RemoveRequest { key: "nope".into() }
        )
        .await
        .unwrap()
        .removed
    );
    assert_eq!(store.logs().head(&log).await.unwrap().0, before);
    set(&svc, &notes, "nope", b"1").await.unwrap();
    assert!(
        call::<s::RemoveReply>(
            &svc,
            &notes,
            "remove",
            s::RemoveRequest { key: "nope".into() }
        )
        .await
        .unwrap()
        .removed
    );
    assert_eq!(store.logs().head(&log).await.unwrap().0, before + 2);
    assert_eq!(get(&svc, &notes, "nope").await.unwrap(), None);
}

#[tokio::test(flavor = "multi_thread")]
async fn concurrent_writes_hold_the_quota() {
    let env = TestEnv::new();
    let svc = Arc::new(Storage::with_limits(env.store(), 10, 25));
    let notes = plugin(&env, "plugin/notes");
    let mut tasks = Vec::new();
    for i in 0..10 {
        let (svc, ctx) = (Arc::clone(&svc), notes.clone());
        tasks.push(tokio::spawn(async move {
            set(&svc, &ctx, &format!("k{i}"), &[7; 10]).await
        }));
    }
    let mut ok = 0;
    for t in tasks {
        match t.await.unwrap() {
            Ok(_) => ok += 1,
            Err(code) => assert_eq!(code, "h7/storage_quota"),
        }
    }
    assert_eq!(ok, 2, "two 12-byte entries fit in 25, a third does not");
    assert_eq!(usage(&svc, &notes).await, (2, 24));
}

#[tokio::test(flavor = "multi_thread")]
async fn entries_carry_caller_cause_and_taint() {
    let env = TestEnv::new();
    let store = env.store();
    let svc = Storage::new(store.clone());
    let notes = plugin(&env, "plugin/notes");
    set(&svc, &notes, "a", b"1").await.unwrap();
    call::<s::RemoveReply>(&svc, &notes, "remove", s::RemoveRequest { key: "a".into() })
        .await
        .unwrap();
    let entries = read_all(&store, &log_of(&env, "notes"), 10).await.unwrap();
    let kinds: Vec<&str> = entries.iter().map(|e| e.entry.kind.as_str()).collect();
    assert_eq!(kinds, ["storage.stored", "storage.removed"]);
    for e in &entries {
        assert_eq!(e.entry.actor, *notes.caller());
        assert_eq!(e.entry.cause, Some(notes.msg_id()));
        assert_eq!(e.entry.taint, notes.taint().bits());
        assert_ne!(e.entry.taint, 0, "a plugin's writes carry PLUGIN");
    }
    let stored = s::StoredEvent::decode(entries[0].entry.payload.as_ref()).unwrap();
    assert_eq!(
        (stored.key.as_str(), stored.value.as_slice()),
        ("a", &b"1"[..])
    );
}
