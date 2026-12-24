//! "Resume at": a thread that hits the plan's usage limit mid-turn sends
//! "continue" once the limit resets (spec §18 R7, decision D5).
//!
//! It is on by default and always tells the user: a notice when it starts
//! waiting ("limit reached · resumes at 14:05 · esc cancels"), a note when
//! it resumes, and one when it gives up. Esc, or a message the user sends,
//! cancels the wait. A resumed run that fails waits again with a growing
//! backoff; after [`MAX_FAILURES`] failed runs in a row it stops. When
//! the reset is not known it waits [`BACKOFF_MS`] and then the backoff, so
//! it gives up after about 4 minutes (1, 1 and 2 minutes): a refusal like
//! the last one brings no new limit to wait for.
//!
//! A wait that starts while the turn still runs ends quietly if that turn
//! then finishes fine. Closing the session ends a wait quietly too
//! ([`Resume::close`]). When the plan is no longer limited, a wait falls
//! due at once.
//!
//! Once it gives up or the user presses Esc, it holds: it starts no new
//! wait, even when the turn ends refused, until a new turn starts.
//!
//! A wait lives only in memory: a server restart loses it, and nothing
//! tells the user. Showing or keeping it across a restart is later work.
//!
//! [`Resume`] is pure: it reads the time only as the `now` (Unix ms) it is
//! given, and only says what to do ([`Action`]). The session sends, shows
//! the notices and calls [`Resume::tick`] at [`Resume::due`].

use crate::Event;

/// Failed resumed runs in a row after which it stops.
pub const MAX_FAILURES: u32 = 3;

/// How long after the reset it sends, so the plan has surely reset.
pub const GRACE_MS: u64 = 30_000;

/// The wait after the first failed run; it doubles with each further one.
pub const BACKOFF_MS: u64 = 60_000;

/// How long a limit with no known reset is taken to last: the plan's
/// session window.
pub const LIMIT_WINDOW_MS: u64 = 5 * 60 * 60 * 1000;

/// What it sends to resume.
pub const CONTINUE: &str = "continue";

/// What the session should do.
#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// It waits to resume at `at_ms` (Unix ms): tell the thread.
    Waiting { at_ms: u64 },
    /// Send [`CONTINUE`] now, and tell the thread it resumes.
    Send,
    /// It stopped after [`MAX_FAILURES`] failed runs: tell the thread.
    GaveUp,
    /// The user cancelled the wait: tell the thread.
    Cancelled,
}

impl Action {
    /// How much [`Action::notice`] matters: a limit reached, or a resume
    /// given up, is a warning.
    pub fn level(&self) -> crate::Level {
        match self {
            Action::Waiting { .. } | Action::GaveUp => crate::Level::Warn,
            Action::Send | Action::Cancelled => crate::Level::Info,
        }
    }

