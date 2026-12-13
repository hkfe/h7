//! Keeps each session's plugin status segments current: recomputed when the
//! session's state or usage changes, or the plugins change, at most every
//! [`STATUS_INTERVAL`].

use std::sync::Arc;
use std::time::Duration;

use h7_protocol::event::{AgentEvent, SessionState};
use tokio::sync::broadcast;

use crate::plugins::PluginHost;
use crate::session::{Session, SessionUpdate};

pub const STATUS_INTERVAL: Duration = Duration::from_millis(250);

/// Runs until the session has exited or the plugin host is gone.
pub(crate) async fn drive(session: Arc<Session>, plugins: Arc<dyn PluginHost>) {
    // No replay is needed: the usage totals live in the log.
    let mut live = session.subscribe(u64::MAX).live;
    let mut changes = plugins.changes();
    let mut status_dirty = plugins.status_dirty();
    let mut last: Option<tokio::time::Instant> = None;
    // A host that has dropped its sender never changes again; the session's
    // own updates still drive the status.
    let mut changes_open = true;
    let mut status_dirty_open = true;
    let mut dirty = true;
    loop {
        if dirty {
            if let Some(last) = last {
                tokio::time::sleep_until(last + STATUS_INTERVAL).await;
            }
            let cx = session.status_cx();
            let segments = plugins.status(&cx).await;
            session.set_status(segments);
            last = Some(tokio::time::Instant::now());
            dirty = false;
            if cx.state == SessionState::Exited {
                return;
            }
        }
        tokio::select! {
            update = live.recv() => match update {
                Ok(SessionUpdate::State(_)) => dirty = true,
                Ok(SessionUpdate::Event {
                    event: AgentEvent::Usage { .. } | AgentEvent::SessionStarted { .. },
                    ..
                }) => dirty = true,
                Ok(_) => {}
                Err(broadcast::error::RecvError::Lagged(_)) => dirty = true,
                Err(broadcast::error::RecvError::Closed) => return,
            },
            changed = changes.changed(), if changes_open => {
                changes_open = changed.is_ok();
                dirty = changes_open;
            }
            changed = status_dirty.changed(), if status_dirty_open => {
                status_dirty_open = changed.is_ok();
                dirty = status_dirty_open;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    use h7_protocol::methods::SessionCreateParams;
    use h7_protocol::plugin::{CommandInfo, PluginInfo, StatusSegment, ToolCallResult, ToolInfo};
    use tokio::sync::watch;
    use tokio::time::Instant;

    use crate::backend::BackendRegistry;
    use crate::backend::fake::FakeBackend;
    use crate::bus::{EventBus, Interceptor};
    use crate::plugins::{CommandArgs, PluginError, SessionActions, StatusCx};
    use crate::session::{SessionManager, SessionOptions};

    const WAIT: Duration = Duration::from_secs(5);

    struct CountingHost {
        calls: Mutex<Vec<Instant>>,
        /// When set, every call answers this text whatever the context.
        fixed: Option<String>,
        changes: watch::Sender<u64>,
    }

    impl CountingHost {
        fn new(fixed: Option<&str>) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                fixed: fixed.map(str::to_string),
                changes: watch::channel(0).0,
            })
        }

        fn calls(&self) -> Vec<Instant> {
            self.calls.lock().unwrap().clone()
        }

        fn bump(&self) {
            self.changes.send_modify(|n| *n += 1);
        }
    }

    #[async_trait::async_trait]
    impl PluginHost for CountingHost {
        async fn start(&self, _actions: Arc<dyn SessionActions>) {}
        async fn stop(&self) {}
        fn interceptor(&self) -> Arc<dyn Interceptor> {
            unreachable!("not used by the status tests")
        }
        fn commands(&self) -> Vec<CommandInfo> {
            Vec::new()
        }
        async fn run_command(
            &self,
            _: &str,
            _: &str,
            _: CommandArgs,
            _: Option<u64>,
        ) -> Result<(), PluginError> {
            Ok(())
        }
        fn tools(&self) -> Vec<ToolInfo> {
            Vec::new()
        }
        async fn call_tool(
            &self,
            _: Option<&str>,
            _: &str,
            _: serde_json::Value,
        ) -> ToolCallResult {
            unreachable!("not used by the status tests")
        }
        async fn status(&self, cx: &StatusCx) -> Vec<StatusSegment> {
            self.calls.lock().unwrap().push(Instant::now());
            let state = serde_json::to_value(cx.state).unwrap();
            let text = self
                .fixed
                .clone()
                .unwrap_or_else(|| format!("{} {}", state.as_str().unwrap(), cx.input_tokens));
            vec![StatusSegment {
                plugin: "p".into(),
                text,
            }]
        }
        fn list(&self) -> Vec<PluginInfo> {
            Vec::new()
        }
        async fn reload(&self, _: Option<&str>) -> Result<Vec<PluginInfo>, PluginError> {
            Ok(Vec::new())
        }
        async fn set_enabled(&self, _: &str, _: bool) -> Result<PluginInfo, PluginError> {
            Err(PluginError::NotFound(String::new()))
        }
        fn changes(&self) -> watch::Receiver<u64> {
            self.changes.subscribe()
        }
    }

    fn manager(plugins: Option<Arc<dyn PluginHost>>) -> SessionManager {
        let mut registry = BackendRegistry::new();
        registry.register(Arc::new(FakeBackend));
        let options = SessionOptions {
            plugins,
            ..SessionOptions::default()
        };
        SessionManager::with_options(registry, EventBus::new(), options)
    }

    fn params(prompt: &str) -> SessionCreateParams {
        SessionCreateParams {
            backend: "fake".into(),
            cwd: std::env::temp_dir(),
            prompt: Some(prompt.into()),
            permission_mode: None,
            model: None,
        }
    }

    fn texts(segments: &[StatusSegment]) -> Vec<&str> {
        segments.iter().map(|s| s.text.as_str()).collect()
    }

    /// Waits until the session's status is `text`, starting from what it has now.
    async fn wait_status(sessions: &SessionManager, id: &str, text: &str) {
        let sub = sessions.subscribe(id, u64::MAX).unwrap();
        if texts(&sub.status) == [text] {
            return;
        }
        let mut live = sub.live;
        tokio::time::timeout(WAIT, async {
            loop {
                if let SessionUpdate::Status(s) = live.recv().await.unwrap()
                    && texts(&s) == [text]
                {
                    return;
                }
            }
        })
        .await
        .unwrap_or_else(|_| panic!("status never became {text:?}"));
    }

    #[tokio::test]
    async fn the_status_follows_state_and_usage() {
        let _home = h7_protocol::test_support::TempHome::new();
        let host = CountingHost::new(None);
        let sessions = manager(Some(host));
        let id = sessions.create(params("hi")).await.unwrap().session_id;
        wait_status(&sessions, &id, "idle 1").await;
        sessions.close_all().await;
    }

    #[tokio::test]
    async fn calls_are_at_least_250_ms_apart() {
        let _home = h7_protocol::test_support::TempHome::new();
        let host = CountingHost::new(None);
        let sessions = manager(Some(host.clone()));
        let id = sessions
            .create(params("burst 300"))
            .await
            .unwrap()
            .session_id;
        sessions.send(&id, "hi".into()).await.unwrap();
        wait_status(&sessions, &id, "idle 1").await;
        let calls = host.calls();
        assert!(calls.len() >= 2, "{} calls", calls.len());
        for pair in calls.windows(2) {
            assert!(
                pair[1] - pair[0] >= STATUS_INTERVAL - Duration::from_millis(5),
                "calls {:?} apart",
                pair[1] - pair[0]
            );
        }
        sessions.close_all().await;
    }

    #[tokio::test]
    async fn a_change_of_the_plugins_recomputes_the_status() {
        let _home = h7_protocol::test_support::TempHome::new();
        let host = CountingHost::new(None);
        let sessions = manager(Some(host.clone()));
        let id = sessions.create(params("hi")).await.unwrap().session_id;
        wait_status(&sessions, &id, "idle 1").await;
        // Let any call still owed to the last event happen first.
        tokio::time::sleep(STATUS_INTERVAL * 2).await;
        let before = host.calls().len();
        host.bump();
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(host.calls().len(), before + 1);
        sessions.close_all().await;
    }

    #[tokio::test]
    async fn an_unchanged_status_is_not_broadcast_again() {
        let _home = h7_protocol::test_support::TempHome::new();
        let host = CountingHost::new(Some("same"));
        let sessions = manager(Some(host.clone()));
        let id = sessions.create(params("hi")).await.unwrap().session_id;
        wait_status(&sessions, &id, "same").await;
        let mut live = sessions.subscribe(&id, u64::MAX).unwrap().live;
        let before = host.calls().len();
        host.bump();
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(host.calls().len() > before, "the host was asked again");
        while let Ok(update) = live.try_recv() {
            assert!(
                !matches!(update, SessionUpdate::Status(_)),
                "a repeated status was broadcast"
            );
        }
        sessions.close_all().await;
    }

    #[tokio::test]
    async fn the_driver_ends_with_the_session() {
        let _home = h7_protocol::test_support::TempHome::new();
        let host = CountingHost::new(None);
        let sessions = manager(None);
        let id = sessions.create(params("hi")).await.unwrap().session_id;
        let session = sessions.get(&id).unwrap();
        let driver = tokio::spawn(drive(session, host.clone()));
        wait_status(&sessions, &id, "idle 1").await;
        sessions.close(&id).await.unwrap();
        tokio::time::timeout(Duration::from_secs(1), driver)
            .await
            .expect("the driver outlived the session")
            .unwrap();
        let calls = host.calls().len();
        tokio::time::sleep(STATUS_INTERVAL * 2).await;
        assert_eq!(host.calls().len(), calls);
    }
}
