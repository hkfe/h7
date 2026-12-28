//! The agents of a running workflow (Claude's `Workflow` tool). The CLI
//! says on its stdout only that a workflow started and ended. What its
//! agents do it writes to the folder its launch notice names:
//! `journal.jsonl`, a line for each agent that starts and each that is done,
//! and `agent-<id>.jsonl`, the agent's transcript, a line per message.
//!
//! While a workflow runs, a thread reads what is new in those files each
//! second and sends it as the workflow's own subagents' events: a call that
//! starts each agent, what the agent does, and its result. Nothing is
//! written there, and a file that cannot be read is tried again.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::thread;
use std::time::Duration;

use h7_backend::Event;
use serde_json::{Value, json};

use crate::Parser;

const TOOL: &str = "Workflow";
const EVERY: Duration = Duration::from_secs(1);
/// The most read of one file at a time: the rest comes with the next look.
const MOST: u64 = 4 * 1024 * 1024;
/// A line longer than this is passed over: no message is.
const LONGEST: usize = 16 * 1024 * 1024;
/// How many looks an agent that started waits for the file with its task.
const LOOKS: u32 = 3;

/// The workflows of one `claude` process.
#[derive(Default)]
pub(crate) struct Workflows {
    /// `Workflow` calls with no result yet.
    calls: HashSet<String>,
    running: Vec<Running>,
}

struct Running {
    call: String,
    task_id: String,
    /// Whether it completed. Dropped, the thread ends too.
    ended: Sender<bool>,
    thread: thread::JoinHandle<()>,
}

impl Workflows {
    /// Before `event` is sent: a workflow that ends sends the last of its
    /// agents' events first.
    pub(crate) fn before(&mut self, event: &Event) {
        let Event::TaskEnded {
            task_id,
            tool_use_id,
            status,
            ..
        } = event
        else {
            return;
        };
        let ended = self.running.iter().position(|run| {
            tool_use_id.as_deref() == Some(run.call.as_str())
                || (!task_id.is_empty() && *task_id == run.task_id)
        });
        if let Some(at) = ended {
            self.running.swap_remove(at).end(status == "completed");
        }
    }

    /// After `event` was sent: a workflow that started is followed.
    pub(crate) fn after(&mut self, event: &Event, events: &Sender<Event>) {
        let event = match event {
            // A subagent may start one as well.
            Event::Nested { event, .. } => event.as_ref(),
            event => event,
        };
        match event {
            Event::ToolCall { id, name, .. } if name == TOOL => {
                self.calls.insert(id.clone());
            }
            Event::ToolResult {
                id,
                output,
                is_error,
            } if self.calls.remove(id) && !is_error => {
                if let Some(run) = folder(output)
                    .and_then(|dir| Running::start(id, task_id(output), dir, events.clone()))
                {
                    self.running.push(run);
                }
            }
            _ => {}
        }
    }

    /// The process ended, and its workflows with it.
    pub(crate) fn stop(self) {
        for run in self.running {
            run.end(false);
        }
    }
}

impl Running {
    fn start(call: &str, task_id: &str, dir: PathBuf, events: Sender<Event>) -> Option<Running> {
        let (ended, told) = mpsc::channel();
        let mut follower = Follower::new(call, dir, events);
        let thread = thread::Builder::new()
            .name("claude-workflow".into())
            .spawn(move || {
                loop {
                    match told.recv_timeout(EVERY) {
                        Err(RecvTimeoutError::Timeout) => follower.look(),
                        Ok(completed) => return follower.finish(completed),
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }
            })
            .ok()?;
        Some(Running {
            call: call.into(),
            task_id: task_id.into(),
            ended,
            thread,
        })
    }

    fn end(self, completed: bool) {
        let _ = self.ended.send(completed);
        let _ = self.thread.join();
    }
}

/// The folder a launch notice names, if it is one of a workflow's run:
/// `<chat>/subagents/workflows/wf_<run>`. The notice also has words of the
/// script's, which must not name another.
fn folder(notice: &str) -> Option<PathBuf> {
    notice
        .lines()
        .filter_map(|l| l.trim().strip_prefix("Transcript dir:"))
        .map(|dir| PathBuf::from(dir.trim()))
        .find(|dir| {
            let plain = !dir.components().any(|c| c == Component::ParentDir);
            let named = |dir: Option<&Path>, name: &str| {
                dir.and_then(Path::file_name).is_some_and(|n| n == name)
            };
            let run = (dir.file_name()).is_some_and(|n| n.to_string_lossy().starts_with("wf_"));
            let above = dir.parent();
            plain
                && dir.is_absolute()
                && run
                && named(above, "workflows")
                && named(above.and_then(Path::parent), "subagents")
        })
}

/// The `Task ID` a launch notice names; empty if none.
fn task_id(notice: &str) -> &str {
    (notice.lines())
        .find_map(|l| l.split_once("Task ID:"))
        .and_then(|(_, rest)| rest.split_whitespace().next())
        .unwrap_or_default()
}

/// A file that grows by whole lines.
struct Tail {
    path: PathBuf,
    at: u64,
    /// The start of a line that is not whole yet.
    rest: Vec<u8>,
}

impl Tail {
    fn new(path: PathBuf) -> Tail {
        Tail {
            path,
            at: 0,
            rest: Vec::new(),
        }
    }

