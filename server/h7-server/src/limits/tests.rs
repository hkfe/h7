use LimitState::{Ok, Reached, Warning};

use super::*;

const HOUR: u64 = 60 * 60 * 1000;
/// When the tests begin: a whole second.
const T0: u64 = 1_796_000_000_000;

/// A limit that resets `hours` after [`T0`].
fn limit(state: LimitState, used: f64, hours: u64) -> UsageLimit {
    UsageLimit {
        state,
        used_percent: Some(used),
        resets_at: Some((T0 + hours * HOUR) / 1000),
        window: Some("five_hour".into()),
    }
}

fn user() -> Event {
    Event::UserMessage { text: "go".into() }
}

fn text() -> Event {
    Event::Text { text: "hi".into() }
}

fn ended(is_error: bool) -> Event {
    ended_with(is_error, serde_json::json!({"output_tokens": 4}))
}

fn ended_with(is_error: bool, usage: serde_json::Value) -> Event {
    Event::TurnEnded {
        usage,
        context_tokens: 0,
        context_window: 0,
        cost_usd: 0.0,
        duration_ms: 1,
        is_error,
    }
}

/// A thread on one agent, and the accounts it teaches.
#[derive(Default)]
struct Thread(Heard, Arc<Limits>);

impl Thread {
    fn beside(other: &Thread) -> Thread {
        Thread(Heard::default(), Arc::clone(&other.1))
    }

    fn on(&mut self, agent: &str, event: &Event, now: u64) -> Option<UsageLimit> {
        self.0.follow(agent, event, &self.1, now)
    }

    /// Whether plugins hear of `limit`.
    fn told(&mut self, limit: &UsageLimit, now: u64) -> bool {
        let told = self.on("claude", &Event::UsageLimit(limit.clone()), now);
        assert!(told.is_none() || told.as_ref() == Some(limit), "{told:?}");
        told.is_some()
    }

    /// A turn that is answered, or fails.
    fn turn(&mut self, answered: bool, now: u64) {
        self.on("claude", &user(), now);
        self.on("claude", &text(), now);
        self.on("claude", &ended(!answered), now);
    }

    /// What is known of an agent that cannot be asked.
    fn knows(&self, now: u64) -> BackendUsage {
        asked(&self.1, UsageCheck::Unsupported, now)
    }
}

fn asked(limits: &Limits, check: UsageCheck, now: u64) -> BackendUsage {
    let asked = Asked {
        name: "Claude Code".into(),
        at: now,
        check,
    };
    limits.judge("claude", asked, now)
}

fn known(limit: UsageLimit, allowed: Option<bool>) -> UsageCheck {
    UsageCheck::Known { limit, allowed }
}

#[test]
fn each_state_is_told_once_per_window() {
    let mut thread = Thread::default();
    assert!(!thread.told(&limit(Ok, 10.0, 5), T0));
    assert!(thread.told(&limit(Warning, 91.0, 5), T0));
    assert!(!thread.told(&limit(Warning, 95.0, 5), T0 + 1));
    // A few seconds off is the same reset.
    let mut near = limit(Warning, 95.0, 5);
    near.resets_at = near.resets_at.map(|at| at + 40);
    assert!(!thread.told(&near, T0 + 2));
    assert!(thread.told(&limit(Reached, 100.0, 5), T0 + 3));
    assert!(!thread.told(&limit(Reached, 100.0, 5), T0 + 4));
    // All is well for a moment, or less is used: still the same window.
    assert!(!thread.told(&limit(Ok, 1.0, 5), T0 + 5));
    thread.turn(true, T0 + 6);
    assert!(!thread.told(&limit(Warning, 91.0, 5), T0 + 7));
    assert!(!thread.told(&limit(Reached, 100.0, 5), T0 + 8));
    // The next one.
    let next = T0 + 6 * HOUR;
    assert!(thread.told(&limit(Warning, 91.0, 10), next));
    assert!(thread.told(&limit(Reached, 100.0, 10), next));
}

