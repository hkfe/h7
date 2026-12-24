#![allow(clippy::unwrap_used)]

use std::io::Write;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use h7_backend::fake::FakeBackend;
use h7_backend::{Catalog, ModelInfo as RawModel};
use h7_lua::Origin;

use super::*;
use crate::services::UNAVAILABLE;
use crate::services::backends::{BackendsHost, entry};

/// Answers with what it was asked, or the failure it is told to give.
#[derive(Default)]
struct Fake {
    asked: Mutex<Vec<Request>>,
    fail: Mutex<Option<Failure>>,
}

impl Completer for Fake {
    fn small_model(&self) -> &str {
        "tiny"
    }

    fn complete(&self, request: &Request) -> Result<Answer, Failure> {
        self.asked.lock().unwrap().push(request.clone());
        if let Some(failure) = self.fail.lock().unwrap().clone() {
            return Err(failure);
        }
        Ok(Answer {
            text: format!("re: {}", request.prompt),
            model: format!("{}-2026", request.model),
            input_tokens: 100,
            output_tokens: 7,
            cost_usd: Some(0.25),
        })
    }
}

struct World {
    home: tempfile::TempDir,
    host: ModelHost,
    backends: BackendsHost,
    fake: Arc<Fake>,
    limited: Arc<AtomicBool>,
}

fn listed(id: &str, enabled: bool) -> h7_core::backends::BackendInfo {
    h7_core::backends::BackendInfo {
        id: id.into(),
        name: format!("{id} CLI"),
        enabled,
        experimental: false,
        why: (!enabled).then(|| "experimental: set enabled = true".into()),
    }
}

fn catalog(ids: &[&str]) -> Catalog {
    Catalog {
        models: (ids.iter())
            .map(|id| RawModel {
                id: id.to_string(),
                name: id.to_uppercase(),
                ..RawModel::default()
            })
            .collect(),
        ..Catalog::default()
    }
}

/// `claude` answers through the fake; `other` is enabled with no
/// completer; `off` is not enabled.
fn world() -> World {
    let home = tempfile::tempdir().unwrap();
    let backend = |id: &str, models: &[&str]| -> Arc<dyn h7_backend::Backend> {
        Arc::new(FakeBackend::new(id).with_catalog(catalog(models)))
    };
    let backends = BackendsHost::new(vec![
        entry(
            &listed("claude", true),
            backend("claude", &["tiny", "huge"]),
        ),
        entry(&listed("other", true), backend("other", &["o1"])),
        entry(&listed("off", false), backend("off", &["x"])),
    ]);
    let fake = Arc::new(Fake::default());
    let limited = Arc::new(AtomicBool::new(false));
    let completers: Completers = {
        let fake = Arc::clone(&fake);
        Arc::new(move |id: &str| (id == "claude").then(|| Arc::clone(&fake) as Arc<dyn Completer>))
    };
    let is_limited: Limited = {
        let limited = Arc::clone(&limited);
        Arc::new(move |id: &str| id == "claude" && limited.load(Ordering::SeqCst))
    };
    let host = ModelHost::new(home.path(), backends.clone(), completers, is_limited);
    World {
        home,
        host,
        backends,
        fake,
        limited,
    }
}

fn spec(prompt: &str) -> CompleteSpec {
    CompleteSpec {
        prompt: prompt.into(),
        ..CompleteSpec::default()
    }
}

