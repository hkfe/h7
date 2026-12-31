#![allow(clippy::unwrap_used, clippy::expect_used)]

//! Declared commands and keys against the handlers a load registered
//! (contract spec 8.6): each mismatch is logged once per version, shown
//! in a notice and the `/plugin` row, and a declared command with no
//! handler is not run.

use crate::support;

use h7_kernel::budget::RestartPolicy;
use h7_kernel::notice::Notice;
use h7_services_api::pb::common::{Call, Reply, call::Target, reply};
use h7_services_api::pb::plugin::{CommandReply, CommandRequest};
use prost::Message;
use support::{addr, start_host, until};

const CODE: &str = "h7/plugin_command_unhandled";

fn raised(h: &support::Host) -> Vec<Notice> {
    (h.notices.0.lock().unwrap().iter())
        .filter(|n| n.code == CODE && n.addr == addr("unhandled"))
        .cloned()
        .collect()
}

fn starts(h: &support::Host) -> usize {
    (h.store.kinds(&addr("unhandled")).iter())
        .filter(|k| *k == "plugins.started")
        .count()
}

#[tokio::test(flavor = "multi_thread")]
async fn each_mismatch_is_logged_once_and_shown_in_the_notice_and_the_row() {
    let h = start_host(&["unhandled"], RestartPolicy::plugin()).await;
    let notice = until("the notice", || raised(&h).into_iter().next()).await;
    assert!(
        notice.detail.starts_with("unhandled: [commands.declared]"),
        "{}",
        notice.detail
    );
    assert!(notice.detail.ends_with("(and 3 more)"), "{}", notice.detail);

    let lines: Vec<String> = (h.host.log("unhandled").unwrap().into_iter())
        .map(|l| l.text)
        .filter(|t| t.starts_with(CODE))
        .collect();
    let has = |part: &str| lines.iter().any(|l| l.contains(part));
    // Declared with no handler, both kinds.
    assert!(
        has("[commands.declared] is declared but has no handler"),
        "{lines:?}"
    );
    assert!(
        has("[keys.mark] is declared but has no handler"),
        "{lines:?}"
    );
    // A handler with no declaration, both kinds.
    assert!(
        has("Input:Command(\"extra\") has no [commands.extra]"),
        "{lines:?}"
    );
    assert!(has("Input:Key(\"stray\") has no [keys.stray]"), "{lines:?}");
    // What agrees is not named.
    assert!(!has("both"), "{lines:?}");
    assert_eq!(lines.len(), 4, "{lines:?}");

    let row = h
        .host
        .list()
        .into_iter()
        .find(|p| p.name == "unhandled")
        .unwrap();
    assert_eq!((row.status.as_str(), row.code.as_str()), ("running", CODE));
    assert_eq!(row.message, notice.detail);
    assert!(!row.next.is_empty());

    // A reload of the same version finds the same. The start cleared the
    // notice, so it is raised again; the log is not written again.
    h.host.reload("unhandled").await.unwrap();
    until("the second start", || (starts(&h) == 2).then_some(())).await;
    until("the notice again", || (raised(&h).len() == 2).then_some(())).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(raised(&h).len(), 2);
    let again = (h.host.log("unhandled").unwrap().into_iter())
        .filter(|l| l.text.starts_with(CODE))
        .count();
    assert_eq!(again, 4);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_plugin_whose_handlers_match_raises_nothing() {
    let h = start_host(&["handled"], RestartPolicy::plugin()).await;
    until("started", || {
        h.store.last(&addr("handled"), "plugins.started")
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert!(
        !(h.notices.0.lock().unwrap().iter()).any(|n| n.code == CODE),
        "a plugin whose handlers match its manifest raises nothing"
    );
    let row = h
        .host
        .list()
        .into_iter()
        .find(|p| p.name == "handled")
        .unwrap();
    assert_eq!(row.code, "");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_declared_command_with_no_handler_does_not_run() {
    let h = start_host(&["unhandled"], RestartPolicy::plugin()).await;
    until("started", || {
        h.store.last(&addr("unhandled"), "plugins.started")
    })
    .await;
    let ran = |name: &str| {
        let req = CommandRequest {
            name: name.into(),
            args: String::new(),
            thread: None,
            caller: None,
            request: None,
        };
        let call = Call {
            target: Some(Target::Method("command".into())),
            args: req.encode_to_vec(),
        };
        let kernel = h.kernel.clone();
        async move {
            match support::call(&kernel, &addr("unhandled").to_string(), call).await {
                Reply {
                    result: Some(reply::Result::Ok(ok)),
                    ..
                } => CommandReply::decode(ok.as_slice()).unwrap().ran,
                other => panic!("{other:?}"),
            }
        }
    };
    // `ran = false` is what `commands.run` turns into this code.
    assert!(!ran("declared").await);
    assert!(ran("both").await);
}
