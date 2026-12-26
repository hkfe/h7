//! A scripted backend for tests (feature `fake`): no process runs. Each
//! [`Backend::spawn`] makes a [`FakeDriver`]; a test drives it through
//! the [`Handle`] it gets from [`FakeBackend::handles`]: it sees every
//! call the session made and pushes the events the "CLI" emits.

use std::collections::BTreeMap;
use std::io;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};

use crate::{Approval, Backend, Caps, Catalog, Driver, Event, Image, Launch, Probe};

/// What a session asked of a fake driver.
#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Send {
        text: String,
        images: usize,
    },
    /// Given to the running turn ([`Driver::steer`]).
    Steer {
        id: String,
        text: String,
        images: usize,
    },
    Approve {
        request_id: String,
        approval: Approval,
        then_mode: Option<String>,
    },
    Answer {
        request_id: String,
        answers: BTreeMap<String, String>,
    },
    Interrupt,
    SetModel(String),
    SetMode(String),
    Stop,
}

/// One spawned fake: what it was launched with, what it was asked, and
/// the sender of its events (`None` once it stopped: its receiver then
/// disconnects, as a real CLI's does when it exits).
#[derive(Clone)]
pub struct Handle {
    pub launch: Launch,
    pub calls: Arc<Mutex<Vec<Call>>>,
    events: Arc<Mutex<Option<Sender<Event>>>>,
}

impl Handle {
    /// Emits an event, as if the CLI wrote it. Nothing once it stopped.
    pub fn emit(&self, event: Event) {
        if let Some(events) = self
            .events
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_ref()
        {
            let _ = events.send(event);
        }
    }

    /// Ends it as if the process exited: `Ended`, then the receiver
    /// disconnects. Only the first call does anything.
    pub fn exit(&self, reason: &str) {
        let events = self.events.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(events) = events {
            let _ = events.send(Event::Ended {
                reason: reason.into(),
            });
        }
    }

    pub fn calls(&self) -> Vec<Call> {
        self.calls.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

/// How a fake answers a message on its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Reply {
    /// It does not: the test emits every event.
    #[default]
    Silent,
    /// `Started` (first message only), `Text { "echo: <message>" }`, then
    /// `TurnEnded`.
    Echo,
}

#[derive(Default)]
struct Script {
    handles: Vec<Handle>,
    fail_approve: bool,
    fail_interrupt: bool,
    fail_spawn: Option<String>,
    /// The next launches do not take a message mid-turn.
    no_steer: bool,
    /// The next stop waits for this (see [`FakeBackend::hold_stop`]).
    stop_waits: Option<Receiver<()>>,
}

/// A backend whose drivers are scripted by the test.
#[derive(Clone)]
pub struct FakeBackend {
    id: String,
    caps: Caps,
    catalog: Catalog,
    reply: Reply,
    isolates_untrusted: bool,
    script: Arc<Mutex<Script>>,
}

impl FakeBackend {
    pub fn new(id: &str) -> FakeBackend {
        FakeBackend {
            id: id.into(),
            caps: Caps {
                text_deltas: true,
                resume: true,
                ..Caps::default()
            },
            catalog: Catalog::default(),
            reply: Reply::Silent,
            isolates_untrusted: false,
            script: Arc::default(),
        }
    }

    pub fn with_caps(mut self, caps: Caps) -> FakeBackend {
        self.caps = caps;
        self
    }

    pub fn with_catalog(mut self, catalog: Catalog) -> FakeBackend {
        self.catalog = catalog;
        self
    }

    pub fn with_reply(mut self, reply: Reply) -> FakeBackend {
        self.reply = reply;
        self
    }

    pub fn isolating_untrusted(mut self, yes: bool) -> FakeBackend {
        self.isolates_untrusted = yes;
        self
    }

    /// Every later `approve` fails, as if the CLI had gone.
    pub fn fail_approve(&self, fail: bool) {
        self.script().fail_approve = fail;
    }

    /// Whether the next launches take a message mid-turn ([`Driver::steers`]).
    pub fn launch_steering(&self, steers: bool) {
        self.script().no_steer = !steers;
    }

    /// Every later `interrupt` fails, as if the CLI's stdin had broken.
    pub fn fail_interrupt(&self, fail: bool) {
        self.script().fail_interrupt = fail;
    }

    /// Every later spawn fails with `why`.
    pub fn fail_spawn(&self, why: Option<&str>) {
        self.script().fail_spawn = why.map(String::from);
    }

    /// The next driver to stop records it, then waits until the sender
    /// returned sends or is dropped: as a CLI that takes a moment to exit.
    pub fn hold_stop(&self) -> mpsc::Sender<()> {
        let (go, wait) = mpsc::channel();
        self.script().stop_waits = Some(wait);
        go
    }

    /// The drivers spawned so far, oldest first.
    pub fn handles(&self) -> Vec<Handle> {
        self.script().handles.clone()
    }