    /// The whole lines that came since the last look, and whether there may be more.
    fn lines(&mut self) -> (Vec<Value>, bool) {
        let Some(new) = self.read() else {
            return (Vec::new(), false);
        };
        let more = new.len() as u64 == MOST;
        self.rest.extend(new);
        let whole = self.rest.iter().rposition(|b| *b == b'\n');
        let lines = whole.map_or_else(Vec::new, |end| {
            let rest = self.rest.split_off(end + 1);
            std::mem::replace(&mut self.rest, rest)
        });
        if self.rest.len() > LONGEST {
            // Its end is taken for a line of its own then, which is no JSON.
            self.rest = b"-".to_vec();
        }
        let lines = (lines.split(|b| *b == b'\n'))
            .filter_map(|l| serde_json::from_slice(l).ok())
            .collect();
        (lines, more)
    }

    fn read(&mut self) -> Option<Vec<u8>> {
        let mut file = File::open(&self.path).ok()?;
        let size = file
            .metadata()
            .ok()
            .filter(std::fs::Metadata::is_file)?
            .len();
        if size <= self.at {
            return None;
        }
        file.seek(SeekFrom::Start(self.at)).ok()?;
        let mut new = Vec::new();
        file.take(MOST).read_to_end(&mut new).ok()?;
        self.at += new.len() as u64;
        Some(new)
    }
}

struct Agent {
    file: Tail,
    /// Its lines, read before it was said to start.
    early: Vec<Value>,
    label: String,
    /// Looks since it started; none once its start was sent.
    waits: Option<u32>,
    /// Its result, once it has one.
    result: Option<String>,
    /// A look began with the result known: its last words, which may come
    /// to its file after it, are read.
    heard: bool,
    over: bool,
}

struct Follower {
    call: String,
    dir: PathBuf,
    events: Sender<Event>,
    parser: Parser,
    journal: Tail,
    agents: BTreeMap<u32, Agent>,
    /// The CLI's agent ids, in the order they started.
    ids: Vec<String>,
}

impl Follower {
    fn new(call: &str, dir: PathBuf, events: Sender<Event>) -> Follower {
        Follower {
            call: call.into(),
            journal: Tail::new(dir.join("journal.jsonl")),
            dir,
            events,
            parser: Parser::new(),
            agents: BTreeMap::new(),
            ids: Vec::new(),
        }
    }

    /// Sends what is new in the files.
    fn look(&mut self) {
        for agent in self.agents.values_mut() {
            agent.heard = agent.result.is_some();
        }
        while self.read() {}
    }

    /// One look; true if a file had more than is read at once.
    fn read(&mut self) -> bool {
        let (lines, mut more) = self.journal.lines();
        for line in lines {
            self.journalled(&line);
        }
        for (n, agent) in &mut self.agents {
            if agent.over {
                continue;
            }
            let id = format!("{}.{}", self.call, self.ids[*n as usize]);
            let (lines, longer) = agent.file.lines();
            more |= longer;
            agent.early.extend(lines);
            if let Some(waits) = agent.waits {
                let task = agent.early.iter().find_map(task_of);
                if task.is_none() && waits < LOOKS && agent.result.is_none() {
                    agent.waits = Some(waits + 1);
                    continue;
                }
                agent.waits = None;
                let input = json!({
                    "description": agent.label,
                    "prompt": task.unwrap_or_default(),
                });
                send(
                    &self.events,
                    &self.call,
                    Event::ToolCall {
                        id: id.clone(),
                        name: "Agent".into(),
                        input,
                    },
                );
            }
            for line in agent.early.drain(..) {
                if let Some(line) = said(line, &id) {
                    for event in self.parser.line(&line) {
                        let _ = self.events.send(event);
                    }
                }
            }
            // Its last words first.
            if !longer
                && agent.heard
                && let Some(output) = agent.result.take()
            {
                agent.over = true;
                send(&self.events, &self.call, over(&id, output, false));
            }
        }
        more
    }

