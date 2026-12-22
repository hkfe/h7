//! When the default `backend` plugin offers the other agent at a usage
//! limit, with a host that only notes what it is asked: the moments and
//! times that are hard to bring about on a server. How the offer looks and
//! what a yes does is in h7-server's `hotswap_limit.rs`.

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use h7_core::{Core, Open, Session};
use h7_lua::{BackendUsage, Scripts, Setup, StoreBook, SwapAccess, UiPiece, UsageState};
use h7_protocol::{BackendEntry, SessionInfo};
use serde_json::{Value, json};

const HOUR: u64 = 60 * 60 * 1000;

fn now() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    u64::try_from(since.as_millis()).unwrap()
}

/// The plugin, a Claude thread in a folder where Codex may start, and the
/// thread's record.
struct World {
    _temp: tempfile::TempDir,
    scripts: Scripts,
    session: Session,
    info: Arc<Mutex<SessionInfo>>,
    /// The calls that wait for how much Codex has left.
    asked: Arc<Mutex<Vec<u64>>>,
}

impl World {
    fn new() -> World {
        let temp = tempfile::tempdir().unwrap();
        let (home, dir) = (temp.path().join("h7"), temp.path().join("chat"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(&dir).unwrap();
        fs::write(
            home.join("config.toml"),
            "[backends.codex]\nenabled = true\n",
        )
        .unwrap();
        let trusted = json!({"version": 1, "folders": [h7_core::folder_key(&dir)]});
        fs::write(home.join("trusted.json"), trusted.to_string()).unwrap();
        let core = Arc::new(Core::new(home.clone(), temp.path().join("claude")).unwrap());
        let session = core.open(Open::New(dir)).unwrap();
        let file =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugin-registry/backend/init.luau");
        let code: &'static str = Box::leak(fs::read_to_string(file).unwrap().into_boxed_str());
        let info = Arc::new(Mutex::new(SessionInfo {
            session_id: "s1".into(),
            attached_clients: 1,
            ..SessionInfo::default()
        }));
        let asked: Arc<Mutex<Vec<u64>>> = Arc::default();
        let (listed, noted) = (Arc::clone(&info), Arc::clone(&asked));
        let mut scripts = Scripts::load_with(Setup {
            bundled: vec![("backend.luau", code)],
            core: Some(core),
            id_of: Some(Arc::new(|_: &Session| Some("s1".into()))),
            sessions: Some(Arc::new(move || vec![listed.lock().unwrap().clone()])),
            // As H7 lets its own copy.
            swap: Some(SwapAccess {
                allowed: Arc::new(|_| true),
                allow: Arc::new(|_| {}),
                start: Arc::new(|_, _: &Session, _, _| {}),
            }),
            backends: Some(Arc::new(|| {
                [("claude", "Claude Code"), ("codex", "Codex CLI")]
                    .map(|(id, name)| BackendEntry {
                        id: id.into(),
                        name: name.into(),
                        enabled: true,
                        experimental: false,
                        why: None,
                    })
                    .into()
            })),
            usage: Some(Arc::new(move |id, _| noted.lock().unwrap().push(id))),
            store: Some(StoreBook::new(&home)),
            ..Setup::default()
        });
        assert_eq!(scripts.take_output(), []);
        World {
            _temp: temp,
            scripts,
            session,
            info,
            asked,
        }
    }

    /// The windows on the thread, and whether an approval is open.
    fn set(&self, windows: u32, waiting: bool) {
        let mut info = self.info.lock().unwrap();
        (info.attached_clients, info.waiting) = (windows, waiting);
    }

    /// The offers that event `kind` brings: their titles and ids.
    fn offers(&mut self, kind: &str, fields: Value) -> Vec<(String, String)> {
        let mut event = json!({"kind": kind, "at_ms": now()});
        event
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        self.scripts.dispatch(&event, Some(&self.session));
        let asked = std::mem::take(&mut *self.asked.lock().unwrap());
        for id in asked {
            let usage = BackendUsage {
                backend: "codex".into(),
                state: UsageState::Ok,
                used_percent: None,
                resets_at_ms: None,
                window: None,
                why: None,
                at_ms: now(),
            };
            assert!(self.scripts.usage_read(id, &usage));
        }
        (self.scripts.take_output().into_iter())
            .map(|ui| match ui.piece {
                UiPiece::Pick { title, .. } => (title, ui.ui_id),
                other => panic!("{other:?}"),
            })
            .collect()
    }

    fn reached(&mut self, fields: Value) -> Vec<(String, String)> {
        let mut limit = json!({"backend": "claude"});
        limit
            .as_object_mut()
            .unwrap()
            .extend(fields.as_object().unwrap().clone());
        self.offers("limit_reached", limit)
    }

    /// The offer is answered with staying.
    fn stay(&mut self, offers: &[(String, String)]) {
        assert_eq!(offers.len(), 1, "{offers:?}");
        assert!(self.scripts.reply(&offers[0].1, Some(0)));
        assert_eq!(self.scripts.take_output(), []);
    }
}

/// A turn that `tokens` of output answered.
fn answered(tokens: u64) -> Value {
    json!({"is_error": false, "duration_ms": 0, "usage": {"output_tokens": tokens}})
}

/// Claude and Codex may refuse without a reset time. The offer for that
/// stands for the next five hours, but not once the agent works again.
#[test]
fn an_undated_limit_is_over_once_the_agent_answers() {
    let mut world = World::new();
    let first = world.reached(json!({}));
    world.stay(&first);
    let dated = json!({"window": "five_hour", "resets_at_ms": now() + 4 * HOUR});
    assert_eq!(world.reached(dated.clone()), [], "the same limit");
    // A command that the CLI answers itself, and a turn that fails.
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_eq!(world.offers("turn_ended", answered(0)), []);
    assert_eq!(world.offers("turn_ended", json!({"is_error": true})), []);
    assert_eq!(world.reached(dated.clone()), [], "still the same limit");

    // One that began before the offer may have got through just before.
    let mut long = answered(9);
    long["duration_ms"] = json!(HOUR);
    assert_eq!(world.offers("turn_ended", long), []);
    assert_eq!(world.reached(dated.clone()), [], "a turn from before");

    assert_eq!(world.offers("turn_ended", answered(9)), []);
    let next = world.reached(dated.clone());
    world.stay(&next);
    // One with a reset time stands until then, whatever is answered.
    std::thread::sleep(std::time::Duration::from_millis(5));
    assert_eq!(world.offers("turn_ended", answered(9)), []);
    assert_eq!(world.reached(dated), []);
}

/// Nobody was there to be asked: the limit is not brought up a day later,
/// nor after a turn that was answered in the end.
#[test]
fn an_undated_limit_that_waited_is_not_offered_when_it_is_over() {
    let mut world = World::new();
    world.set(0, false);
    assert_eq!(world.reached(json!({"at_ms": now() - 6 * HOUR})), []);
    world.set(1, false);
    assert_eq!(world.offers("attached", json!({})), []);

    // Not so long ago, it is.
    world.set(0, false);
    assert_eq!(world.reached(json!({"at_ms": now() - 4 * HOUR})), []);
    world.set(1, false);
    let offers = world.offers("attached", json!({}));
    world.stay(&offers);

    let mut world = World::new();
    world.set(1, true);
    assert_eq!(world.reached(json!({})), []);
    world.set(1, false);
    assert_eq!(world.offers("turn_ended", answered(9)), []);
    assert_eq!(world.offers("attached", json!({})), []);
}

/// An agent that exits at its limit ends no turn.
#[test]
fn an_agent_that_exits_at_its_limit_brings_the_offer() {
    let mut world = World::new();
    world.set(1, true);
    assert_eq!(world.reached(json!({})), []);
    world.set(1, false);
    let offers = world.offers("ended", json!({"reason": "exit"}));
    world.stay(&offers);
}

/// An offer is open as long as a window that shows it may still be there.
#[test]
fn an_offer_is_open_until_the_windows_that_show_it_left() {
    let near = json!({"backend": "claude", "used_percent": 91, "window": "five_hour",
                      "resets_at_ms": now() + HOUR});
    let mut world = World::new();
    world.set(2, false);
    assert_eq!(world.offers("limit_warning", near).len(), 1);
    // A third comes, which is not shown it.
    world.set(3, false);
    assert_eq!(world.offers("attached", json!({})), []);
    let limit = json!({"window": "five_hour", "resets_at_ms": now() + HOUR});
    assert_eq!(world.reached(limit), []);
    world.set(2, false);
    assert_eq!(world.offers("detached", json!({})), []);
    world.set(1, false);
    let offers = world.offers("detached", json!({}));
    assert!(offers[0].0.contains("has reached its"), "{offers:?}");
    world.stay(&offers);
}