#[test]
fn a_call_uses_the_small_model_and_its_defaults_and_is_recorded_per_plugin() {
    let w = world();
    let caller = Caller::new("titles");
    let answer = w.host.complete(&caller, None, spec("name it")).unwrap();
    assert_eq!(
        answer,
        Answer {
            text: "re: name it".into(),
            model: "tiny-2026".into(),
            input_tokens: 100,
            output_tokens: 7,
            cost_usd: Some(0.25),
        }
    );
    let asked = w.fake.asked.lock().unwrap()[0].clone();
    assert_eq!(asked.model, "tiny");
    assert_eq!(asked.max_tokens, DEFAULT_MAX_TOKENS);
    assert_eq!(asked.timeout, DEFAULT_TIMEOUT);
    assert_eq!(asked.system, None);
    // No thread: the CLI runs in the H7 home.
    assert_eq!(asked.folder, w.home.path());

    w.host.complete(&caller, None, spec("again")).unwrap();
    let mut other = Caller::new("titles");
    other.origin = Origin::Builtin;
    w.host.complete(&other, None, spec("x")).unwrap();
    let rows = w.host.ledger().read().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    let home = rows.iter().find(|r| r.origin == "home").unwrap();
    assert_eq!(
        (
            home.plugin.as_str(),
            home.backend.as_str(),
            home.model.as_str()
        ),
        ("titles", "claude", "tiny")
    );
    assert_eq!(
        (home.calls, home.input_tokens, home.output_tokens),
        (2, 200, 14)
    );
    assert_eq!(home.cost_usd, Some(0.5));
    assert_eq!(home.day.len(), "2026-12-21".len());
    assert!(w.home.path().join("usage/plugins.jsonl").is_file());
}

#[test]
fn any_model_is_allowed_with_no_cap() {
    let w = world();
    let caller = Caller::new("p");
    let big = CompleteSpec {
        model: Some("claude-opus-5-5[1m]".into()),
        system: Some("Be brief.".into()),
        max_tokens: Some(f64::from(MOST_TOKENS)),
        timeout_ms: Some(600_000.0),
        ..spec("q")
    };
    // Many costly calls: no notice, no refusal (decision D11).
    for _ in 0..20 {
        w.host.complete(&caller, None, big.clone()).unwrap();
    }
    let asked = w.fake.asked.lock().unwrap()[0].clone();
    assert_eq!(asked.model, "claude-opus-5-5[1m]");
    assert_eq!(asked.system.as_deref(), Some("Be brief."));
    assert_eq!(asked.max_tokens, MOST_TOKENS);
    assert_eq!(asked.timeout, MAX_TIMEOUT);
    let rows = w.host.ledger().read().unwrap();
    assert_eq!(rows[0].calls, 20);
}

#[test]
fn the_backend_defaults_to_the_threads_and_the_folder_to_its_folder() {
    let w = world();
    let mut caller = Caller::new("p");
    caller.thread = Some("/work/repo".into());
    w.backends.bound("t1", "claude");
    w.host.complete(&caller, Some("t1"), spec("q")).unwrap();
    assert_eq!(
        w.fake.asked.lock().unwrap()[0].folder,
        Path::new("/work/repo")
    );
    // An unknown thread falls back to Claude Code.
    w.host.complete(&caller, Some("nope"), spec("q")).unwrap();
    let rows = w.host.ledger().read().unwrap();
    assert_eq!((rows.len(), rows[0].backend.as_str()), (1, "claude"));
}

#[test]
fn a_thread_whose_backend_cannot_answer_falls_back_to_claude_code() {
    let w = world();
    w.backends.bound("t1", "other");
    let caller = Caller::new("p");
    w.host.complete(&caller, Some("t1"), spec("q")).unwrap();
    assert_eq!(w.fake.asked.lock().unwrap().len(), 1);
    let rows = w.host.ledger().read().unwrap();
    assert_eq!(rows[0].backend, "claude");
    // Asked for by name, it is refused: not a backend that serves Model.
    let named = CompleteSpec {
        backend: Some("other".into()),
        ..spec("q")
    };
    let err = w.host.complete(&caller, Some("t1"), named).unwrap_err();
    assert_eq!(err.code, INVALID);
    assert!(
        err.message.contains("other CLI cannot answer"),
        "{}",
        err.message
    );
    assert_eq!(w.fake.asked.lock().unwrap().len(), 1);
}

#[test]
fn a_backend_that_is_off_or_unknown_is_refused_before_anything_runs() {
    let w = world();
    let caller = Caller::new("p");
    let off = CompleteSpec {
        backend: Some("off".into()),
        ..spec("q")
    };
    let err = w.host.complete(&caller, None, off).unwrap_err();
    assert_eq!(err.code, INVALID);
    assert!(err.message.contains("enabled = true"), "{}", err.message);
    let unknown = CompleteSpec {
        backend: Some("nope".into()),
        ..spec("q")
    };
    assert_eq!(
        w.host.complete(&caller, None, unknown).unwrap_err().code,
        INVALID
    );
    assert!(w.fake.asked.lock().unwrap().is_empty());
}