#[test]
fn another_limit_and_another_agent_are_told_too() {
    let mut thread = Thread::default();
    let mut week = limit(Warning, 90.0, 100);
    week.window = Some("seven_day".into());
    assert!(thread.told(&limit(Warning, 91.0, 5), T0));
    assert!(thread.told(&week, T0));
    // The two take turns in what the agent says.
    assert!(!thread.told(&limit(Warning, 92.0, 5), T0 + 1));
    assert!(!thread.told(&week, T0 + 1));
    let codex = Event::UsageLimit(limit(Warning, 91.0, 5));
    assert!(thread.on("codex", &codex, T0 + 2).is_some());
    assert!(thread.on("codex", &codex, T0 + 3).is_none());
    // Back on the first one, in the same window.
    assert!(!thread.told(&limit(Warning, 93.0, 5), T0 + 4));
    // Each thread has its own.
    let mut other = Thread::beside(&thread);
    assert!(other.told(&limit(Warning, 91.0, 5), T0 + 5));
}

#[test]
fn a_limit_without_a_reset_time_is_told_once_until_a_turn_is_answered() {
    let bare = UsageLimit::new(Reached);
    let mut thread = Thread::default();
    assert!(thread.told(&bare, T0));
    assert!(!thread.told(&bare, T0 + 1));
    // With its details it is still the same limit.
    assert!(!thread.told(&limit(Reached, 100.0, 4), T0 + 2));
    assert!(!thread.told(&bare, T0 + 3));

    let mut thread = Thread::default();
    assert!(thread.told(&bare, T0));
    // A new process, whose percentages look fine, and is refused again.
    assert!(!thread.told(&UsageLimit::new(Ok), T0 + 1));
    thread.turn(false, T0 + 2);
    assert!(!thread.told(&bare, T0 + 3));
    assert!(!thread.told(&UsageLimit::new(Ok), T0 + 4));
    thread.turn(true, T0 + 5);
    assert!(thread.told(&bare, T0 + 6));
    // Or after the shortest window there is.
    assert!(!thread.told(&bare, T0 + 4 * HOUR));
    assert!(thread.told(&bare, T0 + 6 * HOUR));
}

#[test]
fn an_old_window_warns_of_nothing_but_a_refusal_counts() {
    let mut thread = Thread::default();
    let now = T0 + 6 * HOUR;
    assert!(!thread.told(&limit(Warning, 99.0, 5), now));
    let old = Event::UsageLimit(limit(Reached, 99.0, 5));
    let told = thread.on("claude", &old, now).unwrap();
    assert_eq!((told.resets_at, told.used_percent), (None, None));
    assert_eq!(told.state, Reached);
}

#[test]
fn an_agent_that_cannot_be_asked_is_known_by_what_it_last_said() {
    let mut thread = Thread::default();
    let nothing = thread.knows(T0);
    assert_eq!(nothing.state, UsageState::Unknown);
    let why = "Claude Code has not said lately how much is left";
    assert_eq!(nothing.why.as_deref(), Some(why));
    thread.told(&limit(Warning, 91.0, 5), T0);
    let warned = thread.knows(T0 + 9);
    assert_eq!(warned.state, UsageState::Warning);
    assert_eq!((warned.used_percent, warned.at_ms), (Some(91.0), T0));
    assert_eq!(thread.knows(T0 + 5 * HOUR).state, UsageState::Unknown);

    // While all is well the percentage moves unsaid.
    let now = T0 + 6 * HOUR;
    thread.told(&limit(Ok, 10.0, 10), now);
    let fine = thread.knows(now);
    assert_eq!((fine.state, fine.used_percent), (UsageState::Ok, None));
    assert_eq!(thread.knows(T0 + 11 * HOUR).state, UsageState::Unknown);
    // Each answer says so again.
    thread.turn(true, T0 + 12 * HOUR);
    assert_eq!(thread.knows(T0 + 13 * HOUR).state, UsageState::Ok);
    assert_eq!(thread.knows(T0 + 18 * HOUR).state, UsageState::Unknown);
}