    /// The line the thread shows, with `clock` writing a time (Unix ms)
    /// as the user reads it, such as `14:05`.
    pub fn notice(&self, clock: impl Fn(u64) -> String) -> String {
        match self {
            Action::Waiting { at_ms } => {
                format!("limit reached · resumes at {} · esc cancels", clock(*at_ms))
            }
            Action::Send => "limit reset · continuing".into(),
            Action::GaveUp => format!("auto-resume stopped after {MAX_FAILURES} failed runs"),
            Action::Cancelled => "auto-resume cancelled".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum State {
    /// Nothing to resume.
    Idle,
    /// It sends at `at_ms`.
    Waiting { at_ms: u64 },
    /// It sent [`CONTINUE`]; the run has not ended yet.
    Running,
}

/// One thread's auto-resume.
#[derive(Debug, Clone)]
pub struct Resume {
    enabled: bool,
    state: State,
    /// A turn runs (the user's, Claude's own or a resumed one).
    in_turn: bool,
    /// The last turn ended in an error: a limit reported just after it
    /// cut it.
    cut: bool,
    /// Failed resumed runs in a row.
    failures: u32,
    /// The plan's last limit: `Some((reset, seen))` while limited, with
    /// the reset (Unix ms) if known and when it was told (Unix ms). A
    /// limit equal to the last one is not told again, so it is kept here.
    limit: Option<(Option<u64>, u64)>,
    /// The wait started while its turn still ran.
    from_turn: bool,
    /// It gave up or Esc stopped it: no new wait until a new turn
    /// starts.
    held: bool,
}

impl Default for Resume {
    /// On (decision D5).
    fn default() -> Resume {
        Resume::new(true)
    }
}

impl Resume {
    pub fn new(enabled: bool) -> Resume {
        Resume {
            enabled,
            state: State::Idle,
            in_turn: false,
            cut: false,
            failures: 0,
            limit: None,
            from_turn: false,
            held: false,
        }
    }

    /// Whether it resumes threads at all.
    pub fn enabled(&self) -> bool {
        self.enabled
    }

    /// Turns it on or off; off cancels a wait, quietly.
    pub fn set_enabled(&mut self, enabled: bool) {
        self.enabled = enabled;
        if !enabled {
            self.reset();
        }
    }

    /// When [`Resume::tick`] must be called next (Unix ms), if it waits.
    /// Not while a turn runs: the wait then ends with the turn.
    pub fn due(&self) -> Option<u64> {
        match self.state {
            State::Waiting { at_ms } if !self.in_turn => Some(at_ms),
            _ => None,
        }
    }

    /// Whether it waits to resume.
    pub fn waiting(&self) -> bool {
        matches!(self.state, State::Waiting { .. })
    }

    /// Whether it sent [`CONTINUE`] (or is about to) and that run has
    /// not ended yet.
    pub fn running(&self) -> bool {
        self.state == State::Running
    }

    /// Follows one of the thread's events, at `now` (Unix ms).
    pub fn event(&mut self, event: &Event, now: u64) -> Vec<Action> {
        match event {
            Event::UserMessage { .. } => {
                // The user's own message takes over a wait, with a notice;
                // while running, it is the one sent to resume.
                let took_over = self.waiting();
                if took_over {
                    self.reset();
                }
                self.in_turn = true;
                self.cut = false;
                self.held = false;
                if took_over {
                    vec![Action::Cancelled]
                } else {
                    Vec::new()
                }
            }
            Event::TextDelta { .. }
            | Event::ThinkingDelta { .. }
            | Event::ThinkingStarted
            | Event::Thinking { .. }
            | Event::Text { .. }
            | Event::ToolCall { .. } => {
                // A turn Claude starts itself is a new turn too.
                if !self.in_turn {
                    self.held = false;
                }
                self.in_turn = true;
                Vec::new()
            }
            Event::Limits(limits) => {
                self.limit = limits.limited.then_some((limits.resets_at_ms, now));
                if limits.limited {
                    self.limited(limits.resets_at_ms, now)
                } else {
                    // The plan is fine again (or runs on extra usage): no
                    // reason to wait. It still sends only once no turn runs.
                    if let State::Waiting { at_ms } = self.state {
                        self.state = State::Waiting {
                            at_ms: at_ms.min(now),
                        };
                    }
                    Vec::new()
                }
            }
            Event::TurnEnded { is_error, .. } => {
                let ran = self.in_turn;
                self.in_turn = false;
                self.cut = *is_error;
                match self.state {
                    State::Running if *is_error => self.failed(self.reset_at(now), now),
                    State::Running => {
                        self.reset();
                        Vec::new()
                    }
                    // The turn the wait came from finished: nothing to
                    // continue unless the limit cut it.
                    State::Waiting { .. } if self.from_turn && !*is_error => {
                        self.reset();
                        Vec::new()
                    }
                    // A wait that fell due while the turn ran sends now.
                    State::Waiting { .. } => {
                        self.from_turn = false;
                        self.tick(now)
                    }
                    // Refused while still limited: the plan tells no new
                    // limit when it is the same as the last one.
                    State::Idle if *is_error && ran && !self.held => {
                        match self.still_limited(now) {
                            Some(reset) => self.limited(reset, now),
                            None => Vec::new(),
                        }
                    }
                    _ => Vec::new(),
                }
            }
            Event::Ended { reason } => {
                if reason == "closed" {
                    self.close();
                    return Vec::new();
                }
                self.in_turn = false;
                match self.state {
                    State::Running => self.failed(self.reset_at(now), now),
                    // A wait that fell due while the turn ran sends now.
                    State::Waiting { .. } => {
                        self.from_turn = false;
                        self.tick(now)
                    }
                    _ => Vec::new(),
                }
            }
            _ => Vec::new(),
        }
    }

    /// The time is `now` (Unix ms): [`Action::Send`] once the wait is
    /// over and no turn runs.
    pub fn tick(&mut self, now: u64) -> Vec<Action> {
        match self.state {
            State::Waiting { at_ms } if at_ms <= now && !self.in_turn => {
                self.state = State::Running;
                vec![Action::Send]
            }
            _ => Vec::new(),
        }
    }

    /// Esc: cancels the wait, or makes a resumed run that is stopped not
    /// count as failed. The end of the stopped turn starts no new wait.
    pub fn cancel(&mut self) -> Vec<Action> {
        let was = self.state;
        // Only a wait or a running turn has something to hold.
        if was != State::Idle || self.in_turn {
            self.held = true;
        }
        self.reset();
        match was {
            State::Waiting { .. } => vec![Action::Cancelled],
            _ => Vec::new(),
        }
    }

    /// The session closed: nothing to resume, so the wait ends quietly.
    /// The session calls it on every close, as a session that sleeps or
    /// whose claude exited sends no `Ended { reason: "closed" }`.
    pub fn close(&mut self) {
        self.reset();
        self.in_turn = false;
        self.cut = false;
    }

    /// Sending [`CONTINUE`] failed at `now`: a failed run.
    pub fn send_failed(&mut self, now: u64) -> Vec<Action> {
        match self.state {
            State::Running => self.failed(self.reset_at(now), now),
            _ => Vec::new(),
        }
    }

    /// `Some(reset)` if the plan is still limited at `now`, with the reset
    /// (Unix ms) if known. A limit with no known reset lasts at most
    /// [`LIMIT_WINDOW_MS`] from when it was told.
    fn still_limited(&self, now: u64) -> Option<Option<u64>> {
        let (reset, seen) = self.limit?;
        let ends = reset.unwrap_or(seen.saturating_add(LIMIT_WINDOW_MS));
        (ends > now).then_some(reset)
    }

    /// The reset (Unix ms) of a limit still in force at `now`, if known.
    fn reset_at(&self, now: u64) -> Option<u64> {
        self.still_limited(now).flatten()
    }

    /// The plan is limited until `reset` (Unix ms, if known).
    fn limited(&mut self, reset: Option<u64>, now: u64) -> Vec<Action> {
        match self.state {
            State::Running => {
                let actions = self.failed(reset, now);
                // The run goes on: if it then finishes fine, the wait ends.
                if self.waiting() {
                    self.from_turn = self.in_turn;
                }
                actions
            }
            // A later reset moves the wait; a sooner one does not, so a
            // backoff is kept.
            State::Waiting { at_ms } => match reset.map(|ms| ms.saturating_add(GRACE_MS)) {
                Some(later) if later > at_ms => self.wait(later),
                _ => Vec::new(),
            },
            // Only a turn the limit cut has something to continue.
            State::Idle if self.enabled && !self.held && (self.in_turn || self.cut) => {
                let at = match reset {
                    Some(ms) => ms.saturating_add(GRACE_MS).max(now),
                    None => now.saturating_add(BACKOFF_MS),
                };
                self.from_turn = self.in_turn;
                self.wait(at)
            }
            State::Idle => Vec::new(),
        }
    }

    /// A resumed run failed at `now`, the plan limited until `reset` if
    /// known: it waits for the later of the reset and the backoff, or
    /// stops after [`MAX_FAILURES`].
    fn failed(&mut self, reset: Option<u64>, now: u64) -> Vec<Action> {
        self.failures += 1;
        self.from_turn = false;
        if self.failures >= MAX_FAILURES {
            self.reset();
            self.held = true;
            return vec![Action::GaveUp];
        }
        let backoff = BACKOFF_MS.saturating_mul(1 << (self.failures - 1));
        let at = now.saturating_add(backoff);
        let at = reset.map_or(at, |ms| ms.saturating_add(GRACE_MS).max(at));
        self.wait(at)
    }

    fn wait(&mut self, at_ms: u64) -> Vec<Action> {
        self.state = State::Waiting { at_ms };
        vec![Action::Waiting { at_ms }]
    }

    fn reset(&mut self) {
        self.state = State::Idle;
        self.failures = 0;
        self.from_turn = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Limits;

    /// 14:00 on some day, Unix ms.
    const T0: u64 = 1_800_000_000_000;
    const MIN: u64 = 60_000;

    fn limited(resets_at_ms: Option<u64>) -> Event {
        Event::Limits(Limits {
            session: Some(1.0),
            weekly: Some(0.4),
            resets_at_ms,
            limited: true,
        })
    }

    fn allowed() -> Event {
        Event::Limits(Limits {
            session: Some(0.1),
            weekly: Some(0.4),
            resets_at_ms: None,
            limited: false,
        })
    }

    fn user(text: &str) -> Event {
        Event::UserMessage {
            text: text.into(),
            send_id: None,
        }
    }

    fn text() -> Event {
        Event::Text { text: "ok".into() }
    }

    fn ended(is_error: bool) -> Event {
        Event::TurnEnded {
            usage: serde_json::Value::Null,
            context_tokens: 0,
            context_window: 0,
            cost_usd: 0.0,
            duration_ms: 0,
            is_error,
        }
    }

    /// A thread whose turn hit the limit at T0, resetting at T0 + 5 min.
    fn hit() -> Resume {
        let mut resume = Resume::default();
        assert!(resume.event(&user("fix it"), T0).is_empty());
        assert!(resume.event(&text(), T0).is_empty());
        let reset = T0 + 5 * MIN;
        assert_eq!(
            resume.event(&limited(Some(reset)), T0),
            [Action::Waiting {
                at_ms: reset + GRACE_MS
            }]
        );
        assert!(resume.event(&ended(true), T0).is_empty());
        resume
    }

    /// Sends at the due time and runs the resumed turn up to its end.
    fn resume_run(resume: &mut Resume, ok: bool) -> (u64, Vec<Action>) {
        let at = resume.due().expect("waiting");
        assert!(resume.tick(at - 1).is_empty(), "not before it is due");
        assert_eq!(resume.tick(at), [Action::Send]);
        assert_eq!(resume.due(), None);
        // The session tells of the message it sent.
        assert!(resume.event(&user(CONTINUE), at).is_empty());
        if ok {
            assert!(resume.event(&allowed(), at).is_empty());
            assert!(resume.event(&text(), at).is_empty());
        }
        (at, resume.event(&ended(!ok), at + 1))
    }

    #[test]
    fn it_is_on_by_default() {
        assert!(Resume::default().enabled());
    }

    #[test]
    fn a_turn_that_hits_the_limit_continues_after_the_reset() {
        let mut resume = hit();
        assert!(resume.waiting());
        assert_eq!(resume.due(), Some(T0 + 5 * MIN + GRACE_MS));
        let (_, after) = resume_run(&mut resume, true);
        assert!(after.is_empty());
        assert!(!resume.waiting());
        assert_eq!(resume.due(), None);
    }

    /// The CLI's lines for a turn the limit refuses, through the parser:
    /// the turn ends with `is_error: true`, so the wait stays and sends.
    /// The fixture is hand-built until a real capture exists.
    #[test]
    fn a_turn_the_cli_refuses_for_the_limit_waits_and_sends() {
        const LINES: &str = include_str!("../../h7-claude/tests/fixtures/limit_rejected.jsonl");
        let reset = 1_796_593_800_000;
        let now = reset - 5 * MIN;
        let mut parser = h7_claude::Parser::new();
        let mut resume = Resume::default();
        assert!(resume.event(&user("fix it"), now).is_empty());
        let mut actions = Vec::new();
        let mut ended = None;
        for line in LINES.lines() {
            for event in parser.line(line) {
                if let Event::TurnEnded { is_error, .. } = event {
                    ended = Some(is_error);
                }
                actions.extend(resume.event(&event, now));
            }
        }
        assert_eq!(ended, Some(true));
        let at = reset + GRACE_MS;
        assert_eq!(actions, [Action::Waiting { at_ms: at }]);
        assert!(resume.waiting());
        assert_eq!(resume.tick(at), [Action::Send]);
    }

    #[test]
    fn the_limit_hit_while_idle_resumes_nothing() {
        let mut resume = Resume::default();
        assert!(resume.event(&limited(Some(T0 + MIN)), T0).is_empty());
        assert_eq!(resume.due(), None);
        // Nor after a turn that ended before it.
        resume.event(&user("hi"), T0);
        resume.event(&ended(false), T0);
        assert!(resume.event(&limited(Some(T0 + MIN)), T0).is_empty());
    }

    #[test]
    fn a_limit_told_just_after_the_failed_turn_still_resumes() {
        let mut resume = Resume::default();
        resume.event(&user("fix it"), T0);
        // Not limited yet: the error alone resumes nothing.
        assert!(resume.event(&ended(true), T0).is_empty());
        assert_eq!(
            resume.event(&limited(Some(T0 + MIN)), T0),
            [Action::Waiting {
                at_ms: T0 + MIN + GRACE_MS
            }]
        );
    }

    #[test]
    fn off_it_never_waits() {
        let mut resume = Resume::new(false);
        resume.event(&user("fix it"), T0);
        assert!(resume.event(&limited(Some(T0 + MIN)), T0).is_empty());
        assert_eq!(resume.due(), None);
        // Turned off while waiting, it stops waiting.
        let mut resume = hit();
        resume.set_enabled(false);
        assert_eq!(resume.due(), None);
        assert!(resume.tick(T0 + 60 * MIN).is_empty());
    }

    #[test]
    fn esc_cancels_the_wait() {
        let mut resume = hit();
        assert_eq!(resume.cancel(), [Action::Cancelled]);
        assert_eq!(resume.due(), None);
        assert!(resume.tick(T0 + 60 * MIN).is_empty());
        // Nothing to cancel then.
        assert!(resume.cancel().is_empty());
    }

    #[test]
    fn esc_during_a_mid_turn_wait_holds_when_the_turn_ends() {
        let mut resume = Resume::default();
        resume.event(&user("fix it"), T0);
        resume.event(&text(), T0);
        resume.event(&limited(Some(T0 + 5 * MIN)), T0);
        assert_eq!(resume.cancel(), [Action::Cancelled]);
        // The turn the limit cut ends refused.
        assert!(resume.event(&ended(true), T0).is_empty());
        assert_eq!(resume.due(), None);
    }

    #[test]
    fn esc_during_a_resumed_run_with_an_unknown_reset_holds() {
        let mut resume = Resume::default();
        resume.event(&user("fix it"), T0);
        resume.event(&limited(None), T0);
        resume.event(&ended(true), T0);
        let at = resume.due().unwrap();
        resume.tick(at);
        resume.event(&user(CONTINUE), at);
        assert!(resume.cancel().is_empty());
        assert!(resume.event(&ended(true), at).is_empty());
        assert_eq!(resume.due(), None);
    }

    #[test]
    fn a_turn_claude_starts_after_esc_waits_again() {
        let mut resume = hit();
        resume.cancel();
        assert!(resume.event(&text(), T0 + MIN).is_empty());
        let later = T0 + 20 * MIN;
        assert_eq!(
            resume.event(&limited(Some(later)), T0 + MIN),
            [Action::Waiting {
                at_ms: later + GRACE_MS
            }]
        );
    }

    #[test]
    fn esc_while_idle_holds_nothing() {
        let mut resume = Resume::default();
        resume.event(&user("fix it"), T0);
        resume.event(&ended(true), T0);
        // No wait and no turn: Esc has nothing to stop.
        assert!(resume.cancel().is_empty());
        // The limit told just after the failed turn still resumes it.
        assert_eq!(
            resume.event(&limited(Some(T0 + MIN)), T0),
            [Action::Waiting {
                at_ms: T0 + MIN + GRACE_MS
            }]
        );
    }

    #[test]
    fn a_resumed_run_limited_then_finishing_fine_ends_the_wait() {
        let mut resume = hit();
        let at = resume.due().unwrap();
        resume.tick(at);
        resume.event(&user(CONTINUE), at);
        resume.event(&limited(Some(at + 30 * MIN)), at);
        assert!(resume.event(&ended(false), at).is_empty());
        assert_eq!(resume.due(), None);
        // The failure is gone too: three runs again on the next hit.
        resume.event(&user("again"), at + 60 * MIN);
        resume.event(&limited(Some(at + 70 * MIN)), at + 60 * MIN);
        resume.event(&ended(true), at + 60 * MIN);
        resume_run(&mut resume, false);
        let (_, after) = resume_run(&mut resume, false);
        assert!(matches!(after[..], [Action::Waiting { .. }]));
    }

    #[test]
    fn a_message_the_user_sends_while_waiting_takes_over() {
        let mut resume = hit();
        assert_eq!(
            resume.event(&user("something else"), T0 + MIN),
            [Action::Cancelled]
        );
        assert_eq!(resume.due(), None);
        assert!(resume.tick(T0 + 60 * MIN).is_empty());
    }

    #[test]
    fn a_wait_due_while_claude_runs_a_turn_sends_when_it_ends() {
        let mut resume = hit();
        let at = resume.due().unwrap();
        // Claude starts a turn itself, still running at the due time.
        resume.event(&text(), at - 1);
        assert_eq!(resume.due(), None);
        assert!(resume.tick(at).is_empty());
        assert!(resume.waiting());
        // Its end does not count as the resumed run: it sends now.
        assert_eq!(resume.event(&ended(true), at + 1), [Action::Send]);
        assert!(resume.event(&user(CONTINUE), at + 1).is_empty());
        assert!(resume.event(&ended(false), at + 2).is_empty());
        assert!(!resume.waiting());
        // Ended before the due time, it waits on.
        let mut resume = hit();
        let at = resume.due().unwrap();
        resume.event(&text(), at - 2);
        assert!(resume.event(&ended(false), at - 1).is_empty());
        assert_eq!(resume.due(), Some(at));
    }

    #[test]
    fn a_wait_due_while_claude_runs_a_turn_sends_when_claude_exits() {
        let mut resume = hit();
        let at = resume.due().unwrap();
        resume.event(&text(), at - 1);
        assert!(resume.tick(at).is_empty());
        let gone = Event::Ended {
            reason: "exit".into(),
        };
        assert_eq!(resume.event(&gone, at + 1), [Action::Send]);
        // Exited before the due time, it waits on.
        let mut resume = hit();
        let at = resume.due().unwrap();
        resume.event(&text(), at - 2);
        assert!(resume.event(&gone, at - 1).is_empty());
        assert_eq!(resume.due(), Some(at));
    }

    #[test]
    fn a_failed_run_waits_again_with_a_growing_backoff() {
        let mut resume = hit();
        let (at, after) = resume_run(&mut resume, false);
        assert_eq!(
            after,
            [Action::Waiting {
                at_ms: at + 1 + BACKOFF_MS
            }]
        );
        let (at, after) = resume_run(&mut resume, false);
        assert_eq!(
            after,
            [Action::Waiting {
                at_ms: at + 1 + 2 * BACKOFF_MS
            }]
        );
    }

    #[test]
    fn it_stops_after_three_failed_runs() {
        let mut resume = hit();
        resume_run(&mut resume, false);
        resume_run(&mut resume, false);
        let (_, after) = resume_run(&mut resume, false);
        assert_eq!(after, [Action::GaveUp]);
        assert_eq!(resume.due(), None);
        // A later hit starts over, with three runs again.
        resume.event(&user("again"), T0 + 60 * MIN);
        let reset = T0 + 70 * MIN;
        assert_eq!(
            resume.event(&limited(Some(reset)), T0 + 60 * MIN),
            [Action::Waiting {
                at_ms: reset + GRACE_MS
            }]
        );
    }

    #[test]
    fn a_third_run_limited_again_gives_up_for_good() {
        for reset in [Some(T0 + 60 * MIN), None] {
            let mut resume = hit();
            resume_run(&mut resume, false);
            resume_run(&mut resume, false);
            let at = resume.due().unwrap();
            resume.tick(at);
            resume.event(&user(CONTINUE), at);
            assert_eq!(resume.event(&limited(reset), at), [Action::GaveUp]);
            // The refused run's end starts no new wait.
            assert!(resume.event(&ended(true), at).is_empty());
            assert_eq!(resume.due(), None);
            // Nor a limit told again.
            assert!(resume.event(&limited(reset), at + 1).is_empty());
            assert_eq!(resume.due(), None);
        }
    }

    #[test]
    fn a_success_clears_the_failures() {
        let mut resume = hit();
        resume_run(&mut resume, false);
        resume_run(&mut resume, false);
        resume_run(&mut resume, true);
        // Hit again: three more runs before it stops.
        resume.event(&user("go on"), T0 + 60 * MIN);
        resume.event(&limited(Some(T0 + 70 * MIN)), T0 + 60 * MIN);
        resume.event(&ended(true), T0 + 60 * MIN);
        resume_run(&mut resume, false);
        let (_, after) = resume_run(&mut resume, false);
        assert!(matches!(after[..], [Action::Waiting { .. }]));
    }

    #[test]
    fn a_resumed_run_limited_again_waits_for_the_new_reset() {
        let mut resume = hit();
        let at = resume.due().unwrap();
        resume.tick(at);
        resume.event(&user(CONTINUE), at);
        // Still limited, until later: the later of the reset and the
        // backoff.
        let reset = at + 30 * MIN;
        assert_eq!(
            resume.event(&limited(Some(reset)), at),
            [Action::Waiting {
                at_ms: reset + GRACE_MS
            }]
        );
        // That run's end is not one more failure.
        assert!(resume.event(&ended(true), at).is_empty());
        assert_eq!(resume.due(), Some(reset + GRACE_MS));
    }

    #[test]
    fn a_reset_sooner_than_the_backoff_waits_for_the_backoff() {
        let mut resume = hit();
        let at = resume.due().unwrap();
        resume.tick(at);
        resume.event(&user(CONTINUE), at);
        assert_eq!(
            resume.event(&limited(Some(at)), at),
            [Action::Waiting {
                at_ms: at + BACKOFF_MS
            }]
        );
    }

    #[test]
    fn an_unknown_reset_waits_the_backoff() {
        let mut resume = Resume::default();
        resume.event(&user("fix it"), T0);
        assert_eq!(
            resume.event(&limited(None), T0),
            [Action::Waiting {
                at_ms: T0 + BACKOFF_MS
            }]
        );
    }

    #[test]
    fn a_new_reset_while_waiting_moves_the_wait() {
        let mut resume = hit();
        let later = T0 + 20 * MIN;
        assert_eq!(
            resume.event(&limited(Some(later)), T0 + MIN),
            [Action::Waiting {
                at_ms: later + GRACE_MS
            }]
        );
        // The same again changes nothing.
        assert!(resume.event(&limited(Some(later)), T0 + MIN).is_empty());
    }

    #[test]
    fn a_claude_that_exits_during_a_resumed_run_is_a_failed_run() {
        let mut resume = hit();
        let at = resume.due().unwrap();
        resume.tick(at);
        resume.event(&user(CONTINUE), at);
        let gone = Event::Ended {
            reason: "exit".into(),
        };
        assert_eq!(
            resume.event(&gone, at),
            [Action::Waiting {
                at_ms: at + BACKOFF_MS
            }]
        );
    }

    #[test]
    fn a_send_that_fails_is_a_failed_run() {
        let mut resume = hit();
        let at = resume.due().unwrap();
        resume.tick(at);
        assert_eq!(
            resume.send_failed(at),
            [Action::Waiting {
                at_ms: at + BACKOFF_MS
            }]
        );
        resume.tick(at + BACKOFF_MS);
        resume.send_failed(at + BACKOFF_MS);
        resume.tick(at + 3 * BACKOFF_MS);
        assert_eq!(resume.send_failed(at + 3 * BACKOFF_MS), [Action::GaveUp]);
    }

    #[test]
    fn esc_during_a_resumed_run_is_not_a_failure() {
        let mut resume = hit();
        let at = resume.due().unwrap();
        resume.tick(at);
        resume.event(&user(CONTINUE), at);
        // Stopping the run is not cancelling a wait: no notice.
        assert!(resume.cancel().is_empty());
        assert!(resume.event(&ended(true), at).is_empty());
        assert_eq!(resume.due(), None);
    }

    #[test]
    fn a_refused_turn_after_a_takeover_waits_again() {
        let mut resume = hit();
        resume.event(&user("something else"), T0 + MIN);
        // Refused the same way: no new limit is told.
        assert_eq!(
            resume.event(&ended(true), T0 + MIN),
            [Action::Waiting {
                at_ms: T0 + 5 * MIN + GRACE_MS
            }]
        );
    }

    #[test]
    fn a_refused_turn_after_esc_waits_again() {
        let mut resume = hit();
        resume.cancel();
        resume.event(&user("try again"), T0 + MIN);
        assert_eq!(
            resume.event(&ended(true), T0 + MIN),
            [Action::Waiting {
                at_ms: T0 + 5 * MIN + GRACE_MS
            }]
        );
    }

    #[test]
    fn a_failed_turn_once_the_limit_is_over_does_not_wait() {
        let mut resume = hit();
        resume.event(&user("something else"), T0 + MIN);
        resume.event(&allowed(), T0 + MIN);
        assert!(resume.event(&ended(true), T0 + MIN).is_empty());
        // Nor after the reset passed.
        let mut resume = hit();
        resume.event(&user("later"), T0 + 10 * MIN);
        assert!(resume.event(&ended(true), T0 + 10 * MIN).is_empty());
        assert_eq!(resume.due(), None);
    }

    #[test]
    fn the_wait_ends_when_its_turn_finishes_fine() {
        let mut resume = Resume::default();
        resume.event(&user("fix it"), T0);
        resume.event(&text(), T0);
        assert_eq!(
            resume.event(&limited(Some(T0 + MIN)), T0),
            [Action::Waiting {
                at_ms: T0 + MIN + GRACE_MS
            }]
        );
        // The limit lifts and the turn goes on to finish.
        resume.event(&allowed(), T0);
        assert!(resume.event(&ended(false), T0).is_empty());
        assert!(!resume.waiting());
        assert!(resume.tick(T0 + 60 * MIN).is_empty());
    }

    #[test]
    fn the_wait_of_a_cut_turn_stays_after_a_fine_one() {
        // A wait from a turn that already ended, or a failed resumed run,
        // is not the running turn's.
        let mut resume = hit();
        let due = resume.due();
        resume.event(&ended(false), T0);
        assert_eq!(resume.due(), due);
    }

    #[test]
    fn closing_the_session_ends_the_wait() {
        let mut resume = hit();
        let closed = Event::Ended {
            reason: "closed".into(),
        };
        assert!(resume.event(&closed, T0 + MIN).is_empty());
        assert_eq!(resume.due(), None);
        assert!(resume.tick(T0 + 60 * MIN).is_empty());
        // A claude that exits (such as on sleep) keeps it.
        let mut resume = hit();
        let due = resume.due();
        let gone = Event::Ended {
            reason: "exit".into(),
        };
        assert!(resume.event(&gone, T0 + MIN).is_empty());
        assert_eq!(resume.due(), due);
    }

    #[test]
    fn closing_a_session_whose_claude_exited_ends_the_wait() {
        let mut resume = hit();
        let gone = Event::Ended {
            reason: "exit".into(),
        };
        resume.event(&gone, T0 + MIN);
        resume.close();
        assert_eq!(resume.due(), None);
        assert!(resume.tick(T0 + 60 * MIN).is_empty());
    }

    #[test]
    fn a_plan_no_longer_limited_resumes_at_once() {
        let mut resume = hit();
        // Claude runs a turn of its own; the plan then is fine again.
        resume.event(&text(), T0 + MIN);
        resume.event(&allowed(), T0 + MIN);
        assert_eq!(resume.due(), None, "not while the turn runs");
        assert_eq!(resume.event(&ended(false), T0 + MIN), [Action::Send]);
        // While idle, it falls due at once.
        let mut resume = hit();
        resume.event(&allowed(), T0 + MIN);
        assert_eq!(resume.due(), Some(T0 + MIN));
    }

    #[test]
    fn an_unknown_reset_gives_up_after_about_four_minutes() {
        let mut resume = Resume::default();
        resume.event(&user("fix it"), T0);
        resume.event(&limited(None), T0);
        resume.event(&ended(true), T0);
        let (first, _) = resume_run(&mut resume, false);
        resume_run(&mut resume, false);
        let (last, after) = resume_run(&mut resume, false);
        assert_eq!(after, [Action::GaveUp]);
        assert_eq!(first, T0 + BACKOFF_MS);
        assert_eq!(last, T0 + 4 * BACKOFF_MS + 2);
    }

    #[test]
    fn a_limit_with_no_known_reset_ends_after_the_window() {
        let mut resume = Resume::default();
        resume.event(&user("fix it"), T0);
        resume.event(&limited(None), T0);
        resume.event(&ended(true), T0);
        for _ in 0..MAX_FAILURES {
            resume_run(&mut resume, false);
        }
        // Hours later a new turn fails for another reason (network, 5xx):
        // the limit is long over, so nothing waits.
        let later = T0 + LIMIT_WINDOW_MS;
        resume.event(&user("again"), later);
        assert!(resume.event(&ended(true), later).is_empty());
        assert!(!resume.waiting());
        // Within the window it still counts as limited.
        let mut resume = Resume::default();
        resume.event(&limited(None), T0);
        resume.event(&user("fix it"), T0 + MIN);
        assert_eq!(
            resume.event(&ended(true), T0 + MIN),
            [Action::Waiting {
                at_ms: T0 + MIN + BACKOFF_MS
            }]
        );
    }

    #[test]
    fn the_notices_read_as_the_spec_says() {
        let clock = |ms: u64| format!("t{ms}");
        assert_eq!(
            Action::Waiting { at_ms: 5 }.notice(clock),
            "limit reached · resumes at t5 · esc cancels"
        );
        assert_eq!(Action::Send.notice(clock), "limit reset · continuing");
        assert_eq!(
            Action::GaveUp.notice(clock),
            "auto-resume stopped after 3 failed runs"
        );
        assert_eq!(Action::Cancelled.notice(clock), "auto-resume cancelled");
    }
}