    fn script(&self) -> std::sync::MutexGuard<'_, Script> {
        self.script.lock().unwrap_or_else(|p| p.into_inner())
    }
}

impl Backend for FakeBackend {
    fn id(&self) -> &str {
        &self.id
    }

    fn name(&self) -> &str {
        "Fake"
    }

    fn caps(&self) -> Caps {
        self.caps.clone()
    }

    fn probe(&self) -> Probe {
        Probe {
            available: true,
            version: Some("0.0.0-fake".into()),
            logged_in: Some(true),
            why: None,
        }
    }

    fn catalog(&self) -> io::Result<Catalog> {
        Ok(self.catalog.clone())
    }

    fn spawn(&self, launch: &Launch) -> io::Result<(Box<dyn Driver>, Receiver<Event>)> {
        let mut script = self.script();
        if let Some(why) = &script.fail_spawn {
            return Err(io::Error::new(io::ErrorKind::NotFound, why.clone()));
        }
        let (events, receiver) = mpsc::channel();
        let handle = Handle {
            launch: launch.clone(),
            calls: Arc::default(),
            events: Arc::new(Mutex::new(Some(events))),
        };
        script.handles.push(handle.clone());
        // A fork is a new chat with an id of its own.
        let session_id = (launch.resume.clone())
            .filter(|_| !launch.fork)
            .unwrap_or_else(|| format!("{}-{}", self.id, script.handles.len()));
        Ok((
            Box::new(FakeDriver {
                handle,
                reply: self.reply,
                session_id,
                started: false,
                steers: self.caps.steer && !script.no_steer,
                script: Arc::clone(&self.script),
            }),
            receiver,
        ))
    }

    fn isolates_untrusted(&self) -> bool {
        self.isolates_untrusted
    }
}

/// The driver [`FakeBackend`] spawns.
pub struct FakeDriver {
    handle: Handle,
    reply: Reply,
    session_id: String,
    started: bool,
    steers: bool,
    script: Arc<Mutex<Script>>,
}

impl FakeDriver {
    fn record(&self, call: Call) {
        (self.handle.calls.lock().unwrap_or_else(|p| p.into_inner())).push(call);
    }
}

impl Driver for FakeDriver {
    fn send(&mut self, text: &str, images: &[Image]) -> io::Result<()> {
        self.record(Call::Send {
            text: text.into(),
            images: images.len(),
        });
        if self.reply == Reply::Echo {
            if !self.started {
                self.started = true;
                self.handle.emit(Event::Started {
                    session_id: self.session_id.clone(),
                    model: self
                        .handle
                        .launch
                        .model
                        .clone()
                        .unwrap_or_else(|| "fake".into()),
                    cwd: self.handle.launch.cwd.display().to_string(),
                    permission_mode: (self.handle.launch.mode.clone())
                        .unwrap_or_else(|| "default".into()),
                    tools: Vec::new(),
                    mcp_servers: Vec::new(),
                    slash_commands: Vec::new(),
                });
            }
            self.handle.emit(Event::Text {
                text: format!("echo: {text}"),
            });
            self.handle.emit(Event::TurnEnded {
                usage: json!({}),
                context_tokens: 0,
                context_window: 0,
                cost_usd: 0.0,
                duration_ms: 0,
                is_error: false,
            });
        }
        Ok(())
    }

    fn approve(
        &mut self,
        request_id: &str,
        _input: &Value,
        approval: Approval,
        then_mode: Option<&str>,
    ) -> io::Result<()> {
        if self
            .script
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .fail_approve
        {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "fake has exited"));
        }
        self.record(Call::Approve {
            request_id: request_id.into(),
            approval,
            then_mode: then_mode.map(String::from),
        });
        Ok(())
    }

    fn answer(
        &mut self,
        request_id: &str,
        _input: &Value,
        answers: &BTreeMap<String, String>,
    ) -> io::Result<()> {
        self.record(Call::Answer {
            request_id: request_id.into(),
            answers: answers.clone(),
        });
        Ok(())
    }

    fn interrupt(&mut self) -> io::Result<()> {
        if self
            .script
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .fail_interrupt
        {
            return Err(io::Error::new(
                io::ErrorKind::BrokenPipe,
                "fake stdin broke",
            ));
        }
        self.record(Call::Interrupt);
        Ok(())
    }

    fn steers(&self) -> bool {
        self.steers
    }

    /// Recorded as a send; the test says what becomes of it, with the ids
    /// in [`Handle::steered`].
    fn steer(&mut self, id: &str, text: &str, images: &[Image]) -> io::Result<()> {
        self.record(Call::Steer {
            id: id.into(),
            text: text.into(),
            images: images.len(),
        });
        Ok(())
    }

    fn set_model(&mut self, model: &str) -> io::Result<()> {
        self.record(Call::SetModel(model.into()));
        Ok(())
    }

    fn set_mode(&mut self, mode: &str) -> io::Result<()> {
        self.record(Call::SetMode(mode.into()));
        Ok(())
    }

    fn set_stall_timeout(&mut self, _stall: Duration) {}

    fn stop(self: Box<Self>) {
        self.stop_within(Duration::ZERO);
    }

    fn stop_within(self: Box<Self>, _grace: Duration) -> bool {
        self.record(Call::Stop);
        let waits = (self.script.lock().unwrap_or_else(|p| p.into_inner()))
            .stop_waits
            .take();
        if let Some(waits) = waits {
            let _ = waits.recv();
        }
        self.handle.exit("fake stopped");
        false
    }
}