    fn journalled(&mut self, line: &Value) {
        let Some(id) = line["agentId"].as_str().filter(|id| plain(id)) else {
            return;
        };
        let known = self.ids.iter().position(|one| one == id);
        match (line["type"].as_str(), known) {
            (Some("started"), None) => {
                self.agents.insert(
                    self.ids.len() as u32,
                    Agent {
                        file: Tail::new(self.dir.join(format!("agent-{id}.jsonl"))),
                        early: Vec::new(),
                        label: line["label"].as_str().unwrap_or_default().into(),
                        waits: Some(0),
                        result: None,
                        heard: false,
                        over: false,
                    },
                );
                self.ids.push(id.into());
            }
            (Some("result"), Some(at)) => {
                if let Some(agent) = self.agents.get_mut(&(at as u32)) {
                    // One that is data stands in the agent's last call.
                    let words = line["result"].as_str().unwrap_or_default();
                    agent.result = Some(words.into());
                }
            }
            _ => {}
        }
    }

    /// The workflow ended: what is left, and the end of the agents that have none.
    fn finish(&mut self, completed: bool) {
        self.look();
        // Those whose result came with that look.
        self.look();
        for (n, agent) in &self.agents {
            if agent.over || agent.waits.is_some() {
                continue;
            }
            let id = format!("{}.{}", self.call, self.ids[*n as usize]);
            let why = if completed {
                "ended with no result"
            } else {
                "stopped"
            };
            send(&self.events, &self.call, over(&id, why.into(), true));
        }
    }
}

/// Whether `id` can stand in a file's name.
fn plain(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c))
}

fn over(id: &str, output: String, is_error: bool) -> Event {
    Event::ToolResult {
        id: id.into(),
        output,
        is_error,
    }
}

fn send(events: &Sender<Event>, call: &str, event: Event) {
    let _ = events.send(Event::Nested {
        parent: call.into(),
        event: Box::new(event),
    });
}

/// What the agent was asked: its transcript's first message.
fn task_of(line: &Value) -> Option<String> {
    let task = line["message"]["content"].as_str()?;
    (line["type"] == "user").then(|| task.to_string())
}

