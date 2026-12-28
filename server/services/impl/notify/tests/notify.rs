#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::sync::Arc;

use h7_identity::Level;
use h7_services_api::pb::notify as n;
use h7_services_host::Hosted;
use h7_services_host::testing::{TestEnv, unary};
use h7_svc_notify::Notify;
use prost::Message;

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_note_reaches_the_notifier() {
    let env = TestEnv::new();
    let file = env.home().join("notes.jsonl");
    let svc = Notify::new(Arc::new(h7_notify::Sink(file.clone())));
    let ctx = env.ctx(
        "plugin/notes",
        env.limits(Level::I1, &["notify:send"], false),
    );
    let req = n::SendRequest {
        title: "Done".into(),
        body: "the build passed".into(),
        tag: Some("build".into()),
        urgency: Some("critical".into()),
    };
    let r = n::SendReply::decode(
        unary(svc.dispatch(&ctx, "send", &req.encode_to_vec()))
            .await
            .unwrap()
            .as_slice(),
    )
    .unwrap();
    assert!(r.shown);
    let text = std::fs::read_to_string(&file).unwrap();
    let line: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(
        (
            line["title"].as_str(),
            line["plugin"].as_str(),
            line["tag"].as_str()
        ),
        (Some("Done"), Some("notes"), Some("build"))
    );
    assert_eq!(line["urgency"].as_str(), Some("critical"));
    let bad = n::SendRequest {
        urgency: Some("loud".into()),
        ..req.clone()
    };
    assert_eq!(
        unary(svc.dispatch(&ctx, "send", &bad.encode_to_vec()))
            .await
            .unwrap_err()
            .code,
        "h7/notify_bad_urgency"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn no_urgency_is_normal_and_an_empty_tag_is_dropped() {
    let env = TestEnv::new();
    let file = env.home().join("notes.jsonl");
    let svc = Notify::new(Arc::new(h7_notify::Sink(file.clone())));
    let ctx = env.ctx(
        "plugin/notes",
        env.limits(Level::I1, &["notify:send"], false),
    );
    let req = n::SendRequest {
        title: "Hi".into(),
        body: String::new(),
        tag: Some(String::new()),
        urgency: None,
    };
    unary(svc.dispatch(&ctx, "send", &req.encode_to_vec()))
        .await
        .unwrap();
    let text = std::fs::read_to_string(&file).unwrap();
    let line: serde_json::Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
    assert_eq!(line["urgency"].as_str(), Some("normal"));
    assert!(line.get("tag").is_none(), "{line}");
}

struct Refuses;

impl h7_notify::Notifier for Refuses {
    fn show(&self, _: &h7_notify::Note) -> Result<(), String> {
        Err("no notification daemon".into())
    }
    fn describe(&self) -> String {
        "refuses".into()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_notifier_failure_is_notify_failed() {
    let env = TestEnv::new();
    let svc = Notify::new(Arc::new(Refuses));
    let ctx = env.ctx(
        "plugin/notes",
        env.limits(Level::I1, &["notify:send"], false),
    );
    let req = n::SendRequest {
        title: "Hi".into(),
        body: String::new(),
        tag: None,
        urgency: None,
    };
    let e = unary(svc.dispatch(&ctx, "send", &req.encode_to_vec()))
        .await
        .unwrap_err();
    assert_eq!(e.code, "h7/notify_failed");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tag_is_trimmed_cleaned_and_cut() {
    let env = TestEnv::new();
    let file = env.home().join("notes.jsonl");
    let svc = Notify::new(Arc::new(h7_notify::Sink(file.clone())));
    let ctx = env.ctx(
        "plugin/notes",
        env.limits(Level::I1, &["notify:send"], false),
    );
    for tag in ["   ", "\u{7}\n", " a\u{1b}b ", &"x".repeat(200)] {
        let req = n::SendRequest {
            title: "Hi".into(),
            body: String::new(),
            tag: Some(tag.to_owned()),
            urgency: None,
        };
        unary(svc.dispatch(&ctx, "send", &req.encode_to_vec()))
            .await
            .unwrap();
    }
    let text = std::fs::read_to_string(&file).unwrap();
    let tags: Vec<Option<String>> = text
        .lines()
        .map(|l| {
            let v: serde_json::Value = serde_json::from_str(l).unwrap();
            v.get("tag").and_then(|t| t.as_str()).map(str::to_owned)
        })
        .collect();
    assert_eq!(
        tags,
        [
            None,
            None,
            Some("ab".to_owned()),
            Some("x".repeat(h7_svc_notify::MAX_TAG))
        ]
    );
}

/// Blocks every `show` until `open` is called, counting the callers inside.
#[derive(Default)]
struct Gate {
    state: std::sync::Mutex<(usize, bool)>,
    changed: std::sync::Condvar,
}

impl Gate {
    fn inside(&self) -> usize {
        self.state.lock().unwrap().0
    }
    fn open(&self) {
        self.state.lock().unwrap().1 = true;
        self.changed.notify_all();
    }
}

impl h7_notify::Notifier for Gate {
    fn show(&self, _: &h7_notify::Note) -> Result<(), String> {
        let mut state = self.state.lock().unwrap();
        state.0 += 1;
        while !state.1 {
            state = self.changed.wait(state).unwrap();
        }
        Ok(())
    }
    fn describe(&self) -> String {
        "gate".into()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_hung_notifier_holds_at_most_max_waiting_threads() {
    use h7_svc_notify::MAX_WAITING;
    let env = TestEnv::new();
    let gate = Arc::new(Gate::default());
    let svc = Notify::new(gate.clone());
    let ctx = env.ctx(
        "plugin/notes",
        env.limits(Level::I1, &["notify:send"], false),
    );
    let req = n::SendRequest {
        title: "Hi".into(),
        body: String::new(),
        tag: None,
        urgency: None,
    }
    .encode_to_vec();
    let stuck: Vec<_> = (0..MAX_WAITING)
        .map(|_| unary(svc.dispatch(&ctx, "send", &req)))
        .collect();
    let check = async {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while gate.inside() < MAX_WAITING {
            assert!(
                std::time::Instant::now() < deadline,
                "notes never reached the notifier"
            );
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
        let over = unary(svc.dispatch(&ctx, "send", &req)).await.unwrap_err();
        assert_eq!(over.code, "h7/notify_failed");
        assert_eq!(
            gate.inside(),
            MAX_WAITING,
            "the refused note never reached the notifier"
        );
        gate.open();
    };
    let (done, ()) = tokio::join!(futures_join_all(stuck), check);
    assert!(
        done.iter().all(Result::is_ok),
        "the waiting notes are shown once the notifier frees"
    );
    // The slots are free again.
    unary(svc.dispatch(&ctx, "send", &req)).await.unwrap();
    assert_eq!(gate.inside(), MAX_WAITING + 1);
}

/// Awaits every future concurrently, in one task (no `futures` crate).
async fn futures_join_all<F: std::future::Future>(futs: Vec<F>) -> Vec<F::Output> {
    let mut futs: Vec<_> = futs.into_iter().map(Box::pin).collect();
    let mut out: Vec<Option<F::Output>> = futs.iter().map(|_| None).collect();
    std::future::poll_fn(|cx| {
        let mut pending = false;
        for (f, slot) in futs.iter_mut().zip(out.iter_mut()) {
            if slot.is_none() {
                match f.as_mut().poll(cx) {
                    std::task::Poll::Ready(v) => *slot = Some(v),
                    std::task::Poll::Pending => pending = true,
                }
            }
        }
        if pending {
            std::task::Poll::Pending
        } else {
            std::task::Poll::Ready(())
        }
    })
    .await;
    out.into_iter().map(|v| v.unwrap()).collect()
}
