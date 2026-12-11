//! The event bus: every backend event passes through its interceptors, in the
//! order they were added, before it is logged and broadcast.

use std::sync::Arc;

use h7_protocol::event::AgentEvent;

pub trait Interceptor: Send + Sync {
    /// Return the events to forward: the same one, a changed one, none, or several.
    fn intercept(&self, session_id: &str, event: AgentEvent) -> Vec<AgentEvent>;
}

#[derive(Default)]
pub struct EventBus {
    interceptors: Vec<Arc<dyn Interceptor>>,
}

impl EventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, interceptor: Arc<dyn Interceptor>) {
        self.interceptors.push(interceptor);
    }

    /// Runs `event` through every interceptor; each one sees what the previous produced.
    pub fn process(&self, session_id: &str, event: AgentEvent) -> Vec<AgentEvent> {
        let mut events = vec![event];
        for interceptor in &self.interceptors {
            events = events
                .into_iter()
                .flat_map(|e| interceptor.intercept(session_id, e))
                .collect();
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn text(t: &str) -> AgentEvent {
        AgentEvent::AssistantText {
            text: t.into(),
            partial: false,
        }
    }

    fn raw() -> AgentEvent {
        AgentEvent::Raw {
            backend: "fake".into(),
            data: json!({"x": 1}),
        }
    }

    struct DropRaw;
    impl Interceptor for DropRaw {
        fn intercept(&self, _: &str, event: AgentEvent) -> Vec<AgentEvent> {
            match event {
                AgentEvent::Raw { .. } => vec![],
                other => vec![other],
            }
        }
    }

    struct DoubleText;
    impl Interceptor for DoubleText {
        fn intercept(&self, _: &str, event: AgentEvent) -> Vec<AgentEvent> {
            match event {
                AgentEvent::AssistantText { .. } => vec![event.clone(), event],
                other => vec![other],
            }
        }
    }

    /// Appends its tag to every `AssistantText`, to show the order interceptors run in.
    struct Tag(&'static str);
    impl Interceptor for Tag {
        fn intercept(&self, _: &str, event: AgentEvent) -> Vec<AgentEvent> {
            match event {
                AgentEvent::AssistantText { text, partial } => vec![AgentEvent::AssistantText {
                    text: text + self.0,
                    partial,
                }],
                other => vec![other],
            }
        }
    }

    #[test]
    fn empty_bus_returns_the_event_unchanged() {
        assert_eq!(EventBus::new().process("s", text("a")), vec![text("a")]);
    }

    #[test]
    fn interceptor_can_drop_events() {
        let mut bus = EventBus::new();
        bus.add(Arc::new(DropRaw));
        assert_eq!(bus.process("s", raw()), vec![]);
        assert_eq!(bus.process("s", text("a")), vec![text("a")]);
    }

    #[test]
    fn interceptor_can_multiply_events() {
        let mut bus = EventBus::new();
        bus.add(Arc::new(DoubleText));
        assert_eq!(bus.process("s", text("a")), vec![text("a"), text("a")]);
        assert_eq!(bus.process("s", raw()), vec![raw()]);
    }

    #[test]
    fn interceptors_run_in_the_order_added() {
        let mut bus = EventBus::new();
        bus.add(Arc::new(Tag("1")));
        bus.add(Arc::new(Tag("2")));
        assert_eq!(bus.process("s", text("a")), vec![text("a12")]);
    }
}