#[test]
fn a_default_backend_that_is_off_is_unavailable_not_invalid() {
    let w = world();
    w.backends.set(vec![entry(
        &listed("claude", false),
        Arc::new(FakeBackend::new("claude")),
    )]);
    let err = w
        .host
        .complete(&Caller::new("p"), None, spec("q"))
        .unwrap_err();
    assert_eq!(err.code, UNAVAILABLE);
    assert!(w.fake.asked.lock().unwrap().is_empty());
}

#[test]
fn a_hit_plan_limit_fails_limited_without_calling() {
    let w = world();
    w.limited.store(true, Ordering::SeqCst);
    let err = w
        .host
        .complete(&Caller::new("p"), None, spec("q"))
        .unwrap_err();
    assert_eq!(err.code, LIMITED);
    assert!(w.fake.asked.lock().unwrap().is_empty());
    assert!(w.host.ledger().read().unwrap().is_empty());
}

#[test]
fn a_reported_plan_limit_fails_limited_until_it_resets() {
    let home = tempfile::tempdir().unwrap();
    let backends = BackendsHost::new(vec![entry(
        &listed("claude", true),
        Arc::new(FakeBackend::new("claude")),
    )]);
    let fake = Arc::new(Fake::default());
    let completers: Completers = {
        let fake = Arc::clone(&fake);
        Arc::new(move |_: &str| Some(Arc::clone(&fake) as Arc<dyn Completer>))
    };
    let plan = PlanLimits::default();
    let host = ModelHost::new(home.path(), backends, completers, plan.check());
    let caller = Caller::new("p");
    let hit = |resets_at_ms| Limits {
        session: Some(1.0),
        limited: true,
        resets_at_ms,
        ..Limits::default()
    };
    // A thread of claude reported the limit hit, resetting in an hour.
    plan.seen("claude", &hit(Some(now_ms() + 3_600_000)), now_ms());
    let err = host.complete(&caller, None, spec("q")).unwrap_err();
    assert_eq!(err.code, LIMITED);
    assert!(fake.asked.lock().unwrap().is_empty());
    assert!(host.ledger().read().unwrap().is_empty());
    // A later report says the plan is fine again.
    plan.seen("claude", &Limits::default(), now_ms());
    host.complete(&caller, None, spec("q")).unwrap();
    // A reset that has passed holds nothing.
    plan.seen("claude", &hit(Some(now_ms() - 1)), now_ms());
    host.complete(&caller, None, spec("q")).unwrap();
    assert_eq!(fake.asked.lock().unwrap().len(), 2);
}

#[test]
fn a_plan_limit_with_no_reset_holds_for_the_short_window() {
    let plan = PlanLimits::default();
    let hit = Limits {
        limited: true,
        ..Limits::default()
    };
    assert!(!plan.limited_at("claude", 1_000));
    plan.seen("claude", &hit, 1_000);
    let window = u64::try_from(UNKNOWN_RESET.as_millis()).unwrap();
    assert!(plan.limited_at("claude", 1_000));
    assert!(plan.limited_at("claude", 1_000 + window - 1));
    assert!(!plan.limited_at("claude", 1_000 + window));
    // Another backend's report is its own.
    assert!(!plan.limited_at("codex", 1_000));
}

