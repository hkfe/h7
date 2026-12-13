//! The event bus: every event passes through its interceptors, in the order
//! they were added, before it is recorded. Interceptors are awaited; the
//! caller holds no session lock meanwhile.

use std::sync::Arc;

use h7_protocol::event::AgentEvent;
use serde::Serialize;
use tokio::sync::broadcast;

use crate::memory::MemoryChange;

/// What hooks asked for that can only happen once the event they saw is recorded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AfterRecord {
    /// `ctx.approve(id, allowed)` calls, in the order made.
    pub approvals: Vec<(String, bool)>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Processed {
    pub events: Vec<AgentEvent>,
    pub after: AfterRecord,
}

#[async_trait::async_trait]
pub trait Interceptor: Send + Sync {
    /// The events to pass on: the same one, a changed one, none, or several.
    async fn intercept(
        &self,
        session_id: &str,
        event: AgentEvent,
        after: &mut AfterRecord,
    ) -> Vec<AgentEvent>;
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

    pub fn is_empty(&self) -> bool {
        self.interceptors.is_empty()
    }

    /// Runs `event` through every interceptor; each one sees, one event at a
    /// time, what the previous one produced.
    pub async fn process(&self, session_id: &str, event: AgentEvent) -> Processed {
        let mut after = AfterRecord::default();
        let mut events = vec![event];
        for interceptor in &self.interceptors {
            let mut next = Vec::with_capacity(events.len());
            for event in events {
                next.extend(interceptor.intercept(session_id, event, &mut after).await);
            }
            events = next;
        }
        Processed { events, after }
    }
}

/// Server-wide news for plugins, beside the per-session events. Never recorded
/// in a session log and never changed by plugins.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerTopic {
    MemoryChanged(MemoryChange),
    SessionCreated(SessionCreated),
}

/// A session was created, by the user, a plugin or a session. Published
/// once it is listed, before its prompt is sent; never for a session that
/// comes back after a restart.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SessionCreated {
    pub session: String,
    pub backend: String,
    pub cwd: std::path::PathBuf,
    /// The model it was created with; `None`: the agent's default.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub permission_mode: Option<String>,
    /// Its first message, if it was created with one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt: Option<String>,
    pub creator: h7_protocol::methods::Origin,
}

/// The names a plugin can pass to `h7.on` for server topics.
pub const TOPIC_NAMES: [&str; 2] = ["memory_changed", "session_created"];

const TOPIC_CAPACITY: usize = 256;

#[derive(Clone)]
pub struct Topics(broadcast::Sender<ServerTopic>);

impl Topics {
    pub fn new() -> Self {
        Self(broadcast::channel(TOPIC_CAPACITY).0)
    }

    /// Nobody listening is fine.
    pub fn publish(&self, topic: ServerTopic) {
        let _ = self.0.send(topic);
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ServerTopic> {
        self.0.subscribe()
    }
}

impl Default for Topics {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_protocol::plugin::MemoryScope;
    use serde_json::json;
    use std::path::PathBuf;

    #[tokio::test]
    async fn topics_reach_every_subscriber() {
        let topics = Topics::new();
        let mut a = topics.subscribe();
        let mut b = topics.subscribe();
        let change = MemoryChange {
            scope: MemoryScope::Global,
            project: None,
            session: None,
            key: "k".into(),
            deleted: false,
            by: Some("p".into()),
        };
        topics.publish(ServerTopic::MemoryChanged(change.clone()));
        assert_eq!(
            a.recv().await.unwrap(),
            ServerTopic::MemoryChanged(change.clone())
        );
        assert_eq!(b.recv().await.unwrap(), ServerTopic::MemoryChanged(change));
        // Publishing with nobody listening is fine.
        drop((a, b));
        topics.publish(ServerTopic::MemoryChanged(MemoryChange {
            scope: MemoryScope::Session,
            project: None,
            session: Some("s".into()),
            key: "k".into(),
            deleted: true,
            by: None,
        }));
    }

    #[test]
    fn a_topic_serialises_with_its_name() {
        let topic = ServerTopic::MemoryChanged(MemoryChange {
            scope: MemoryScope::Project,
            project: Some(PathBuf::from("/r")),
            session: None,
            key: "k".into(),
            deleted: false,
            by: None,
        });
        let value = serde_json::to_value(&topic).unwrap();
        assert_eq!(value["type"], TOPIC_NAMES[0]);
        assert_eq!(value["scope"], "project");
        assert_eq!(value["key"], "k");
    }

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
    #[async_trait::async_trait]
    impl Interceptor for DropRaw {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            match event {
                AgentEvent::Raw { .. } => vec![],
                other => vec![other],
            }
        }
    }

    struct DoubleText;
    #[async_trait::async_trait]
    impl Interceptor for DoubleText {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            match event {
                AgentEvent::AssistantText { .. } => vec![event.clone(), event],
                other => vec![other],
            }
        }
    }

    /// Appends its tag to every `AssistantText`, to show the order interceptors run in.
    struct Tag(&'static str);
    #[async_trait::async_trait]
    impl Interceptor for Tag {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            _: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            match event {
                AgentEvent::AssistantText { text, partial } => vec![AgentEvent::AssistantText {
                    text: text + self.0,
                    partial,
                }],
                other => vec![other],
            }
        }
    }

    /// Approves "a1" whenever it sees a text, after a yield.
    struct Approver;
    #[async_trait::async_trait]
    impl Interceptor for Approver {
        async fn intercept(
            &self,
            _: &str,
            event: AgentEvent,
            after: &mut AfterRecord,
        ) -> Vec<AgentEvent> {
            tokio::task::yield_now().await;
            after.approvals.push(("a1".into(), true));
            vec![event]
        }
    }

    #[tokio::test]
    async fn empty_bus_returns_the_event_unchanged() {
        let bus = EventBus::new();
        assert!(bus.is_empty());
        assert_eq!(
            bus.process("s", text("a")).await,
            Processed {
                events: vec![text("a")],
                after: AfterRecord::default()
            }
        );
    }

    #[tokio::test]
    async fn interceptor_can_drop_events() {
        let mut bus = EventBus::new();
        bus.add(Arc::new(DropRaw));
        assert_eq!(bus.process("s", raw()).await.events, vec![]);
        assert_eq!(bus.process("s", text("a")).await.events, vec![text("a")]);
    }

    #[tokio::test]
    async fn interceptor_can_multiply_events() {
        let mut bus = EventBus::new();
        bus.add(Arc::new(DoubleText));
        assert_eq!(
            bus.process("s", text("a")).await.events,
            vec![text("a"), text("a")]
        );
        assert_eq!(bus.process("s", raw()).await.events, vec![raw()]);
    }

    #[tokio::test]
    async fn interceptors_run_in_the_order_added() {
        let mut bus = EventBus::new();
        bus.add(Arc::new(Tag("1")));
        bus.add(Arc::new(Tag("2")));
        assert!(!bus.is_empty());
        assert_eq!(bus.process("s", text("a")).await.events, vec![text("a12")]);
    }

    #[tokio::test]
    async fn approvals_are_collected_across_interceptors() {
        let mut bus = EventBus::new();
        bus.add(Arc::new(Approver));
        bus.add(Arc::new(DoubleText));
        bus.add(Arc::new(Approver));
        let out = bus.process("s", text("a")).await;
        assert_eq!(out.events, vec![text("a"), text("a")]);
        // The second Approver saw two events.
        assert_eq!(out.after.approvals, vec![("a1".to_string(), true); 3]);
    }
}
