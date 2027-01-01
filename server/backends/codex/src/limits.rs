//! What Codex says about its account's usage limits, as H7's [`Limits`].

use h7_backend_contract::{EventBody as Event, Limits};
use serde_json::Value;

const FIVE_HOURS: u64 = 300;
const WEEK: u64 = 10080;

/// The parts of a `RateLimitSnapshot` H7 reads.
#[derive(Debug, Default, Clone)]
struct Snapshot {
    primary: Value,
    secondary: Value,
    credits: Value,
}

impl Snapshot {
    /// Updates are sparse: what one leaves out still holds.
    fn merge(&mut self, value: &Value) {
        for (field, kept) in [
            ("primary", &mut self.primary),
            ("secondary", &mut self.secondary),
            ("credits", &mut self.credits),
        ] {
            if value[field].is_object() {
                *kept = value[field].clone();
            }
        }
    }

    /// Requests go through past the plan's own limits.
    fn pays_for_more(&self) -> bool {
        self.credits["hasCredits"] == true || self.credits["unlimited"] == true
    }

    /// The window of `minutes`: how much of it is used (0 to 1) and when it
    /// resets (Unix ms).
    fn window(&self, minutes: u64) -> Option<(f64, Option<u64>)> {
        let window = [&self.primary, &self.secondary]
            .into_iter()
            .find(|w| w["windowDurationMins"] == minutes)?;
        // Some go a little over; far over is another unit.
        let used = window["usedPercent"].as_f64()?;
        let used = (0.0..=200.0)
            .contains(&used)
            .then(|| used.min(100.0) / 100.0)?;
        Some((used, unix_ms(&window["resetsAt"])))
    }

    /// As H7 has it. While `limited`, the reset is that of the window that
    /// is used up; of two, of the one that resets last; with none full, of
    /// the fuller one.
    fn limits(&self, limited: bool) -> Limits {
        let (session, weekly) = (self.window(FIVE_HOURS), self.window(WEEK));
        let blocks = (session.into_iter().chain(weekly))
            .max_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
        Limits {
            session: session.map(|w| w.0),
            weekly: weekly.map(|w| w.0),
            resets_at_ms: blocks.and_then(|w| w.1).filter(|_| limited),
            limited,
            paid_extra: !limited && self.pays_for_more() && self.used_up(),
        }
    }

    /// Whether a window of the plan is used up.
    fn used_up(&self) -> bool {
        let full = |minutes| self.window(minutes).is_some_and(|w| w.0 >= 1.0);
        full(FIVE_HOURS) || full(WEEK)
    }

    /// Whether a window is used up, and nothing more is paid for.
    fn full(&self) -> bool {
        !self.pays_for_more() && self.used_up()
    }

    /// Whether `value` (this snapshot as Codex sent it) names a limit that
    /// is reached. A workspace's limits also stop paid credits; a name H7
    /// does not know says nothing.
    fn names_reached(&self, value: &Value) -> bool {
        match value["rateLimitReachedType"].as_str() {
            Some("rate_limit_reached") => !self.pays_for_more(),
            Some(
                "workspace_owner_credits_depleted"
                | "workspace_member_credits_depleted"
                | "workspace_owner_usage_limit_reached"
                | "workspace_member_usage_limit_reached",
            ) => true,
            _ => false,
        }
    }
}

/// A time Codex gives in Unix seconds, or in milliseconds (told apart by
/// size: seconds that large are thousands of years away).
fn unix_ms(value: &Value) -> Option<u64> {
    let time = value.as_f64().filter(|t| *t >= 1.0 && *t < 1e15)?;
    Some(if time >= 1e11 { time } else { time * 1000.0 } as u64)
}

/// Whether `error` (a `TurnError`) says the usage limit refused the turn.
fn refused(error: &Value) -> bool {
    error["codexErrorInfo"] == "usageLimitExceeded"
}

/// Follows one thread's limits. Codex warns that low percentages or a
/// passed reset do not mean requests go through again, so a limit once
/// reached stays so until Codex answers a whole turn.
#[derive(Debug, Default)]
pub(crate) struct Follow {
    /// The plan's ordinary limit, `codex`. A model's own limit is only told
    /// once it refuses a turn: it may be another model's.
    plan: Snapshot,
    /// The last one reported, whatever its name: what a refusal is about.
    latest: Snapshot,
    reached: Option<Limits>,
    /// Codex answered in this turn.
    answered: bool,
    /// What was last told.
    told: Option<Limits>,
}

impl Follow {
    /// `account/rateLimits/updated`.
    pub(crate) fn updated(&mut self, params: &Value) -> Option<Event> {
        let value = &params["rateLimits"];
        let id = value["limitId"].as_str().unwrap_or("codex");
        if !id.eq_ignore_ascii_case("codex") {
            self.latest = Snapshot::default();
            self.latest.merge(value);
            return None;
        }
        self.plan.merge(value);
        self.latest = self.plan.clone();
        if self.reached.is_none() && (self.plan.names_reached(value) || self.plan.full()) {
            self.reached = Some(self.plan.limits(true));
        }
        self.report()
    }

    /// A turn's error; `retrying` if Codex goes on by itself.
    pub(crate) fn error(&mut self, error: &Value, retrying: bool) -> Option<Event> {
        if retrying || !refused(error) {
            return None;
        }
        self.reached = Some(self.latest.limits(true));
        self.report()
    }

    /// The model said something.
    pub(crate) fn answered(&mut self) {
        self.answered = true;
    }

    /// `turn/completed`.
    pub(crate) fn turn_ended(&mut self, turn: &Value) -> Option<Event> {
        let answered = std::mem::take(&mut self.answered);
        if refused(&turn["error"]) {
            return self.error(&turn["error"], false);
        }
        if self.reached.is_none() || !answered || turn["status"] != "completed" {
            return None;
        }
        self.reached = None;
        self.report()
    }

    fn report(&mut self) -> Option<Event> {
        let now = (self.reached.clone()).unwrap_or_else(|| self.plan.limits(false));
        if self.told.as_ref() == Some(&now) || (self.told.is_none() && now == Limits::default()) {
            return None;
        }
        self.told = Some(now.clone());
        Some(Event::Limits(now))
    }
}

/// The result of `account/rateLimits/read`; `None` if it says nothing.
pub fn read(result: &Value) -> Option<Limits> {
    let value = &result["rateLimits"];
    let mut snapshot = Snapshot::default();
    snapshot.merge(value);
    let limited = match result["ordinaryUsageAllowed"].as_bool() {
        Some(allowed) => !allowed && !snapshot.pays_for_more(),
        None => snapshot.names_reached(value) || snapshot.full(),
    };
    let limits = snapshot.limits(limited);
    (limited || limits != Limits::default() || result["ordinaryUsageAllowed"] == true)
        .then_some(limits)
}

#[cfg(test)]
mod tests;