#[test]
fn a_limit_reached_is_over_only_once_a_later_turn_is_answered() {
    let mut one = Thread::default();
    let mut two = Thread::beside(&one);
    two.told(&limit(Ok, 10.0, 5), T0);
    two.on("claude", &user(), T0 + 1);
    one.told(&limit(Reached, 100.0, 5), T0 + 2);
    // Its request got through just before.
    two.on("claude", &text(), T0 + 3);
    two.on("claude", &ended(false), T0 + 3);
    assert_eq!(one.knows(T0 + 4).state, UsageState::Reached);
    // That all is well, or nearly, is no proof before a turn is answered.
    two.told(&limit(Warning, 91.0, 5), T0 + 5);
    two.told(&limit(Ok, 10.0, 5), T0 + 5);
    assert_eq!(one.knows(T0 + 6).state, UsageState::Reached);
    two.turn(false, T0 + 7);
    two.on("claude", &ended(false), T0 + 7);
    assert_eq!(one.knows(T0 + 8).state, UsageState::Reached);
    two.turn(true, T0 + 9);
    assert_eq!(one.knows(T0 + 10).state, UsageState::Ok);
}

#[test]
fn an_answer_counts_against_a_limit_a_thread_ran_into() {
    let fine = || limit(Ok, 20.0, 5);
    let thread = || {
        let mut thread = Thread::default();
        thread.told(&limit(Reached, 100.0, 5), T0);
        thread
    };
    // It did not say whether it may be used, or gave no answer.
    let limits = thread().1;
    let now = T0 + 1;
    let answer = asked(&limits, known(fine(), None), now);
    assert_eq!((answer.state, answer.at_ms), (UsageState::Reached, T0));
    let silent = || UsageCheck::Unknown { why: "slow".into() };
    assert_eq!(asked(&limits, silent(), now).state, UsageState::Reached);
    // It did: from then on the limit is over.
    let answer = asked(&limits, known(fine(), Some(true)), now);
    assert_eq!(answer.state, UsageState::Ok);
    assert_eq!((answer.used_percent, answer.at_ms), (Some(20.0), now));
    let answer = asked(&limits, known(fine(), None), now + 1);
    assert_eq!(answer.state, UsageState::Ok);
    // Not knowing is said, whatever was fine before.
    let answer = asked(&limits, silent(), now + 2);
    assert_eq!(answer.state, UsageState::Unknown);
    assert_eq!(answer.why.as_deref(), Some("slow"));
    // Reached while it was being asked: the later word counts.
    let limits = thread().1;
    let before = Asked {
        name: "Codex CLI".into(),
        at: T0 - 1,
        check: known(fine(), Some(true)),
    };
    let answer = limits.judge("claude", before, now);
    assert_eq!(answer.state, UsageState::Reached);
    // One that was itself an answer gives way to the next, however soon.
    let limits = Limits::default();
    let ask = |at, now, state| {
        let asked = Asked {
            name: "Codex CLI".into(),
            at,
            check: known(limit(state, 100.0, 5), Some(state != Reached)),
        };
        limits.judge("claude", asked, now).state
    };
    assert_eq!(ask(T0, T0 + 50, Reached), UsageState::Reached);
    assert_eq!(ask(T0 + 50, T0 + 90, Ok), UsageState::Ok);
    // Once its window is over, nothing of it is left.
    let answer = asked(&thread().1, known(fine(), None), T0 + 5 * HOUR);
    assert_eq!(answer.state, UsageState::Ok);
}

/// A command that Claude Code answers itself (`/context`) ends its turn well
/// although no request was made.
#[test]
fn a_command_the_cli_answers_itself_does_not_end_a_limit() {
    let mut one = Thread::default();
    let mut two = Thread::beside(&one);
    one.told(&limit(Ok, 10.0, 5), T0);
    one.turn(true, T0 + 1);
    two.told(&limit(Reached, 100.0, 5), T0 + 2);
    one.on("claude", &user(), T0 + 3);
    one.on("claude", &text(), T0 + 4);
    let usage = serde_json::json!({"input_tokens": 0, "output_tokens": 0});
    one.on("claude", &ended_with(false, usage), T0 + 5);
    assert_eq!(one.knows(T0 + 6).state, UsageState::Reached);
    // Codex says nothing of the kind: its turns count.
    one.on("claude", &user(), T0 + 7);
    one.on("claude", &text(), T0 + 8);
    one.on("claude", &ended_with(false, serde_json::json!({})), T0 + 9);
    assert_eq!(one.knows(T0 + 10).state, UsageState::Ok);
}