#[test]
fn failures_have_their_codes_and_those_that_ran_are_recorded() {
    let w = world();
    let caller = Caller::new("p");
    let billed = Spent {
        input_tokens: 50,
        output_tokens: 3,
        cost_usd: Some(0.125),
    };
    for (failure, code) in [
        (Failure::Failed("boom".into()), FAILED),
        (Failure::Busy("too many".into()), TOO_MANY),
        (Failure::Billed("overloaded".into(), billed), FAILED),
        (Failure::TimedOut(Duration::from_millis(1500)), TIMEOUT),
    ] {
        *w.fake.fail.lock().unwrap() = Some(failure);
        let err = w.host.complete(&caller, None, spec("q")).unwrap_err();
        assert_eq!(err.code, code);
    }
    // Nothing started for Busy, and Failed told nothing of its use; the
    // error result and the time-out (cost unknown) each count as a call,
    // under the model asked for.
    let rows = w.host.ledger().read().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    let row = &rows[0];
    assert_eq!(
        (
            row.model.as_str(),
            row.calls,
            row.input_tokens,
            row.output_tokens,
            row.cost_usd
        ),
        ("tiny", 2, 50, 3, Some(0.125))
    );
}

#[test]
fn an_answer_and_a_time_out_of_one_default_call_share_a_row() {
    let w = world();
    let caller = Caller::new("p");
    // The answer names the full model id (tiny-2026); the time-out names none.
    w.host.complete(&caller, None, spec("q")).unwrap();
    *w.fake.fail.lock().unwrap() = Some(Failure::TimedOut(Duration::from_secs(1)));
    w.host.complete(&caller, None, spec("q")).unwrap_err();
    let rows = w.host.ledger().read().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(
        (rows[0].model.as_str(), rows[0].calls, rows[0].input_tokens),
        ("tiny", 2, 100)
    );
    // Compacting keeps the one row.
    w.host.ledger().compact().unwrap();
    assert_eq!(w.host.ledger().read().unwrap().len(), 1);
}

#[test]
fn a_bad_spec_is_model_invalid() {
    let w = world();
    let caller = Caller::new("p");
    let bad = [
        spec("  "),
        CompleteSpec {
            max_tokens: Some(0.0),
            ..spec("q")
        },
        CompleteSpec {
            max_tokens: Some(1.5),
            ..spec("q")
        },
        CompleteSpec {
            max_tokens: Some(f64::NAN),
            ..spec("q")
        },
        CompleteSpec {
            max_tokens: Some(f64::from(MOST_TOKENS) + 1.0),
            ..spec("q")
        },
        CompleteSpec {
            timeout_ms: Some(0.0),
            ..spec("q")
        },
        CompleteSpec {
            timeout_ms: Some(f64::NAN),
            ..spec("q")
        },
        // More than the most is refused, not cut to it.
        CompleteSpec {
            timeout_ms: Some(600_001.0),
            ..spec("q")
        },
        CompleteSpec {
            timeout_ms: Some(9e9),
            ..spec("q")
        },
        CompleteSpec {
            model: Some(String::new()),
            ..spec("q")
        },
        CompleteSpec {
            model: Some("--dangerously-skip-permissions".into()),
            ..spec("q")
        },
        CompleteSpec {
            model: Some("a b".into()),
            ..spec("q")
        },
        CompleteSpec {
            model: Some("x".repeat(65)),
            ..spec("q")
        },
        CompleteSpec {
            backend: Some(" ".into()),
            ..spec("q")
        },
    ];
    for spec in bad {
        let err = w.host.complete(&caller, None, spec.clone()).unwrap_err();
        assert_eq!(err.code, INVALID, "{spec:?}");
    }
    assert!(w.fake.asked.lock().unwrap().is_empty());
    // The most is allowed.
    let most = CompleteSpec {
        timeout_ms: Some(600_000.0),
        ..spec("q")
    };
    w.host.complete(&caller, None, most).unwrap();
    assert_eq!(
        w.fake.asked.lock().unwrap()[0].timeout,
        Duration::from_secs(600)
    );
}

