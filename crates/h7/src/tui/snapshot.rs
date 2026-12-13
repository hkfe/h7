//! Pictures of the UI for pull requests, drawn without a terminal.
//!
//! Each scene is an `App` brought into a representative state by feeding it
//! the same `Action`s the runtime would, drawn by the real `view::draw` and
//! `Theme` on a 100x30 `TestBackend`, and written out as an SVG: one text run
//! per stretch of cells of one style, on the cells' background colours.
//!
//! This module is compiled for the tests only, so it never reaches the
//! shipped binary. To write the pictures:
//!
//! ```text
//! H7_SNAPSHOT_DIR=out cargo test -p h7 --bin h7 tui::snapshot::tests::write_snapshots -- --ignored --exact
//! ```
//!
//! which leaves `<scene>.svg` for every scene and `scenes.tsv` (name, tab,
//! caption) in `out`.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::fmt::Write as _;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use h7_protocol::event::{AgentEvent, NoticeLevel, SessionState, ToolKind};
use h7_protocol::methods::{SessionInfo, capability};
use h7_protocol::plugin::{CommandInfo, StatusSegment};
use h7_protocol::tunnel::{
    Direction, Envelope, MessageKind, RecentMessage, StoredEnvelope, TunnelActivity,
    TunnelStatusKind, Via,
};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::{Buffer, Cell};
use ratatui::style::{Color, Modifier};
use serde_json::json;
use unicode_width::UnicodeWidthStr;

use super::app::{Action, App, Effect, Mode};
use super::theme::Theme;
use super::view;
use crate::screensaver::{Animation, Grain};

const COLUMNS: u16 = 100;
const ROWS: u16 = 30;

/// The hour whose palette the pictures are painted in.
const HOUR: f64 = 20.0;

const CWD: &str = "/work/project";
const SESSION: &str = "7f3a9c";

/// Cell size in pixels, and the margin around the grid.
const CELL_W: f64 = 9.0;
const CELL_H: f64 = 19.0;
const FONT_SIZE: f64 = 15.0;
const MARGIN: f64 = 12.0;

/// The terminal the theme is made for: light text on black.
const DEFAULT_FG: [u8; 3] = [212, 212, 216];
const DEFAULT_BG: [u8; 3] = [12, 12, 16];

/// A picture to take: a file name, a caption and the model to draw.
pub struct Scene {
    pub name: &'static str,
    pub caption: &'static str,
    pub app: App,
}

/// Every scene, in the order a reader should see them.
pub fn scenes() -> Vec<Scene> {
    vec![
        Scene {
            name: "empty",
            caption: "No session yet: the H7 mark and a hint",
            app: sized(app(&[])),
        },
        Scene {
            name: "transcript",
            caption: "A transcript with tool calls of several kinds, results, notices and plugin status segments",
            app: transcript(),
        },
        Scene {
            name: "live",
            caption: "Live events: a folded reasoning row and a running command's last lines",
            app: live(),
        },
        Scene {
            name: "approval",
            caption: "A pending approval: the bar above the input",
            app: approval(false),
        },
        Scene {
            name: "approval-details",
            caption: "The approval's full input (v)",
            app: approval(true),
        },
        Scene {
            name: "help",
            caption: "The help overlay (F1), with plugin commands",
            app: help(),
        },
        Scene {
            name: "switcher",
            caption: "The session switcher (Ctrl+S)",
            app: switcher(),
        },
        Scene {
            name: "completion",
            caption: "Slash-command completion (Tab) listing the matches",
            app: completion(),
        },
        Scene {
            name: "mentions",
            caption: "@ mentions: a plugin's items (its provider at the right) above the matching files",
            app: mentions(),
        },
        Scene {
            name: "completion-items",
            caption: "A plugin argument's rich completion items, with labels and details",
            app: completion_items(),
        },
        Scene {
            name: "jobs",
            caption: "/jobs: the plugins' durable jobs with state, plugin and age",
            app: jobs(false),
        },
        Scene {
            name: "jobs-detail",
            caption: "/jobs, Enter: one job's details, with c to cancel",
            app: jobs(true),
        },
        Scene {
            name: "plugins",
            caption: "/plugins: installed plugins with state, version, updates and commands",
            app: plugins(PluginsScene::Installed),
        },
        Scene {
            name: "plugins-browse",
            caption: "/plugins, Tab: the registries' plugins, installed ones marked",
            app: plugins(PluginsScene::Browse),
        },
        Scene {
            name: "plugins-approve",
            caption: "/plugins, a: every permission a plugin asks for, approved with y",
            app: plugins(PluginsScene::Approve),
        },
        Scene {
            name: "refused",
            caption: "A message a plugin refused: back in the input, the reason in the status line",
            app: refused(),
        },
        Scene {
            name: "tunnel-transcript",
            caption: "AgentTunnel: a message in, one out with its status, and the status rule while an ask waits",
            app: tunnel_transcript(),
        },
        Scene {
            name: "tunnel-switcher",
            caption: "The switcher's tunnel badges: unread messages and the session one waits on",
            app: tunnel_switcher(),
        },
        Scene {
            name: "tunnel-inbox",
            caption: "/inbox: the session's messages; Enter opens the sender",
            app: tunnel_inbox(),
        },
        Scene {
            name: "tunnel-overlay",
            caption: "/tunnel: the last messages between sessions",
            app: tunnel_overlay(),
        },
        Scene {
            name: "plugin-diff",
            caption: "A plugin's diff overlay (h7.ui diff widget), in the transcript's diff colours",
            app: plugin_diff_overlay(),
        },
        Scene {
            name: "screensaver",
            caption: "The idle screensaver: every session, those at work and those waiting for an approval",
            app: screensaver(),
        },
        Scene {
            name: "plugin-diff-event",
            caption: "A plugin's custom event with a diff under its lines",
            app: plugin_diff_event(),
        },
    ]
}

