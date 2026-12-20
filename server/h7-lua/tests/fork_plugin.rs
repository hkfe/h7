//! The default `fork` plugin (`plugin-registry/fork`): `/fork [name]`
//! forks the thread and opens the new one.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use h7_core::{Core, Open, Session};
use h7_lua::{Level, Scripts, Setup, UiPiece};
use h7_protocol::Action;

type Forked = Arc<Mutex<Vec<(Option<String>, Option<String>)>>>;

fn load(answer: Result<String, String>) -> (Scripts, Forked) {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/fork/init.luau");
    let code: &'static str = Box::leak(fs::read_to_string(file).unwrap().into_boxed_str());
    let forked: Forked = Arc::default();
    let seen = Arc::clone(&forked);
    let scripts = Scripts::load_with(Setup {
        bundled: vec![("fork.luau", code)],
        fork: Some(Arc::new(move |_: &Session, at, name| {
            seen.lock().unwrap().push((at, name));
            answer.clone()
        })),
        ..Setup::default()
    });
    (scripts, forked)
}

fn session(temp: &Path) -> Session {
    let core = Core::new(temp.join("h7"), temp.join("claude")).unwrap();
    let dir = temp.join("chat");
    fs::create_dir_all(&dir).unwrap();
    core.open(Open::New(dir)).unwrap()
}

#[test]
fn fork_opens_the_new_thread_with_the_name_given() {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path());
    let (mut scripts, forked) = load(Ok("s1-9".into()));
    assert!(scripts.run_command("fork", "", Some(&session)));
    assert!(scripts.run_command("fork", "  try sqlite ", Some(&session)));
    assert_eq!(
        *forked.lock().unwrap(),
        [(None, None), (None, Some("try sqlite".into()))]
    );
    let shown: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
    assert_eq!(shown.len(), 2, "{shown:?}");
    for piece in shown {
        let UiPiece::Action { name, arg, .. } = piece else {
            panic!("{piece:?}");
        };
        assert_eq!(name, Action::OpenSession);
        assert_eq!(arg.as_deref(), Some("s1-9"));
    }
}

#[test]
fn a_refused_fork_says_why() {
    let temp = tempfile::tempdir().unwrap();
    let session = session(temp.path());
    let (mut scripts, _) = load(Err("the thread has no chat to fork yet".into()));
    assert!(scripts.run_command("fork", "", Some(&session)));
    let shown: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
    assert_eq!(
        shown,
        [UiPiece::Notice {
            text: "fork: the thread has no chat to fork yet".into(),
            level: Level::Warn,
        }]
    );
    // Without a thread there is nothing to fork.
    assert!(scripts.run_command("fork", "", None));
    let shown: Vec<UiPiece> = scripts.take_output().into_iter().map(|u| u.piece).collect();
    assert!(
        matches!(&shown[..], [UiPiece::Notice { text, .. }] if text.contains("open a thread first")),
        "{shown:?}"
    );
}