#[test]
fn list_has_the_models_of_enabled_backends_with_their_labels() {
    let w = world();
    let list = w.host.list().borrow().clone();
    let got: Vec<(&str, &str, &str)> = (list.iter())
        .map(|m| (m.backend.as_str(), m.id.as_str(), m.label.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            ("claude", "tiny", "TINY"),
            ("claude", "huge", "HUGE"),
            ("other", "o1", "O1")
        ]
    );
    let mut rx = w.host.list();
    rx.mark_unchanged();
    w.backends.set(Vec::new());
    w.host.refresh();
    assert!(rx.has_changed().unwrap());
    assert!(rx.borrow().is_empty());
    // A read after the backends changed catches up with no refresh.
    w.backends.set(vec![entry(
        &listed("claude", true),
        Arc::new(FakeBackend::new("claude").with_catalog(catalog(&["new"]))),
    )]);
    let ids: Vec<String> = (w.host.list().borrow().iter())
        .map(|m| m.id.clone())
        .collect();
    assert_eq!(ids, ["new"]);
}

#[test]
fn the_ledger_sums_by_day_and_skips_cut_lines() {
    let home = tempfile::tempdir().unwrap();
    let ledger = Ledger::new(home.path());
    assert!(ledger.read().unwrap().is_empty());
    let row = |day: &str, cost: Option<f64>| Row {
        day: day.into(),
        plugin: "p".into(),
        origin: "home".into(),
        backend: "claude".into(),
        model: "m".into(),
        calls: 1,
        input_tokens: 10,
        output_tokens: 1,
        cost_usd: cost,
    };
    ledger.record(&row("2026-12-20", None)).unwrap();
    // A line cut by a full disk.
    std::fs::OpenOptions::new()
        .append(true)
        .open(ledger.path())
        .unwrap()
        .write_all(br#"{"day":"2026-12-20","plu"#)
        .unwrap();
    ledger.record(&row("2026-12-20", Some(0.5))).unwrap();
    ledger.record(&row("2026-12-21", None)).unwrap();
    let rows = ledger.read().unwrap();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!((rows[0].day.as_str(), rows[0].calls), ("2026-12-20", 2));
    assert_eq!(rows[0].cost_usd, Some(0.5));
    assert_eq!((rows[1].calls, rows[1].cost_usd), (1, None));
    // Compacting keeps the sums in one line each, and a new call still
    // adds to them.
    let before = std::fs::read_to_string(ledger.path()).unwrap();
    assert_eq!(before.lines().count(), 4);
    ledger.compact().unwrap();
    let after = std::fs::read_to_string(ledger.path()).unwrap();
    assert_eq!(after.lines().count(), 2, "{after}");
    assert_eq!(ledger.read().unwrap(), rows);
    ledger.compact().unwrap();
    assert_eq!(std::fs::read_to_string(ledger.path()).unwrap(), after);
    ledger.record(&row("2026-12-21", Some(1.0))).unwrap();
    let rows = ledger.read().unwrap();
    assert_eq!((rows[1].calls, rows[1].cost_usd), (2, Some(1.0)));
    assert_eq!(ledger::day(1_700_000_000), "2023-11-14");
    assert_eq!(ledger::origin_name(&Origin::Folder("/w".into())), "/w");
}

#[test]
fn a_line_cut_inside_a_character_costs_only_that_line() {
    let home = tempfile::tempdir().unwrap();
    let ledger = Ledger::new(home.path());
    let row = |origin: &str| Row {
        day: "2026-12-20".into(),
        plugin: "p".into(),
        origin: origin.into(),
        backend: "claude".into(),
        model: "m".into(),
        calls: 1,
        input_tokens: 10,
        output_tokens: 1,
        cost_usd: None,
    };
    ledger.record(&row("/home/zoë")).unwrap();
    // A full disk cut the next line inside the two bytes of "ë".
    let line = serde_json::to_string(&row("/home/zoë")).unwrap();
    let cut = &line.as_bytes()[..line.find('ë').unwrap() + 1];
    std::fs::OpenOptions::new()
        .append(true)
        .open(ledger.path())
        .unwrap()
        .write_all(cut)
        .unwrap();
    ledger.record(&row("/home/zoë")).unwrap();
    let rows = ledger.read().unwrap();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!((rows[0].origin.as_str(), rows[0].calls), ("/home/zoë", 2));
    ledger.compact().unwrap();
    assert_eq!(ledger.read().unwrap(), rows);
    assert!(std::fs::read_to_string(ledger.path()).is_ok());
}
