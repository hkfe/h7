//! What Codex says about its account's usage limits.

use h7_backend::limit::{LimitReports, percent, unix_seconds};
use h7_backend::{Event, LimitState, UsageCheck, UsageLimit};
use serde_json::Value;

/// From how much of a window used H7 calls it near its limit: where Codex
/// itself starts to offer a switch to a smaller model.
const NEAR: f64 = 90.0;

/// The parts of a `RateLimitSnapshot` H7 reads.
#[derive(Debug, Default, Clone)]
struct Snapshot {
    primary: Value,
    secondary: Value,
    credits: Value,
}

impl Snapshot {
    fn of(value: &Value) -> Self {
        let mut snapshot = Self::default();
        snapshot.merge(value);
        snapshot
    }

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

    /// The window with the least left, as a limit in `state`. Of two used
    /// up, the one that resets last: until then requests are refused.
    fn limit(&self, state: LimitState) -> UsageLimit {
        [&self.primary, &self.secondary]
            .into_iter()
            .filter_map(|window| {
                Some(UsageLimit {
                    state,
                    used_percent: Some(percent(&window["usedPercent"], 100.0)?),
                    resets_at: unix_seconds(&window["resetsAt"]),
                    window: window["windowDurationMins"].as_u64().map(window_name),
                })
            })
            .max_by(|a, b| {
                let rank = |l: &UsageLimit| l.used_percent.unwrap_or(0.0).min(100.0);
                (rank(a).total_cmp(&rank(b))).then(a.resets_at.cmp(&b.resets_at))
            })
            .unwrap_or_else(|| UsageLimit::new(state))
    }

    /// The limit as its percentages have it, or `None` without any.
    fn judged(&self) -> Option<UsageLimit> {
        let mut limit = self.limit(LimitState::Ok);
        let used = limit.used_percent?;
        if used >= 100.0 && !self.pays_for_more() {
            limit.state = LimitState::Reached;
        } else if used >= NEAR {
            limit.state = LimitState::Warning;
        }
        Some(limit)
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

fn window_name(minutes: u64) -> String {
    match minutes {
        300 => "five_hour".into(),
        10080 => "seven_day".into(),
        _ => format!("{minutes}_minutes"),
    }
}

/// Whether `error` (a `TurnError`) says the usage limit refused the turn.
fn refused(error: &Value) -> bool {
    error["codexErrorInfo"] == "usageLimitExceeded"
}

/// Follows one thread's limits. Codex warns that low percentages or a
/// passed reset do not mean requests go through again, so a limit once
/// reached stays so until Codex answers a whole turn.
#[derive(Debug, Default)]
pub(crate) struct Limits {
    /// The plan's ordinary limit, `codex`. A model's own limit is only
    /// told once it refuses a turn: it may be another model's.
    plan: Snapshot,
    /// The last one reported, whatever its name: what a refusal is about.
    latest: Snapshot,
    reached: Option<UsageLimit>,
    /// Codex answered in this turn.
    answered: bool,
    reports: LimitReports,
}

impl Limits {
    /// `account/rateLimits/updated`.
    pub(crate) fn updated(&mut self, params: &Value) -> Option<Event> {
        let value = &params["rateLimits"];
        let id = value["limitId"].as_str().unwrap_or("codex");
        if !id.eq_ignore_ascii_case("codex") {
            self.latest = Snapshot::of(value);
            return None;
        }
        self.plan.merge(value);
        self.latest = self.plan.clone();
        if self.reached.is_none() && self.plan.names_reached(value) {
            self.reached = Some(self.plan.limit(LimitState::Reached));
        }
        self.report()
    }

    /// A turn's error; `retrying` if Codex goes on by itself.
    pub(crate) fn error(&mut self, error: &Value, retrying: bool) -> Option<Event> {
        if retrying || !refused(error) {
            return None;
        }
        self.reached = Some(self.latest.limit(LimitState::Reached));
        self.report()
    }

    /// The model said something.
    pub(crate) fn answered(&mut self) {
        self.answered = true;
    }

    /// `turn/completed`.
    pub(crate) fn turn_ended(&mut self, turn: &Value) -> Option<Event> {
        let answered = std::mem::take(&mut self.answered);
        if let Some(event) = self.error(&turn["error"], false) {
            return Some(event);
        }
        if self.reached.is_none() || !answered || turn["status"] != "completed" {
            return None;
        }
        self.reached = None;
        // Without percentages, the answer alone says the limit cleared.
        self.report().or_else(|| match self.reached {
            Some(_) => None,
            None => self.reports.report(self.plan.limit(LimitState::Ok)),
        })
    }

    fn report(&mut self) -> Option<Event> {
        if self.reached.is_none() {
            let limit = self.plan.judged()?;
            if limit.state != LimitState::Reached {
                return self.reports.report(limit);
            }
            self.reached = Some(limit);
        }
        self.reports.report(self.reached.clone()?)
    }
}

/// The result of `account/rateLimits/read`.
pub(crate) fn read(result: &Value) -> UsageCheck {
    let value = &result["rateLimits"];
    let snapshot = Snapshot::of(value);
    let allowed = result["ordinaryUsageAllowed"].as_bool();
    let judged = snapshot.judged();
    let named = snapshot.names_reached(value);
    let state = match (allowed, &judged) {
        _ if named && allowed != Some(true) => LimitState::Reached,
        (Some(false), _) if snapshot.pays_for_more() => LimitState::Warning,
        (Some(false), _) => LimitState::Reached,
        (Some(true), Some(limit)) if limit.state != LimitState::Ok => LimitState::Warning,
        (Some(true), _) => LimitState::Ok,
        (None, Some(limit)) => limit.state,
        (None, None) => {
            return UsageCheck::Unknown {
                why: "codex reported no usage".into(),
            };
        }
    };
    UsageCheck::Known {
        limit: snapshot.limit(state),
        allowed,
    }
}

#[cfg(test)]
mod tests;