impl Drop for FakeDriver {
    /// Dropped without a stop, it exits too.
    fn drop(&mut self) {
        self.handle.exit("fake dropped");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_model_label_is_its_catalog_name_else_its_id_without_a_suffix() {
        use crate::ModelInfo;
        let model = ModelInfo {
            id: "gpt-6".into(),
            name: "GPT 6".into(),
            ..ModelInfo::default()
        };
        let fake = FakeBackend::new("fake").with_catalog(Catalog {
            models: vec![model],
            ..Catalog::default()
        });
        assert_eq!(fake.model_label("gpt-6"), "GPT 6");
        assert_eq!(fake.model_label("o9[1m]"), "o9");
        assert_eq!(fake.model_label("plain"), "plain");
        assert_eq!(crate::without_suffix("a]"), "a]");
    }

    #[test]
    fn an_echo_fake_answers_and_records_what_it_was_asked() {
        let fake = FakeBackend::new("fake").with_reply(Reply::Echo);
        let launch = Launch {
            cwd: ".".into(),
            ..Launch::default()
        };
        let (mut driver, events) = fake.spawn(&launch).unwrap();
        driver.send("hi", &[]).unwrap();
        driver.send("again", &[]).unwrap();
        driver.set_mode("plan").unwrap();
        let seen: Vec<Event> = events.try_iter().collect();
        assert!(matches!(&seen[0], Event::Started { session_id, .. } if session_id == "fake-1"));
        assert_eq!(
            seen[1],
            Event::Text {
                text: "echo: hi".into()
            }
        );
        assert!(matches!(seen[2], Event::TurnEnded { .. }));
        // `Started` once only.
        assert_eq!(
            seen[3],
            Event::Text {
                text: "echo: again".into()
            }
        );
        let handle = &fake.handles()[0];
        assert_eq!(handle.calls().last(), Some(&Call::SetMode("plan".into())));
        driver.stop();
        assert_eq!(handle.calls().last(), Some(&Call::Stop));
    }

    #[test]
    fn a_fake_can_fail_approvals_and_spawns() {
        let fake = FakeBackend::new("fake");
        let (mut driver, _events) = fake.spawn(&Launch::default()).unwrap();
        fake.fail_approve(true);
        assert!(
            driver
                .approve("r1", &json!({}), Approval::Allow, None)
                .is_err()
        );
        fake.fail_approve(false);
        driver
            .approve("r1", &json!({}), Approval::Allow, Some("default"))
            .unwrap();
        assert_eq!(
            fake.handles()[0].calls(),
            [Call::Approve {
                request_id: "r1".into(),
                approval: Approval::Allow,
                then_mode: Some("default".into()),
            }]
        );
        fake.fail_spawn(Some("not installed"));
        assert!(fake.spawn(&Launch::default()).is_err());
    }

    #[test]
    fn a_stopped_or_dropped_fake_ends_once_then_disconnects() {
        let fake = FakeBackend::new("fake");
        let (driver, events) = fake.spawn(&Launch::default()).unwrap();
        driver.stop();
        let handle = fake.handles()[0].clone();
        handle.emit(Event::Text {
            text: "late".into(),
        });
        assert!(matches!(events.recv().unwrap(), Event::Ended { .. }));
        assert!(events.recv().is_err());
        let (driver, events) = fake.spawn(&Launch::default()).unwrap();
        drop(driver);
        assert!(matches!(events.recv().unwrap(), Event::Ended { .. }));
        assert!(events.recv().is_err());
    }

    #[test]
    fn a_forked_fake_gets_a_chat_id_of_its_own() {
        let fake = FakeBackend::new("fake").with_reply(Reply::Echo);
        let launch = Launch {
            resume: Some("c9".into()),
            fork: true,
            ..Launch::default()
        };
        let (mut driver, events) = fake.spawn(&launch).unwrap();
        driver.send("hi", &[]).unwrap();
        assert!(
            matches!(events.recv().unwrap(), Event::Started { session_id, .. } if session_id == "fake-1")
        );
    }

    #[test]
    fn a_resumed_fake_keeps_the_chat_id() {
        let fake = FakeBackend::new("fake").with_reply(Reply::Echo);
        let launch = Launch {
            resume: Some("c9".into()),
            ..Launch::default()
        };
        let (mut driver, events) = fake.spawn(&launch).unwrap();
        driver.send("hi", &[]).unwrap();
        assert!(
            matches!(events.recv().unwrap(), Event::Started { session_id, .. } if session_id == "c9")
        );
    }
}
