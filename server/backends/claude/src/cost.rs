//! Claude Code's `result` line says `total_cost_usd`: what the process has
//! cost since it started, growing with each turn. The contract's
//! `TurnEnded.cost_usd` is what one turn cost (the API backend reports it
//! so, and the usage book and the thread's cost add turns up), so the
//! driver turns the running total into each turn's share.

use h7_backend_contract::rpc::RpcResponse;
use h7_backend_contract::{BackendEvent, EventBody, LineHandler};

/// Wraps the parser: each main-agent `TurnEnded` cost becomes what that
/// turn added to the process's total.
#[derive(Debug)]
pub struct TurnCosts<H> {
    inner: H,
    /// The process's total at the last turn end.
    total: f64,
}

impl<H> TurnCosts<H> {
    pub fn new(inner: H) -> TurnCosts<H> {
        TurnCosts { inner, total: 0.0 }
    }

    /// The wrapped handler.
    pub fn inner_mut(&mut self) -> &mut H {
        &mut self.inner
    }

    fn per_turn(&mut self, mut events: Vec<BackendEvent>) -> Vec<BackendEvent> {
        for event in &mut events {
            if event.agent.is_some() {
                continue;
            }
            if let EventBody::TurnEnded {
                cost_usd: Some(cost),
                ..
            } = &mut event.body
                && cost.is_finite()
            {
                let total = *cost;
                // A total below the last one is a count started again:
                // all of it is this turn's.
                *cost = if total >= self.total {
                    total - self.total
                } else {
                    total
                };
                self.total = total;
            }
        }
        events
    }
}

impl<H: LineHandler> LineHandler for TurnCosts<H> {
    fn line(&mut self, line: &str) -> Vec<BackendEvent> {
        let events = self.inner.line(line);
        self.per_turn(events)
    }

    fn end(&mut self) -> Vec<BackendEvent> {
        let events = self.inner.end();
        self.per_turn(events)
    }

    fn take_replies(&mut self) -> Vec<String> {
        self.inner.take_replies()
    }

    fn take_responses(&mut self) -> Vec<RpcResponse> {
        self.inner.take_responses()
    }
}