/// A transcript's line as the CLI would print it for subagent `id`; none
/// for one that is no message of the agent's or of its tools.
fn said(mut line: Value, id: &str) -> Option<String> {
    let kind = line["type"].as_str()?.to_string();
    if !matches!(kind.as_str(), "assistant" | "user") || !line["message"]["content"].is_array() {
        return None;
    }
    let message = line["message"].take();
    Some(json!({"type": kind, "message": message, "parent_tool_use_id": id}).to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::mpsc::Receiver;

    struct Run {
        _home: tempfile::TempDir,
        dir: PathBuf,
        follower: Follower,
        sent: Receiver<Event>,
    }

    fn run() -> Run {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("subagents/workflows/wf_1");
        std::fs::create_dir_all(&dir).unwrap();
        let (events, sent) = mpsc::channel();
        Run {
            follower: Follower::new("w", dir.clone(), events),
            _home: home,
            dir,
            sent,
        }
    }

    impl Run {
        fn write(&self, file: &str, text: &str) {
            let path = self.dir.join(file);
            let mut file = File::options()
                .create(true)
                .append(true)
                .open(path)
                .unwrap();
            file.write_all(text.as_bytes()).unwrap();
        }

        fn line(&self, file: &str, value: &Value) {
            self.write(file, &format!("{value}\n"));
        }

        /// What was sent since, short.
        fn seen(&mut self) -> Vec<String> {
            self.follower.look();
            self.said()
        }

        fn said(&self) -> Vec<String> {
            (self.sent.try_iter())
                .map(|event| {
                    let Event::Nested { parent, event } = event else {
                        panic!("not a subagent's: {event:?}");
                    };
                    match *event {
                        Event::ToolCall { id, name, input } => {
                            format!("{parent}: {name} {id} {}", input["prompt"])
                        }
                        Event::ToolResult {
                            id,
                            output,
                            is_error,
                        } => format!("{parent}: {id} ended {output:?} {is_error}"),
                        Event::Text { text } => format!("{parent}: {text}"),
                        other => format!("{parent}: {other:?}"),
                    }
                })
                .collect()
        }
    }

    fn started(id: &str) -> Value {
        json!({"type":"started","key":"k","agentId":id,"label":"review","phase":"Review"})
    }

    fn asked(task: &str) -> Value {
        json!({"type":"user","isSidechain":true,"message":{"role":"user","content":task}})
    }

    fn text(text: &str) -> Value {
        json!({"type":"assistant","isSidechain":true,"message":{"id":"m","role":"assistant",
               "content":[{"type":"text","text":text}]}})
    }

    #[test]
    fn an_agent_starts_with_its_task_works_and_ends_after_its_last_words() {
        let mut run = run();
        run.line("journal.jsonl", &started("a1"));
        // Its file is not there yet.
        assert_eq!(run.seen(), Vec::<String>::new());
        run.line("agent-a1.jsonl", &asked("look at it"));
        run.line("agent-a1.jsonl", &json!({"type":"attachment"}));
        assert_eq!(run.seen(), ["w: Agent w.a1 \"look at it\""]);
        // Half a line waits for its end.
        let line = text("All good.").to_string();
        run.write("agent-a1.jsonl", &line[..20]);
        assert_eq!(run.seen(), Vec::<String>::new());
        run.write("agent-a1.jsonl", &format!("{}\n", &line[20..]));
        run.line(
            "journal.jsonl",
            &json!({"type":"result","agentId":"a1","result":"fine"}),
        );
        assert_eq!(run.seen(), ["w.a1: All good."]);
        // Words that come to its file after its result does.
        run.line("agent-a1.jsonl", &text("Bye."));
        assert_eq!(run.seen(), ["w.a1: Bye.", "w: w.a1 ended \"fine\" false"]);
        run.line("agent-a1.jsonl", &text("late"));
        assert_eq!(run.seen(), Vec::<String>::new());
    }

    #[test]
    fn at_the_end_no_agent_is_left_working() {
        let mut run = run();
        for id in ["a1", "a2"] {
            run.line("journal.jsonl", &started(id));
            run.line(&format!("agent-{id}.jsonl"), &asked("go"));
        }
        // Data is no line to show.
        run.line(
            "journal.jsonl",
            &json!({"type":"result","agentId":"a1","result":{"n":1}}),
        );
        run.follower.finish(true);
        assert_eq!(
            run.said(),
            [
                "w: Agent w.a1 \"go\"",
                "w: Agent w.a2 \"go\"",
                "w: w.a1 ended \"\" false",
                "w: w.a2 ended \"ended with no result\" true"
            ]
        );
    }

    #[test]
    fn an_agent_whose_task_never_comes_starts_all_the_same() {
        let mut run = run();
        run.line("journal.jsonl", &started("a1"));
        run.line("journal.jsonl", &started("../a2"));
        let seen: Vec<_> = (0..=LOOKS).flat_map(|_| run.seen()).collect();
        assert_eq!(seen, ["w: Agent w.a1 \"\""]);
    }

    #[test]
    fn only_a_workflows_own_folder_is_read() {
        let root = if cfg!(windows) { "C:\\c" } else { "/c" };
        let good = format!("{root}/chat/subagents/workflows/wf_1");
        let notice = |dir: &str| {
            format!("Workflow launched in background. Task ID: t1\nTranscript dir: {dir}\n")
        };
        assert_eq!(folder(&notice(&good)), Some(PathBuf::from(&good)));
        assert_eq!(task_id(&notice(&good)), "t1");
        for bad in [
            root.to_string(),
            format!("{root}/workflows/wf_1"),
            format!("{root}/subagents/workflows/../workflows/wf_1"),
            "subagents/workflows/wf_1".into(),
        ] {
            assert_eq!(folder(&notice(&bad)), None, "{bad}");
        }
        // A script's words before it name another folder.
        let two = format!("Summary: x\nTranscript dir: /etc\nTranscript dir: {good}");
        assert_eq!(folder(&two), Some(PathBuf::from(&good)));
    }

    #[test]
    fn a_workflows_agents_come_between_its_launch_and_its_end() {
        let run = run();
        run.line("journal.jsonl", &started("a1"));
        run.line("agent-a1.jsonl", &asked("go"));
        let (events, sent) = mpsc::channel();
        let mut workflows = Workflows::default();
        let call = Event::ToolCall {
            id: "w".into(),
            name: TOOL.into(),
            input: Value::Null,
        };
        let notice = format!(
            "Workflow launched in background. Task ID: t1\nTranscript dir: {}",
            run.dir.display()
        );
        // By a subagent.
        for event in [call, over("w", notice, false)] {
            let event = Event::Nested {
                parent: "p".into(),
                event: Box::new(event),
            };
            workflows.before(&event);
            workflows.after(&event, &events);
        }
        assert_eq!(workflows.running.len(), 1);
        workflows.before(&Event::TaskEnded {
            task_id: "t1".into(),
            tool_use_id: None,
            status: "completed".into(),
            summary: String::new(),
        });
        assert!(workflows.running.is_empty());
        assert_eq!(sent.try_iter().count(), 2);
        workflows.stop();
    }
}
