//! The usage limits of the agents' plans: which of their signals plugins
//! hear of (`limit_warning`, `limit_reached`), and what H7 answers a plugin
//! that asks how much room an agent has (`h7.backend_usage`).
//!
//! Three things make the signals unfit to be passed on as they come:
//!
//! - Agents repeat them, in every turn and from every new process, with a
//!   reset time that moves by seconds ([`Heard`]).
//! - A limit belongs to the account, not to a thread. What one thread hears
//!   is what H7 knows of the agent until another hears more ([`Limits`]).
//! - An agent's "all is well" can rest on percentages alone, and Codex says
//!   itself that those do not mean that requests go through again. A limit
//!   seen reached is over only once its reset time has passed, the agent
//!   says outright that it may be used, or it has answered a turn that began
//!   after the limit was reached.

use std::collections::HashMap;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::Duration;

use h7_core::{Core, Event, LimitState, UsageCheck, UsageLimit};
use h7_lua::{BackendUsage, UsageState};

use crate::hub::now_ms;
use crate::{crash, log};

/// Reset times this close together (ms) are the same reset.
const SAME_RESET: u64 = 5 * 60 * 1000;

/// How long (ms) what an agent said holds if it gave no reset time: the
/// shortest window of either agent's plans.
const UNDATED: u64 = 5 * 60 * 60 * 1000;

/// How long an agent may take to say how much is left of its plan.
const CHECK: Duration = Duration::from_secs(5);

/// How much longer than that a plugin waits at most, whatever happens.
const MARGIN: Duration = Duration::from_secs(1);

/// [`CHECK`], or `H7_USAGE_CHECK_MS` (for tests).
fn check_time() -> Duration {
    std::env::var("H7_USAGE_CHECK_MS")
        .ok()
        .and_then(|ms| ms.parse().ok())
        .map_or(CHECK, Duration::from_millis)
}

/// `limit`'s reset time in Unix ms.
fn resets_ms(limit: &UsageLimit) -> Option<u64> {
    limit.resets_at.map(|secs| secs.saturating_mul(1000))
}

/// What of `limit` still holds at `now`, some time after it was said.
/// Nothing of a warning about a window that is over. A limit that is
/// reached loses a reset time that has passed: it was an old one, as the
/// agent refused all the same. While all is well the percentage moves
/// without a word, so it is dropped.
fn holding(mut limit: UsageLimit, now: u64) -> Option<UsageLimit> {
    let over = resets_ms(&limit).is_some_and(|at| at <= now);
    if over && limit.state == LimitState::Warning {
        return None;
    }
    if over {
        limit.resets_at = None;
    }
    if over || limit.state == LimitState::Ok {
        limit.used_percent = None;
    }
    Some(limit)
}

/// A limit a thread's plugins were told of.
struct Told {
    agent: String,
    limit: UsageLimit,
    /// When (Unix ms).
    at: u64,
}

impl Told {
    /// Its window is over, so the next signal is about another one.
    fn over(&self, now: u64) -> bool {
        now >= match resets_ms(&self.limit) {
            Some(resets) => resets.saturating_add(SAME_RESET),
            None => self.at.saturating_add(UNDATED),
        }
    }

    /// Whether `limit` of `agent` is about the same window of time. What
    /// one of the two leaves out does not tell them apart.
    fn same_window(&self, agent: &str, limit: &UsageLimit, now: u64) -> bool {
        let named = match (&self.limit.window, &limit.window) {
            (Some(a), Some(b)) => a == b,
            _ => true,
        };
        let timed = match (resets_ms(&self.limit), resets_ms(limit)) {
            (Some(a), Some(b)) => a.abs_diff(b) < SAME_RESET,
            (Some(a), None) => now < a,
            (None, _) => true,
        };
        self.agent == agent && named && timed
    }
}

/// Follows the limits one thread hears of, over its processes and agents,
/// and picks those its plugins are told: each state once per window.
#[derive(Default)]
pub struct Heard {
    told: Vec<Told>,
    /// What the agent last said, and which agent.
    latest: Option<(String, UsageLimit)>,
    /// The turn that runs began no earlier than this (Unix ms).
    turn_from: u64,
    /// The agent said or did something in this turn.
    answered: bool,
}

impl Heard {
    /// Whether [`Heard::follow`] needs `event`: not the text as it streams.
    pub fn needs(event: &Event) -> bool {
        matches!(
            event,
            Event::UsageLimit(_)
                | Event::UserMessage { .. }
                | Event::Text { .. }
                | Event::ToolCall { .. }
                | Event::TurnEnded { .. }
        )
    }