/// Draws `app` with the real view and theme, or, in its screensaver mode,
/// one frame of the real screensaver from a fixed board.
pub fn draw(app: &App) -> Buffer {
    let theme = Theme::for_hour(HOUR, false);
    let mut terminal = Terminal::new(TestBackend::new(COLUMNS, ROWS)).unwrap();
    if *app.mode() == Mode::Screensaver {
        let mut animation = Animation::with_seed(Grain::Braille, 7);
        let saver = super::SaverFrame {
            running: Duration::from_secs(6),
            exit: None,
            caps: app.caps(),
            theme: &theme,
            census: app.saver_census(),
        };
        terminal
            .draw(|frame| super::draw_screensaver(frame, &mut animation, &saver))
            .unwrap();
    } else {
        terminal
            .draw(|frame| view::draw(frame, app, &theme))
            .unwrap();
    }
    terminal.backend().buffer().clone()
}

// ----- scenes -----

/// The instant the scenes' models start at.
fn epoch() -> Instant {
    static EPOCH: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    *EPOCH.get_or_init(Instant::now)
}

fn app(extra: &[&str]) -> App {
    app_idle(extra, None)
}

/// `app`, with the screensaver after `idle_after` without input.
fn app_idle(extra: &[&str], idle_after: Option<Duration>) -> App {
    let mut capabilities: Vec<String> = [
        capability::TURNS,
        capability::APPROVALS,
        capability::UNSUBSCRIBE,
    ]
    .iter()
    .chain(extra)
    .map(|c| (*c).to_owned())
    .collect();
    capabilities.dedup();
    App::new(PathBuf::from(CWD), capabilities, idle_after, epoch())
}

fn sized(mut app: App) -> App {
    app.update(Action::Resize(COLUMNS, ROWS));
    app
}

fn info(id: &str, cwd: &str, created_at_ms: u64, state: SessionState) -> SessionInfo {
    SessionInfo {
        id: id.into(),
        backend: "claude".into(),
        cwd: PathBuf::from(cwd),
        state,
        created_at_ms,
        last_seq: 0,
        queued: 0,
        pending_approvals: 0,
        model: Some("opus".into()),
        mode: None,
        labels: Default::default(),
        suspended: false,
        resumable: false,
        creator: Default::default(),
        mode_origin: Default::default(),
    }
}

/// An app attached to `SESSION` in this cwd, one of three sessions.
fn attached(extra: &[&str]) -> App {
    let mut app = sized(app(extra));
    app.update(Action::Sessions(vec![
        info("2b81e0", "/work/other", 1, SessionState::Running),
        info(SESSION, CWD, 2, SessionState::Idle),
        info("c05d44", "/home/dev/notes", 3, SessionState::Exited),
    ]));
    app
}

fn feed(app: &mut App, events: Vec<AgentEvent>) {
    for (seq, event) in (1..).zip(events) {
        app.update(Action::Event {
            session_id: SESSION.into(),
            seq,
            event,
        });
    }
}