    /// Follows an event of the thread, which is on `agent`, at `now`. The
    /// limit to tell its plugins, if any; `limits` learns what it says of
    /// the account.
    pub fn follow(
        &mut self,
        agent: &str,
        event: &Event,
        limits: &Limits,
        now: u64,
    ) -> Option<UsageLimit> {
        match event {
            Event::UserMessage { .. } => {
                self.turn_from = now;
                self.answered = false;
            }
            Event::Text { .. } | Event::ToolCall { .. } => self.answered = true,
            Event::TurnEnded {
                is_error, usage, ..
            } => {
                // Claude Code answers some commands itself, in words, and
                // without a request to the model: that says nothing of the
                // account.
                let asked = usage["output_tokens"] != 0;
                if self.answered && asked && !is_error {
                    self.went_through(agent, limits, now);
                }
                self.turn_from = now;
                self.answered = false;
            }
            Event::UsageLimit(limit) => {
                let limit = holding(limit.clone(), now);
                self.latest = limit.clone().map(|limit| (agent.into(), limit));
                let limit = limit?;
                limits.said(agent, &limit, now);
                return self.news(agent, limit, now);
            }
            _ => {}
        }
        None
    }

    /// The agent answered a whole turn: what it last said holds, and a
    /// limit reached before that turn is over.
    fn went_through(&mut self, agent: &str, limits: &Limits, now: u64) {
        let Some(limit) = (self.latest.as_ref())
            .filter(|(by, limit)| by == agent && limit.state != LimitState::Reached)
            .and_then(|(_, limit)| holding(limit.clone(), now))
        else {
            return;
        };
        limits.answered(agent, &limit, self.turn_from, now);
        // Nothing else ends those without a reset time.
        self.told.retain(|told| {
            told.agent != agent || told.limit.resets_at.is_some() || told.limit.state == limit.state
        });
    }

    fn news(&mut self, agent: &str, limit: UsageLimit, now: u64) -> Option<UsageLimit> {
        if limit.state == LimitState::Ok {
            return None;
        }
        self.told.retain(|told| !told.over(now));
        let same = |told: &&mut Told| told.same_window(agent, &limit, now);
        let mut known: Vec<&mut Told> = self.told.iter_mut().filter(same).collect();
        if let Some(told) = (known.iter_mut()).find(|told| told.limit.state == limit.state) {
            // It may know more now, and its reset time may creep.
            told.limit.resets_at = limit.resets_at.or(told.limit.resets_at);
            told.limit.window = limit.window.or(told.limit.window.take());
            return None;
        }
        // Once it is reached, that it is near is no news.
        if (known.iter()).any(|told| told.limit.state == LimitState::Reached) {
            return None;
        }
        self.told.push(Told {
            agent: agent.into(),
            limit: limit.clone(),
            at: now,
        });
        Some(limit)
    }
}

/// What was last known of an account, and when (Unix ms).
#[derive(Clone)]
struct Seen {
    limit: UsageLimit,
    at: u64,
}

impl Seen {
    fn holds(&self, now: u64) -> bool {
        now < resets_ms(&self.limit).unwrap_or(self.at.saturating_add(UNDATED))
    }

    fn reached(&self) -> bool {
        self.limit.state == LimitState::Reached
    }
}

/// What asking a backend gave, for everyone who waits for it.
#[derive(Clone)]
struct Asked {
    /// Its name for people.
    name: String,
    /// When it was asked (Unix ms).
    at: u64,
    check: UsageCheck,
}

/// What H7 knows of each agent's account, by backend id.
#[derive(Default)]
pub struct Limits {
    seen: Mutex<HashMap<String, Seen>>,
    /// The backends being asked now, and who waits for each: two plugins
    /// that ask at once start one program.
    asking: Mutex<HashMap<String, Vec<Sender<Asked>>>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

impl Limits {
    /// An agent said `limit` in a thread.
    fn said(&self, agent: &str, limit: &UsageLimit, now: u64) {
        let mut seen = lock(&self.seen);
        let reached = (seen.get(agent)).is_some_and(|s| s.reached() && s.holds(now));
        if limit.state == LimitState::Reached || !reached {
            let limit = limit.clone();
            seen.insert(agent.into(), Seen { limit, at: now });
        }
    }