fn key(code: KeyCode) -> Action {
    Action::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn ctrl(c: char) -> Action {
    Action::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

fn tool(id: &str, name: &str, kind: ToolKind, input: serde_json::Value) -> AgentEvent {
    AgentEvent::ToolCall {
        id: id.into(),
        name: name.into(),
        kind,
        input,
    }
}

fn result(id: &str, output: &str, is_error: bool) -> AgentEvent {
    AgentEvent::ToolResult {
        id: id.into(),
        output: json!(output),
        is_error,
    }
}

fn conversation() -> Vec<AgentEvent> {
    vec![
        AgentEvent::UserMessage {
            text: "Why does the config loader ignore H7_HOME on Windows?".into(),
            turn: Some(1),
        },
        AgentEvent::AssistantText {
            text: "Let me look at how the home directory is resolved.".into(),
            partial: false,
        },
        tool(
            "t1",
            "Read",
            ToolKind::Read,
            json!({"file_path": "crates/h7-server/src/home.rs"}),
        ),
        result("t1", "pub fn home() -> PathBuf {", false),
        tool(
            "t2",
            "Grep",
            ToolKind::Search,
            json!({"pattern": "H7_HOME", "path": "crates"}),
        ),
        result("t2", "crates/h7-server/src/home.rs:12", false),
        tool(
            "t3",
            "Bash",
            ToolKind::Shell,
            json!({"command": "cargo test -p h7-server home"}),
        ),
        result("t3", "error: test failed, to rerun pass `-p h7-server`", true),
        tool(
            "t4",
            "Edit",
            ToolKind::Edit,
            json!({"file_path": "crates/h7-server/src/home.rs"}),
        ),
        result("t4", "ok", false),
        tool(
            "t5",
            "WebFetch",
            ToolKind::Web,
            json!({"url": "https://doc.rust-lang.org/std/env/fn.var_os.html"}),
        ),
        tool(
            "t6",
            "notes.add",
            ToolKind::Plugin,
            json!({"text": "H7_HOME fixed on Windows"}),
        ),
        result("t6", "saved", false),
        AgentEvent::Notice {
            level: NoticeLevel::Info,
            text: "plugin notes reloaded".into(),
        },
        AgentEvent::Notice {
            level: NoticeLevel::Warn,
            text: "plugin git-status took 1.2s".into(),
        },
        AgentEvent::AssistantText {
            text: "`var_os` was read before the override was set. The fix:\n\n```rust\nlet home = env::var_os(\"H7_HOME\").map(PathBuf::from);\n```\n\nThe tests pass now."
                .into(),
            partial: false,
        },
        AgentEvent::Usage {
            input_tokens: 48_210,
            output_tokens: 3_904,
            cost_usd: Some(0.42),
            context_tokens: None,
            context_window: None,
        },
        AgentEvent::TurnCompleted {
            is_error: false,
            result: None,
            turn: Some(1),
        },
    ]
}

fn transcript() -> App {
    let mut app = attached(&[capability::COMMANDS]);
    feed(&mut app, conversation());
    app.update(Action::Status {
        session_id: SESSION.into(),
        segments: vec![
            StatusSegment {
                plugin: "git-status".into(),
                text: "main +2".into(),
            },
            StatusSegment {
                plugin: "notes".into(),
                text: "3 notes".into(),
            },
        ],
    });
    app
}

fn live() -> App {
    let mut app = attached(&[]);
    let t0 = epoch();
    app.update(Action::Tick(t0));
    let thought = "The loader joins H7_HOME before checking it is absolute; \
                   the Windows test should show it.";
    let live = |app: &mut App, event: AgentEvent| {
        app.update(Action::Live {
            session_id: SESSION.into(),
            event,
        });
    };
    feed(
        &mut app,
        vec![AgentEvent::UserMessage {
            text: "Run the server tests and fix what fails".into(),
            turn: Some(1),
        }],
    );
    live(
        &mut app,
        AgentEvent::Reasoning {
            id: "r1".into(),
            text: thought.into(),
            partial: true,
            summary: false,
        },
    );
    app.update(Action::Tick(t0 + Duration::from_millis(4200)));
    let events = vec![
        AgentEvent::Reasoning {
            id: "r1".into(),
            text: thought.into(),
            partial: false,
            summary: false,
        },
        AgentEvent::AssistantText {
            text: "Running the server tests first.".into(),
            partial: false,
        },
        tool(
            "t1",
            "Bash",
            ToolKind::Shell,
            json!({"command": "cargo test -p h7-server"}),
        ),
    ];
    for (seq, event) in (2..).zip(events) {
        app.update(Action::Event {
            session_id: SESSION.into(),
            seq,
            event,
        });
    }
    for chunk in [
        "running 438 tests\ntest backend::claude::tests::args ... ok\n",
        "test live::tests::the_tail_keeps_open_calls ... ok\n",
        "test home::tests::h7_home_on_windows ... ",
    ] {
        live(
            &mut app,
            AgentEvent::ToolProgress {
                id: "t1".into(),
                chunk: chunk.into(),
                stream: h7_protocol::event::OutputStream::Stdout,
                elapsed_ms: None,
            },
        );
    }
    app.update(Action::Tick(t0 + Duration::from_millis(7400)));
    app
}

fn approval(details: bool) -> App {
    let mut app = attached(&[]);
    let mut events = conversation();
    events.truncate(6);
    events.push(AgentEvent::ApprovalRequested {
        id: "a1".into(),
        tool: "Bash".into(),
        kind: ToolKind::Shell,
        input: json!({"command": "rm -rf target/debug/incremental", "timeout": 60}),
    });
    feed(&mut app, events);
    if details {
        // Past the second during which a new approval's keys are ignored.
        app.update(Action::Tick(epoch() + Duration::from_secs(2)));
        app.update(key(KeyCode::Char('v')));
    }
    app
}

fn commands() -> Vec<CommandInfo> {
    let command = |name: &str, description: &str, plugin: &str| CommandInfo {
        name: name.into(),
        description: description.into(),
        plugin: plugin.into(),
        args: Vec::new(),
    };
    vec![
        command("notes", "List saved notes", "notes"),
        command("note-add", "Save a note", "notes"),
        command("status", "Show the git status", "git-status"),
    ]
}

fn help() -> App {
    let mut app = attached(&[capability::COMMANDS]);
    app.update(Action::Commands {
        commands: commands(),
        keys: Vec::new(),
        mentions: Vec::new(),
    });
    app.update(key(KeyCode::F(1)));
    app
}

fn jobs(detail: bool) -> App {
    use h7_protocol::plugin::{JobInfo, JobStatus};
    let mut app = attached(&[capability::COMMANDS]);
    feed(&mut app, conversation());
    for c in "/jobs".chars() {
        app.update(key(KeyCode::Char(c)));
    }
    app.update(key(KeyCode::Enter));
    let now = super::jobs::now_ms();
    let job = |plugin: &str, id: &str, name: &str, status, ago_s: u64, progress: &str| JobInfo {
        plugin: plugin.into(),
        id: id.into(),
        name: name.into(),
        key: None,
        status,
        progress: progress.into(),
        started_at_ms: now - ago_s * 1000,
        resumes: 0,
    };
    let mut review = job(
        "review",
        "j7",
        "review-pr",
        JobStatus::Running,
        340,
        "round 2 of 3",
    );
    review.key = Some("pr-118".into());
    review.resumes = 1;
    app.update(Action::Jobs(vec![
        job(
            "fanout",
            "j9",
            "fanout",
            JobStatus::Running,
            42,
            "3/5 workers done",
        ),
        review,
        job(
            "worktree",
            "j4",
            "cleanup",
            JobStatus::Done,
            7_200,
            "removed 2 worktrees",
        ),
        job(
            "fetch",
            "j2",
            "mirror",
            JobStatus::Failed,
            90_000,
            "network unreachable",
        ),
    ]));
    if detail {
        app.update(key(KeyCode::Down));
        app.update(key(KeyCode::Enter));
    }
    app
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PluginsScene {
    Installed,
    Browse,
    Approve,
}

fn plugins(scene: PluginsScene) -> App {
    use super::plugins::{Available, Catalog, LockedPlugin};
    use h7_protocol::plugin::{PermissionSet, PluginInfo, PluginState};
    let mut app = attached(&[capability::COMMANDS, capability::PLUGINS]);
    feed(&mut app, conversation());
    for c in "/plugins".chars() {
        app.update(key(KeyCode::Char(c)));
    }
    app.update(key(KeyCode::Enter));
    let plugin = |name: &str, state, commands: &[&str]| PluginInfo {
        name: name.into(),
        state,
        detail: None,
        commands: commands.iter().map(|c| (*c).to_owned()).collect(),
        tools: Vec::new(),
        status: false,
        permissions: None,
        tasks: Vec::new(),
        in_flight: 0,
        reload_pending: false,
    };
    let gh = PermissionSet {
        exec: vec!["gh".into(), "git".into()],
        net: vec!["api.github.com".into()],
        fs_read: vec!["{project}".into()],
        ..PermissionSet::default()
    };
    let mut review = plugin("review", PluginState::NeedsApproval, &["review"]);
    review.permissions = Some(gh.clone());
    let mut broken = plugin("deploy", PluginState::Failed, &[]);
    broken.detail = Some("init.luau:12: attempt to index nil".into());
    app.update(Action::PluginsListed(vec![
        plugin("notify", PluginState::Loaded, &[]),
        review,
        plugin("themes", PluginState::Loaded, &["theme"]),
        broken,
        plugin("notes", PluginState::Disabled, &["note", "notes"]),
    ]));
    let locked = |version: &str| LockedPlugin {
        version: version.into(),
        registry: "default".into(),
        source: "https://example.invalid/h7-plugins.git".into(),
    };
    let available = |name: &str, about: &str, latest: &str, permissions: PermissionSet| Available {
        registry: "default".into(),
        name: name.into(),
        description: about.into(),
        source: "https://example.invalid/h7-plugins.git".into(),
        latest: Some(latest.into()),
        permissions,
    };
    let mut catalog = Catalog {
        registries: 1,
        ..Catalog::default()
    };
    catalog.locked.insert("notify".into(), locked("0.1.0"));
    catalog.locked.insert("themes".into(), locked("0.2.0"));
    catalog.locked.insert("review".into(), locked("1.0.0"));
    catalog.available = vec![
        available(
            "fanout",
            "run one prompt in several sessions at once",
            "0.4.1",
            PermissionSet::default(),
        ),
        available(
            "gitstat",
            "the branch and dirty files in the status line",
            "0.3.0",
            PermissionSet {
                exec: vec!["git".into()],
                ..PermissionSet::default()
            },
        ),
        available(
            "notify",
            "a desktop notification when a turn ends",
            "0.2.0",
            PermissionSet::default(),
        ),
        available("review", "review a pull request with gh", "1.0.0", gh),
        available(
            "themes",
            "preview and pick themes",
            "0.2.0",
            PermissionSet::default(),
        ),
        available(
            "worktree",
            "one git worktree per session",
            "0.1.2",
            PermissionSet::default(),
        ),
    ];
    app.update(Action::PluginCatalog(Ok(Box::new(catalog))));
    match scene {
        PluginsScene::Installed => {}
        PluginsScene::Browse => {
            app.update(key(KeyCode::Tab));
            app.update(key(KeyCode::Down));
        }
        PluginsScene::Approve => {
            // review, the plugin waiting for approval.
            app.update(key(KeyCode::Down));
            app.update(key(KeyCode::Down));
            app.update(key(KeyCode::Down));
            app.update(key(KeyCode::Char('a')));
        }
    }
    app
}

/// Idle for five minutes with four sessions listed: one at work, one
/// waiting for an approval, the one on screen idle and one exited (not
/// counted).
fn screensaver() -> App {
    let idle = Duration::from_secs(300);
    let mut app = sized(app_idle(&[], Some(idle)));
    let mut waiting = info("9d12aa", "/work/api", 4, SessionState::Running);
    waiting.pending_approvals = 1;
    app.update(Action::Sessions(vec![
        info("2b81e0", "/work/other", 1, SessionState::Running),
        info(SESSION, CWD, 2, SessionState::Idle),
        info("c05d44", "/home/dev/notes", 3, SessionState::Exited),
        waiting,
    ]));
    feed(&mut app, conversation());
    app.update(Action::Tick(epoch() + idle));
    app
}

fn switcher() -> App {
    let mut app = attached(&[]);
    feed(&mut app, conversation());
    app.update(ctrl('s'));
    app
}

fn completion() -> App {
    let mut app = attached(&[capability::COMMANDS]);
    feed(&mut app, conversation());
    app.update(Action::Commands {
        commands: commands(),
        keys: Vec::new(),
        mentions: Vec::new(),
    });
    for c in "/no".chars() {
        app.update(key(KeyCode::Char(c)));
    }
    app.update(key(KeyCode::Tab));
    app
}

const INPUT_HOOKS: &[&str] = &[
    capability::COMMANDS,
    capability::COMPLETION,
    capability::INPUT_HOOKS,
];

fn mentions() -> App {
    let mut app = attached(INPUT_HOOKS);
    feed(&mut app, conversation());
    app.update(Action::Commands {
        commands: commands(),
        keys: Vec::new(),
        mentions: vec![h7_protocol::input::MentionInfo {
            name: "notes".into(),
            description: "Saved notes".into(),
            plugin: "notes".into(),
        }],
    });
    let mut generation = 0;
    for c in "look at @re".chars() {
        for effect in app.update(key(KeyCode::Char(c))) {
            match effect {
                Effect::Walk { root } => {
                    let paths = ["README.md", "src/", "src/render.rs", "src/reader.rs"]
                        .map(String::from)
                        .to_vec();
                    app.update(Action::Walked { root, paths });
                }
                Effect::MentionComplete { generation: g, .. } => generation = g,
                _ => {}
            }
        }
    }
    let note = |value: &str, label: &str, detail: &str| h7_protocol::input::MentionItem {
        provider: "notes".into(),
        value: value.into(),
        label: label.into(),
        detail: detail.into(),
    };
    app.update(Action::Mentions {
        generation,
        items: vec![
            note("release", "release checklist", "saved 2 days ago"),
            note("refactor", "refactor plan", "saved today"),
        ],
    });
    app
}

fn completion_items() -> App {
    let mut app = attached(INPUT_HOOKS);
    feed(&mut app, conversation());
    let mut list = commands();
    list.push(CommandInfo {
        name: "note".into(),
        description: "Show a note".into(),
        plugin: "notes".into(),
        args: vec![h7_protocol::plugin::ArgSpec {
            name: "title".into(),
            kind: h7_protocol::plugin::ArgKind::String,
            description: "the note to show".into(),
            values: Vec::new(),
            optional: false,
        }],
    });
    app.update(Action::Commands {
        commands: list,
        keys: Vec::new(),
        mentions: Vec::new(),
    });
    for c in "/note r".chars() {
        app.update(key(KeyCode::Char(c)));
    }
    let item = |value: &str, label: &str, detail: &str| h7_protocol::input::CompletionItem {
        value: value.into(),
        label: label.into(),
        detail: detail.into(),
    };
    app.update(Action::Completions {
        session_id: SESSION.into(),
        input: "/note r".into(),
        candidates: vec!["release".into(), "refactor".into(), "reading".into()],
        items: vec![
            item("release", "release checklist", "saved 2 days ago"),
            item("refactor", "refactor plan", "saved today"),
            item("reading", "", ""),
        ],
    });
    app
}

fn refused() -> App {
    let mut app = attached(INPUT_HOOKS);
    feed(&mut app, conversation());
    for c in "deploy with token=abc123".chars() {
        app.update(key(KeyCode::Char(c)));
    }
    let sent = app.update(key(KeyCode::Enter));
    let effect = sent
        .into_iter()
        .find(|e| matches!(e, Effect::Send { .. }))
        .expect("a send");
    app.update(Action::Refused {
        effect: Box::new(effect),
        reason: "refused by redact: that looks like a token".into(),
    });
    app
}

const REVIEWER: &str = "2b81e0";

fn envelope(
    id: &str,
    from: &str,
    to: &str,
    kind: MessageKind,
    subject: &str,
    body: &str,
) -> Envelope {
    Envelope {
        id: id.into(),
        from: from.into(),
        to: to.into(),
        kind,
        reply_to: None,
        correlation: id.into(),
        hop: 1,
        subject: Some(subject.into()),
        body: body.into(),
        data: None,
        auto: false,
        sent_at_ms: 0,
    }
}

/// Three sessions; `2b81e0` is the reviewer.
fn tunnel_attached(extra: &[&str]) -> App {
    let mut app = sized(app(extra));
    let mut reviewer = info(REVIEWER, "/work/project", 1, SessionState::Running);
    reviewer.labels.insert("role".into(), "reviewer".into());
    let mut me = info(SESSION, CWD, 2, SessionState::Running);
    me.labels.insert("role".into(), "fixer".into());
    app.update(Action::Sessions(vec![
        reviewer,
        me,
        info("c05d44", "/home/dev/notes", 3, SessionState::Idle),
    ]));
    app
}

fn tunnel_transcript() -> App {
    let mut app = tunnel_attached(&[capability::TUNNEL]);
    let me = format!("session:{SESSION}");
    let reviewer = format!("session:{REVIEWER}");
    feed(
        &mut app,
        vec![
            AgentEvent::Tunnel {
                dir: Direction::In,
                via: Via::Turn,
                envelope: Box::new(envelope(
                    "msg_a1",
                    &reviewer,
                    &me,
                    MessageKind::Tell,
                    "review verdict",
                    "Two findings in home.rs:\n1. var_os is read before the override is set.\n2. The test does not cover Windows paths.",
                )),
            },
            AgentEvent::UserMessage {
                text: "[h7 message from reviewer\u{b7}2b81] Two findings in home.rs".into(),
                turn: Some(1),
            },
            AgentEvent::AssistantText {
                text: "Both fixed. Asking the reviewer to look again.".into(),
                partial: false,
            },
            AgentEvent::Tunnel {
                dir: Direction::Out,
                via: Via::Turn,
                envelope: Box::new(envelope(
                    "msg_b2",
                    &me,
                    &reviewer,
                    MessageKind::Tell,
                    "fixes",
                    "Moved the read after the override; added a Windows path test.",
                )),
            },
            AgentEvent::TunnelStatus {
                id: "msg_b2".into(),
                status: TunnelStatusKind::Answered,
                detail: None,
            },
            tool(
                "t1",
                "mcp__h7__h7_ask",
                ToolKind::Tunnel,
                json!({"to": "@reviewer", "body": "Approve now?", "subject": "re-review"}),
            ),
        ],
    );
    app.update(Action::Tick(epoch() + Duration::from_secs(130)));
    app
}

fn activity(
    id: &str,
    from: &str,
    to: &str,
    kind: MessageKind,
    via: Via,
    status: TunnelStatusKind,
) -> Action {
    Action::TunnelActivity(TunnelActivity {
        id: id.into(),
        from: from.into(),
        to: to.into(),
        kind,
        subject: None,
        via: Some(via),
        status,
    })
}

fn tunnel_switcher() -> App {
    let mut app = tunnel_attached(&[capability::TUNNEL, capability::COMMANDS]);
    let me = format!("session:{SESSION}");
    let reviewer = format!("session:{REVIEWER}");
    for id in ["m1", "m2"] {
        app.update(activity(
            id,
            &reviewer,
            "session:c05d44",
            MessageKind::Tell,
            Via::Inbox,
            TunnelStatusKind::Delivered,
        ));
    }
    app.update(activity(
        "q1",
        &me,
        &reviewer,
        MessageKind::Ask,
        Via::Turn,
        TunnelStatusKind::Delivered,
    ));
    for c in "/sessions".chars() {
        app.update(key(KeyCode::Char(c)));
    }
    app.update(key(KeyCode::Enter));
    app
}

fn tunnel_inbox() -> App {
    let mut app = tunnel_attached(&[capability::TUNNEL, capability::COMMANDS]);
    let me = format!("session:{SESSION}");
    let stored = |e: Envelope, read| StoredEnvelope {
        envelope: e,
        read,
        answered: false,
    };
    app.update(Action::Inbox {
        session_id: SESSION.into(),
        messages: vec![
            stored(
                envelope(
                    "msg_1",
                    "plugin:ci",
                    &me,
                    MessageKind::Tell,
                    "build",
                    "main is green again",
                ),
                true,
            ),
            stored(
                envelope(
                    "msg_2",
                    &format!("session:{REVIEWER}"),
                    &me,
                    MessageKind::Ask,
                    "review verdict",
                    "Approve the H7_HOME fix?",
                ),
                false,
            ),
        ],
    });
    app
}

const PLUGIN_DIFF: &str = "diff --git a/src/config.rs b/src/config.rs
--- a/src/config.rs
+++ b/src/config.rs
@@ -12,5 +12,6 @@ pub struct Config {
     pub theme: String,
-    pub idle_secs: u32,
+    pub idle_secs: u64,
+    pub bell: bool,
 }
 
 impl Config {
@@ -40,3 +41,3 @@ impl Config {
     fn load(path: &Path) -> Result<Config> {
-        let text = fs::read_to_string(path)?;
+        let text = fs::read_to_string(path).context(\"cannot read the config\")?;
         toml::from_str(&text).map_err(Into::into)
diff --git a/README.md b/README.md
--- a/README.md
+++ b/README.md
@@ -3,1 +3,1 @@
-H7 wraps the agents.
+H7 wraps the coding agents you already use.
";

fn plugin_diff_overlay() -> App {
    use h7_protocol::ui::{PanelSpec, Region, UiSnapshot, Widget};
    let mut app = attached(&[capability::UI, capability::COMMANDS]);
    feed(&mut app, conversation());
    app.update(Action::UiSnapshot(UiSnapshot {
        rev: 1,
        panels: vec![PanelSpec {
            id: "git/diff@1".into(),
            plugin: "git".into(),
            region: Region::Overlay,
            title: "git diff".into(),
            order: 0,
            width: None,
            height: None,
            session: None,
            client: Some(1),
            events: vec![],
            widget: Widget::Diff {
                text: PLUGIN_DIFF.into(),
            },
        }],
    }));
    app
}

fn plugin_diff_event() -> App {
    use h7_protocol::ui::{Block, Span, StyleToken};
    let mut app = attached(&[capability::COMMANDS]);
    feed(
        &mut app,
        vec![
            AgentEvent::UserMessage {
                text: "Make the idle timeout a u64".into(),
                turn: Some(1),
            },
            AgentEvent::Custom {
                plugin: "review".into(),
                name: "suggestion".into(),
                data: json!({}),
                view: Some(Block {
                    lines: vec![
                        Span::styled("Suggested change", StyleToken::Title),
                        Span::styled("src/config.rs: widen idle_secs", StyleToken::Dim),
                    ],
                    diff: Some(
                        "--- a/src/config.rs\n+++ b/src/config.rs\n@@ -12,3 +12,3 @@\n     pub theme: String,\n-    pub idle_secs: u32,\n+    pub idle_secs: u64,\n }\n".into(),
                    ),
                }),
            },
        ],
    );
    app
}

fn tunnel_overlay() -> App {
    let mut app = tunnel_attached(&[capability::TUNNEL, capability::COMMANDS]);
    let me = format!("session:{SESSION}");
    let reviewer = format!("session:{REVIEWER}");
    let recent = |e: Envelope, status| RecentMessage {
        envelope: e,
        status,
        via: Some(Via::Turn),
    };
    app.update(Action::TunnelRecent(vec![
        recent(
            envelope(
                "m1",
                "user",
                &reviewer,
                MessageKind::Tell,
                "review",
                "Review the H7_HOME fix",
            ),
            TunnelStatusKind::Delivered,
        ),
        recent(
            envelope(
                "m2",
                &reviewer,
                &me,
                MessageKind::Tell,
                "review verdict",
                "Two findings",
            ),
            TunnelStatusKind::Delivered,
        ),
        recent(
            envelope(
                "m3",
                &me,
                &reviewer,
                MessageKind::Ask,
                "re-review",
                "Approve now?",
            ),
            TunnelStatusKind::Answered,
        ),
        recent(
            envelope(
                "m4",
                &reviewer,
                &me,
                MessageKind::Reply,
                "re-review",
                "Approved",
            ),
            TunnelStatusKind::Delivered,
        ),
        recent(
            envelope(
                "m5",
                "plugin:dispatch",
                "session:c05d44",
                MessageKind::Tell,
                "notes",
                "Write the release note",
            ),
            TunnelStatusKind::Held,
        ),
    ]));
    app
}

// ----- SVG -----

/// The SVG of a drawn screen: a background, a rectangle per run of cells of
/// one non-default background, and a text run per stretch of cells of one
/// style, stretched to the grid so that any monospace font lines up.
pub fn svg(buffer: &Buffer) -> String {
    let area = buffer.area;
    let width = f64::from(area.width) * CELL_W + 2.0 * MARGIN;
    let height = f64::from(area.height) * CELL_H + 2.0 * MARGIN;
    let mut out = String::new();
    let _ = writeln!(
        out,
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}" viewBox="0 0 {width} {height}">"#
    );
    let _ = writeln!(
        out,
        r#"<style>text{{font-family:"Cascadia Mono","SF Mono",Menlo,Consolas,"DejaVu Sans Mono",monospace;font-size:{FONT_SIZE}px;white-space:pre}}</style>"#
    );
    let _ = writeln!(
        out,
        r#"<rect width="100%" height="100%" rx="6" fill="{}"/>"#,
        hex(DEFAULT_BG)
    );
    for y in 0..area.height {
        let cells = row(buffer, y);
        // Backgrounds.
        let mut x = 0;
        while x < cells.len() {
            let bg = cells[x].bg;
            let start = x;
            let mut span = 0;
            while x < cells.len() && cells[x].bg == bg {
                span += cells[x].width;
                x += 1;
            }
            if bg != DEFAULT_BG {
                let column: usize = cells[..start].iter().map(|c| c.width).sum();
                let _ = writeln!(
                    out,
                    r#"<rect x="{}" y="{}" width="{}" height="{CELL_H}" fill="{}"/>"#,
                    MARGIN + column as f64 * CELL_W,
                    MARGIN + f64::from(y) * CELL_H,
                    span as f64 * CELL_W,
                    hex(bg)
                );
            }
        }
        // Text.
        let mut x = 0;
        let mut column = 0;
        while x < cells.len() {
            let style = cells[x].text_style();
            let start_column = column;
            let mut text = String::new();
            let mut span = 0;
            while x < cells.len() && cells[x].text_style() == style {
                text.push_str(&cells[x].symbol);
                span += cells[x].width;
                x += 1;
            }
            column += span;
            if text.trim().is_empty() {
                continue;
            }
            // Trailing spaces draw nothing (the background is done).
            let trimmed = text.trim_end_matches(' ');
            let span = span - (text.len() - trimmed.len());
            let text = trimmed;
            let (fg, bold, italic, underline, dim) = style;
            let mut attributes = format!(r#" fill="{}""#, hex(fg));
            if bold {
                attributes.push_str(r#" font-weight="bold""#);
            }
            if italic {
                attributes.push_str(r#" font-style="italic""#);
            }
            if underline {
                attributes.push_str(r#" text-decoration="underline""#);
            }
            if dim {
                attributes.push_str(r#" opacity="0.6""#);
            }
            let _ = writeln!(
                out,
                r#"<text x="{}" y="{}" textLength="{}" lengthAdjust="spacingAndGlyphs"{attributes}>{}</text>"#,
                MARGIN + start_column as f64 * CELL_W,
                MARGIN + f64::from(y) * CELL_H + CELL_H * 0.75,
                span as f64 * CELL_W,
                escape(text)
            );
        }
    }
    out.push_str("</svg>\n");
    out
}

/// One drawn cell, resolved to colours and a width in columns.
struct Drawn {
    symbol: String,
    width: usize,
    fg: [u8; 3],
    bg: [u8; 3],
    modifier: Modifier,
}

impl Drawn {
    fn text_style(&self) -> ([u8; 3], bool, bool, bool, bool) {
        (
            self.fg,
            self.modifier.contains(Modifier::BOLD),
            self.modifier.contains(Modifier::ITALIC),
            self.modifier.contains(Modifier::UNDERLINED),
            self.modifier.contains(Modifier::DIM),
        )
    }
}

/// The cells of row `y`, a wide symbol taking the columns it covers.
fn row(buffer: &Buffer, y: u16) -> Vec<Drawn> {
    let mut cells = Vec::new();
    let mut x = 0;
    while x < buffer.area.width {
        let cell: &Cell = &buffer[(x, y)];
        let symbol = cell.symbol();
        let width = symbol.width().max(1);
        let (mut fg, mut bg) = (
            rgb(cell.fg).unwrap_or(DEFAULT_FG),
            rgb(cell.bg).unwrap_or(DEFAULT_BG),
        );
        if cell.modifier.contains(Modifier::REVERSED) {
            std::mem::swap(&mut fg, &mut bg);
        }
        let printable = symbol.chars().all(|c| !c.is_control());
        cells.push(Drawn {
            symbol: if printable {
                symbol.to_owned()
            } else {
                " ".into()
            },
            width,
            fg,
            bg,
            modifier: cell.modifier,
        });
        x += u16::try_from(width).unwrap_or(1);
    }
    cells
}

/// A ratatui colour as RGB; `None` for the terminal's default.
fn rgb(color: Color) -> Option<[u8; 3]> {
    Some(match color {
        Color::Reset => return None,
        Color::Rgb(r, g, b) => [r, g, b],
        Color::Black => [0, 0, 0],
        Color::Red => [205, 49, 49],
        Color::Green => [13, 188, 121],
        Color::Yellow => [229, 229, 16],
        Color::Blue => [36, 114, 200],
        Color::Magenta => [188, 63, 188],
        Color::Cyan => [17, 168, 205],
        Color::Gray => [204, 204, 204],
        Color::DarkGray => [118, 118, 118],
        Color::LightRed => [241, 76, 76],
        Color::LightGreen => [35, 209, 139],
        Color::LightYellow => [245, 245, 67],
        Color::LightBlue => [59, 142, 234],
        Color::LightMagenta => [214, 112, 214],
        Color::LightCyan => [41, 184, 219],
        Color::White => [242, 242, 242],
        Color::Indexed(i) => indexed(i),
    })
}

/// The xterm 256-colour palette.
fn indexed(i: u8) -> [u8; 3] {
    const BASE: [[u8; 3]; 16] = [
        [0, 0, 0],
        [205, 49, 49],
        [13, 188, 121],
        [229, 229, 16],
        [36, 114, 200],
        [188, 63, 188],
        [17, 168, 205],
        [204, 204, 204],
        [118, 118, 118],
        [241, 76, 76],
        [35, 209, 139],
        [245, 245, 67],
        [59, 142, 234],
        [214, 112, 214],
        [41, 184, 219],
        [242, 242, 242],
    ];
    match i {
        0..=15 => BASE[usize::from(i)],
        16..=231 => {
            let i = i - 16;
            let level = |v: u8| if v == 0 { 0 } else { 55 + v * 40 };
            [level(i / 36), level((i / 6) % 6), level(i % 6)]
        }
        _ => {
            let v = 8 + (i - 232) * 10;
            [v, v, v]
        }
    }
}

fn hex([r, g, b]: [u8; 3]) -> String {
    format!("#{r:02x}{g:02x}{b:02x}")
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

// ----- tests -----

#[cfg(test)]
mod tests {
    use super::*;

    /// A small check that `svg` is well-formed XML: every tag closes in
    /// order, attribute values are quoted, and text holds no bare `<` or `&`.
    fn assert_well_formed(svg: &str) {
        assert!(svg.starts_with("<svg xmlns=\"http://www.w3.org/2000/svg\""));
        assert!(svg.trim_end().ends_with("</svg>"));
        let mut open: Vec<&str> = Vec::new();
        let mut rest = svg;
        while let Some(start) = rest.find('<') {
            let text = &rest[..start];
            assert!(!text.contains('>'), "stray '>' in {text:?}");
            for (i, _) in text.match_indices('&') {
                let entity = &text[i..];
                assert!(
                    ["&amp;", "&lt;", "&gt;", "&quot;", "&apos;"]
                        .iter()
                        .any(|e| entity.starts_with(e)),
                    "bare '&' in {text:?}"
                );
            }
            let end = rest[start..].find('>').expect("unclosed tag") + start;
            let tag = &rest[start + 1..end];
            assert_eq!(tag.matches('"').count() % 2, 0, "unbalanced quotes: {tag}");
            if let Some(name) = tag.strip_prefix('/') {
                assert_eq!(open.pop(), Some(name), "mismatched </{name}>");
            } else if !tag.ends_with('/') {
                let name = tag.split_whitespace().next().unwrap();
                open.push(name);
            }
            rest = &rest[end + 1..];
        }
        assert!(open.is_empty(), "unclosed: {open:?}");
    }

    #[test]
    fn every_scene_draws_as_a_well_formed_svg() {
        let scenes = scenes();
        assert!(scenes.len() >= 7);
        for scene in &scenes {
            let svg = svg(&draw(&scene.app));
            assert_well_formed(&svg);
            assert!(svg.contains("<text"), "{} has no text", scene.name);
        }
    }

    #[test]
    fn the_screensaver_scene_counts_the_sessions() {
        let scene = scenes()
            .into_iter()
            .find(|s| s.name == "screensaver")
            .unwrap();
        let text = text_of(&draw(&scene.app));
        assert!(
            text.contains("h7 \u{b7} 3 sessions \u{b7} 1 running \u{b7} 1 waiting \u{b7} any key"),
            "{text}"
        );
    }

    #[test]
    fn the_transcript_scene_shows_its_tools() {
        let scene = scenes()
            .into_iter()
            .find(|s| s.name == "transcript")
            .unwrap();
        let svg = svg(&draw(&scene.app));
        // The status segments show only where a plugin's statusline puts them.
        for needle in ["Read", "Search", "Run", "notes.add", "2/3 sessions"] {
            assert!(
                svg.contains(needle),
                "{needle} missing: {}",
                text_of(&draw(&scene.app))
            );
        }
    }

    #[test]
    fn the_live_scene_shows_the_tail_and_the_folded_thought() {
        let scene = scenes().into_iter().find(|s| s.name == "live").unwrap();
        let text = text_of(&draw(&scene.app));
        for needle in ["∴ thought for", "h7_home_on_windows"] {
            assert!(text.contains(needle), "{needle} missing: {text}");
        }
    }

    #[test]
    fn the_plugins_scenes_show_both_tabs_and_the_approve_question() {
        let text = text_of(&draw(&plugins(PluginsScene::Installed)));
        for needle in [
            "Plugins",
            "Installed",
            "needs approval",
            "update 0.2.0",
            "attempt to index nil",
            "/theme",
        ] {
            assert!(text.contains(needle), "{needle} missing: {text}");
        }
        let text = text_of(&draw(&plugins(PluginsScene::Browse)));
        for needle in ["Browse", "gitstat", "0.3.0", "installed", "worktree"] {
            assert!(text.contains(needle), "{needle} missing: {text}");
        }
        let text = text_of(&draw(&plugins(PluginsScene::Approve)));
        for needle in [
            "Approve review",
            "plugin review asks to:",
            "run gh",
            "api.github.com",
            "approve review? y/n",
        ] {
            assert!(text.contains(needle), "{needle} missing: {text}");
        }
    }

    #[test]
    fn the_jobs_scenes_show_the_list_and_the_details() {
        let text = text_of(&draw(&jobs(false)));
        for needle in [
            "Jobs",
            "fanout",
            "review-pr [pr-118]",
            "running",
            "failed 1d",
        ] {
            assert!(text.contains(needle), "{needle} missing: {text}");
        }
        let text = text_of(&draw(&jobs(true)));
        for needle in ["Job", "pr-118", "round 2 of 3", "once", "esc back"] {
            assert!(text.contains(needle), "{needle} missing: {text}");
        }
    }

    fn text_of(buffer: &Buffer) -> String {
        let area = buffer.area;
        let mut out = String::new();
        for y in 0..area.height {
            for x in 0..area.width {
                out.push_str(buffer[(x, y)].symbol());
            }
            out.push('\n');
        }
        out
    }

    #[test]
    fn markup_in_cells_is_escaped() {
        let mut buffer = Buffer::empty(ratatui::layout::Rect::new(0, 0, 12, 1));
        buffer.set_string(0, 0, "<a & 'b\">", ratatui::style::Style::new());
        let svg = svg(&buffer);
        assert_well_formed(&svg);
        assert!(svg.contains("&lt;a &amp; &apos;b&quot;&gt;"));
    }

    #[test]
    fn the_tunnel_scenes_show_messages_badges_and_the_wait() {
        let text = |name: &str| {
            let scene = scenes().into_iter().find(|s| s.name == name).unwrap();
            text_of(&draw(&scene.app))
        };
        let transcript = text("tunnel-transcript");
        println!("{transcript}");
        for needle in [
            "\u{21e0} reviewer\u{b7}2b81  tell  re: review verdict",
            "\u{21e2} reviewer\u{b7}2b81  tell  re: fixes",
            "\u{21a9} answered",
            "waiting on reviewer\u{b7}2b81 (2m)",
            "Ask @reviewer  re: re-review",
        ] {
            assert!(transcript.contains(needle), "{needle:?} in\n{transcript}");
        }
        let switcher = text("tunnel-switcher");
        println!("{switcher}");
        assert!(switcher.contains("\u{2709}2"), "{switcher}");
        assert!(switcher.contains("\u{2192}2b81"), "{switcher}");
        let inbox = text("tunnel-inbox");
        println!("{inbox}");
        assert!(inbox.contains("Inbox"), "{inbox}");
        let overlay = text("tunnel-overlay");
        println!("{overlay}");
        assert!(overlay.contains("Tunnel"), "{overlay}");
        assert!(overlay.contains("plugin:dispatch"), "{overlay}");
    }

    /// Writes every scene to `$H7_SNAPSHOT_DIR` (see the module docs).
    #[test]
    #[ignore = "writes files; run on demand with H7_SNAPSHOT_DIR set"]
    fn write_snapshots() {
        let dir = std::env::var_os("H7_SNAPSHOT_DIR").expect("set H7_SNAPSHOT_DIR");
        let dir = PathBuf::from(dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut index = String::new();
        for scene in scenes() {
            let path = dir.join(format!("{}.svg", scene.name));
            std::fs::write(&path, svg(&draw(&scene.app))).unwrap();
            let _ = writeln!(index, "{}\t{}", scene.name, scene.caption);
        }
        std::fs::write(dir.join("scenes.tsv"), index).unwrap();
    }
}