    /// An agent whose last word was `limit` answered a turn that began at
    /// `from` or later. A limit another thread hit since then stays: this
    /// turn may have got through just before.
    fn answered(&self, agent: &str, limit: &UsageLimit, from: u64, now: u64) {
        let mut seen = lock(&self.seen);
        let since = (seen.get(agent)).is_some_and(|s| s.reached() && s.holds(now) && s.at >= from);
        if !since {
            let limit = limit.clone();
            seen.insert(agent.into(), Seen { limit, at: now });
        }
    }

    /// The answer about `agent`, from what asking it gave and what threads
    /// heard.
    fn judge(&self, agent: &str, asked: Asked, now: u64) -> BackendUsage {
        let mut seen = lock(&self.seen);
        let known = seen.get(agent).filter(|s| s.holds(now)).cloned();
        let reached = known.clone().filter(Seen::reached);
        match asked.check {
            UsageCheck::Known { limit, allowed } => {
                if let Some(reached) = reached
                    && (reached.at >= asked.at
                        || (allowed != Some(true) && limit.state != LimitState::Reached))
                {
                    return usage(agent, reached);
                }
                if (allowed.is_some() || limit.state == LimitState::Reached)
                    && let Some(limit) = holding(limit.clone(), now)
                {
                    // As of when it was asked: the next question may come in
                    // the millisecond this answer does, and counts for more.
                    let at = asked.at;
                    seen.insert(agent.into(), Seen { limit, at });
                }
                usage(agent, Seen { limit, at: now })
            }
            UsageCheck::Unknown { why } => match reached {
                Some(reached) => usage(agent, reached),
                None => unknown(agent, why, now),
            },
            UsageCheck::Unsupported => match known {
                Some(known) => usage(agent, known),
                None => {
                    let why = format!("{} has not said lately how much is left", asked.name);
                    unknown(agent, why, now)
                }
            },
        }
    }

    /// How much room backend `id` has. It waits for the answer, up to
    /// [`CHECK`] and a little: call it on a thread of its own. Only a
    /// backend a thread may start on is asked, and whether it is one is read
    /// from `config.toml` right before.
    pub fn ask(self: &Arc<Self>, core: &Arc<Core>, id: &str) -> BackendUsage {
        let time = check_time();
        let (reply, answer) = mpsc::channel();
        let first = {
            let mut asking = lock(&self.asking);
            let waiting = asking.entry(id.into()).or_default();
            waiting.push(reply);
            waiting.len() == 1
        };
        if first {
            let (limits, core, id) = (Arc::clone(self), Arc::clone(core), id.to_string());
            thread::spawn(move || {
                let asked = crash::guarded(|| ask_backend(&core, &id, time));
                // Also if it panicked: the next call asks again.
                let waiting = lock(&limits.asking).remove(&id).unwrap_or_default();
                if let Ok(asked) = asked {
                    if let UsageCheck::Unknown { why } = &asked.check {
                        log::write(format!("usage of {id}: unknown: {why}"));
                    }
                    for reply in waiting {
                        let _ = reply.send(asked.clone());
                    }
                }
            });
        }
        let asked = answer
            .recv_timeout(time + MARGIN)
            .unwrap_or_else(|_| Asked {
                name: id.into(),
                at: now_ms(),
                check: UsageCheck::Unknown {
                    why: format!("{id} gave no answer in time"),
                },
            });
        self.judge(id, asked, now_ms())
    }
}

/// Asks backend `id` itself, if it is enabled.
fn ask_backend(core: &Core, id: &str, time: Duration) -> Asked {
    let at = now_ms();
    let registry = core.backends().registry;
    match registry.get(id) {
        Some(backend) => Asked {
            name: backend.name().into(),
            at,
            check: backend.check_usage(time),
        },
        None => {
            let why = match registry.list().into_iter().find(|b| b.id == id) {
                Some(off) => format!("{} is not enabled", off.name),
                None => format!("no backend {id:?}"),
            };
            Asked {
                name: id.into(),
                at,
                check: UsageCheck::Unknown { why },
            }
        }
    }
}

fn usage(agent: &str, seen: Seen) -> BackendUsage {
    BackendUsage {
        backend: agent.into(),
        state: seen.limit.state.into(),
        used_percent: seen.limit.used_percent,
        resets_at_ms: resets_ms(&seen.limit).filter(|at| *at > now_ms()),
        window: seen.limit.window,
        why: None,
        at_ms: seen.at,
    }
}

fn unknown(agent: &str, why: String, now: u64) -> BackendUsage {
    BackendUsage {
        backend: agent.into(),
        state: UsageState::Unknown,
        used_percent: None,
        resets_at_ms: None,
        window: None,
        why: Some(why),
        at_ms: now,
    }
}

#[cfg(test)]
mod tests;
