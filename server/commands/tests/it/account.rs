#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `/account` over a fake of the services it calls: what the words mean,
//! and what the user is told and asked.

use std::collections::BTreeSet;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

use h7_commands::account::USAGE;
use h7_commands::service::{Caller, Commands};
use h7_commands::{About, COMMANDS};
use h7_services_api::errors::CommandsError;
use h7_services_api::pb::commands::{Action, RunRequest};
use h7_services_api::pb::{accounts as a, backends as b, thread as t, usage as u};
use h7_services_api::rt::{BoxFuture, ServiceError};
use proptest::prelude::*;
use prost::Message;

const THREAD: &str = "h7://o/n/thread/1";
const WORK: &str = "claude.aaaaaaa1";

#[derive(Default)]
struct World {
    logins: Vec<a::AccountInfo>,
    /// The login the thread is on, and those that have text of it.
    on: String,
    told: BTreeSet<String>,
    agreed: BTreeSet<(String, String)>,
    /// Sentences about settings that nobody accepted yet.
    settings: Vec<String>,
    accepted: BTreeSet<String>,
    limits: Vec<u::PlanLimits>,
    /// Why the thread cannot move.
    refuses: Option<ServiceError>,
    /// A turn runs: a move waits for its end.
    works: bool,
    /// The caller has no `accounts:use`.
    only_reads: bool,
    /// Every changing call, in words.
    calls: Vec<String>,
}

/// The services as far as `/account` needs them.
struct Fake(Mutex<World>);

fn not_granted() -> ServiceError {
    ServiceError::new("h7/tool_not_granted", "tool accounts:use", "ask for it")
}

impl World {
    fn use_account(
        &mut self,
        req: t::UseAccountRequest,
    ) -> Result<t::UseAccountReply, ServiceError> {
        self.calls.push(format!(
            "use {}{}{}",
            req.account,
            if req.fresh { " fresh" } else { "" },
            if req.accepted.is_empty() {
                ""
            } else {
                " accepted"
            }
        ));
        let stays = req.account == self.on && !req.fresh;
        if let Some(e) = self.refuses.clone().filter(|_| !stays) {
            return Err(e);
        }
        let mut asked: Vec<String> = Vec::new();
        for from in &self.told {
            let way = (from.clone(), req.account.clone());
            if *from != req.account && !stays && !self.agreed.contains(&way) {
                asked.push(from.clone());
            }
        }
        let open = |s: &&String| !self.accepted.contains(*s);
        asked.extend(self.settings.iter().filter(open).cloned());
        if !asked.iter().all(|q| req.accepted.contains(q)) {
            return Ok(t::UseAccountReply {
                moved: false,
                needs_ok: asked,
                pending: false,
            });
        }
        for q in asked {
            match q.contains(' ') {
                true => self.accepted.insert(q),
                false => self.agreed.insert((q, req.account.clone())),
            };
        }
        let pending = self.works && !stays;
        if !pending {
            self.on = req.account;
        }
        Ok(t::UseAccountReply {
            moved: !stays && !pending,
            needs_ok: vec![],
            pending,
        })
    }

    fn answer(&mut self, method: &str, args: &[u8]) -> Result<Vec<u8>, ServiceError> {
        let needs_use = ["accounts.check", "accounts.set_default", "accounts.agree"];
        if self.only_reads && (needs_use.contains(&method) || method == "thread.use_account") {
            return Err(not_granted());
        }
        let of = |backend: Option<String>| -> Vec<a::AccountInfo> {
            let wanted = |l: &&a::AccountInfo| backend.as_ref().is_none_or(|b| *b == l.backend);
            self.logins.iter().filter(wanted).cloned().collect()
        };
        Ok(match method {
            // Only `check` knows who is signed in.
            "accounts.list" => {
                let mut accounts = of(a::ListRequest::decode(args).unwrap().backend);
                accounts.iter_mut().for_each(|l| l.state = "unknown".into());
                a::ListReply { accounts }.encode_to_vec()
            }
            "accounts.check" => {
                let accounts = of(a::CheckRequest::decode(args).unwrap().backend);
                a::CheckReply { accounts }.encode_to_vec()
            }
            "accounts.set_default" => {
                let account = a::SetDefaultRequest::decode(args).unwrap().account;
                self.calls.push(format!("default {account}"));
                vec![]
            }
            "accounts.agree" => {
                let req = a::AgreeRequest::decode(args).unwrap();
                assert!(req.on);
                self.calls.push(format!("agree {} {}", req.from, req.to));
                self.agreed.insert((req.from, req.to));
                vec![]
            }
            "backends.list" => {
                let named = [
                    ("claude", "Claude Code"),
                    ("codex", "Codex"),
                    ("acp", "ACP"),
                ];
                let backends = named.map(|(id, name)| b::BackendInfo {
                    id: id.into(),
                    name: name.into(),
                    ..Default::default()
                });
                let backends = backends.to_vec();
                b::ListReply { backends }.encode_to_vec()
            }
            "usage.limits" => {
                let limits = self.limits.clone();
                u::LimitsReply { limits }.encode_to_vec()
            }
            "thread.account" => t::AccountReply {
                account: self.on.clone(),
                told: self.told.iter().cloned().collect(),
            }
            .encode_to_vec(),
            "thread.use_account" => {
                let req = t::UseAccountRequest::decode(args).unwrap();
                self.use_account(req)?.encode_to_vec()
            }
            other => panic!("nobody serves {other}"),
        })
    }
}

impl Caller for Fake {
    fn call<'a>(
        &'a self,
        service: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        let method = format!("{service}.{method}");
        Box::pin(async move { self.0.lock().unwrap().answer(&method, &args) })
    }

    fn call_thread<'a>(
        &'a self,
        thread: &'a str,
        method: &'a str,
        args: Vec<u8>,
    ) -> BoxFuture<'a, Result<Vec<u8>, ServiceError>> {
        assert_eq!(thread, THREAD);
        self.call("thread", method, args)
    }
}

fn login(id: &str, name: &str, state: &str) -> a::AccountInfo {
    a::AccountInfo {
        id: id.into(),
        backend: id.split('.').next().unwrap().into(),
        name: name.into(),
        state: state.into(),
        billing: "plan".into(),
        is_default: false,
        removed: false,
    }
}

fn mains() -> Vec<a::AccountInfo> {
    vec![
        login("claude", "Main", "login_saved"),
        login("codex", "Main", "login_saved"),
    ]
}

/// The window, its thread and what it types.
struct Window {
    svc: Commands,
    world: Fake,
    thread: Option<&'static str>,
}

/// A thread on Claude Code's Main where something was said, with these
/// accounts beside the two mains.
fn window(added: &[(&str, &str)]) -> Window {
    let mut logins = mains();
    logins.extend(
        added
            .iter()
            .map(|(id, name)| login(id, name, "login_saved")),
    );
    // As the service has them: by provider, Main first.
    logins.sort_by_key(|l| l.backend.clone());
    let world = World {
        logins,
        on: "claude".into(),
        told: BTreeSet::from(["claude".into()]),
        ..World::default()
    };
    Window {
        svc: Commands::new(About::of_this_build("0.6.0"), "unused-log-dir".into()),
        world: Fake(Mutex::new(world)),
        thread: Some(THREAD),
    }
}

impl Window {
    async fn types(&self, line: &str) -> Result<String, CommandsError> {
        let req = RunRequest {
            line: line.into(),
            thread: self.thread.map(str::to_owned),
            client: None,
            caller: None,
        };
        let reply = self.svc.run_line(req, &self.world).await?;
        assert_eq!(reply.action(), Action::Show);
        Ok(reply.text)
    }

    async fn shows(&self, line: &str) -> String {
        self.types(line)
            .await
            .unwrap_or_else(|e| panic!("{line}: {e}"))
    }

    /// The refusal: its message and its next step.
    async fn refused(&self, line: &str) -> (String, String) {
        let Err(e) = self.types(line).await else {
            panic!("{line} was not refused")
        };
        let e = ServiceError::from(e);
        (e.message, e.next)
    }

    fn change(&self, f: impl FnOnce(&mut World)) {
        f(&mut self.world.0.lock().unwrap());
    }

    fn on(&self) -> String {
        self.world.0.lock().unwrap().on.clone()
    }

    fn calls(&self) -> Vec<String> {
        std::mem::take(&mut self.world.0.lock().unwrap().calls)
    }
}

#[test]
fn help_and_completion_list_the_command() {
    assert!(
        COMMANDS
            .iter()
            .any(|c| c.name == "account" && c.usage == USAGE)
    );
}

#[tokio::test]
async fn the_list_marks_where_the_thread_is_and_says_what_helps() {
    let w = window(&[
        (WORK, "Work"),
        ("claude.aaaaaaa2", "Lab"),
        ("claude.aaaaaaa3", "Uni"),
        ("claude.aaaaaaa4", "Big Client"),
        ("claude.aaaaaaa5", "Old"),
        ("codex.bbbbbbb1", "Club"),
    ]);
    w.change(|x| {
        let mut set = |name: &str, f: fn(&mut a::AccountInfo)| {
            f(x.logins.iter_mut().find(|l| l.name == name).unwrap());
        };
        set("Work", |l| l.is_default = true);
        set("Lab", |l| l.billing = "per_token".into());
        set("Uni", |l| l.state = "signed_out".into());
        set("Big Client", |l| l.state = "missing".into());
        set("Old", |l| l.removed = true);
    });
    let quoted = h7_accounts::shell_word("Big Client");
    let claude = format!(
        "Claude Code\n\
         > Main        login saved\n\
         \x20 Work        login saved     new threads\n\
         \x20 Lab         login saved     billed per token\n\
         \x20 Uni         signed out      h7 account login claude Uni\n\
         \x20 Big Client  folder missing  h7 account folder claude {quoted} <new path>"
    );
    let end = "/account <name> moves this thread. > marks where it is now.";
    assert_eq!(w.shows("/account").await, format!("{claude}\n\n{end}"));
    let codex = "Codex\n  Main  login saved\n  Club  login saved";
    assert_eq!(w.shows("/account codex").await, format!("{codex}\n\n{end}"));
    let all = format!("{claude}\n\n{codex}\n\n{end}");
    assert_eq!(w.shows("/account all").await, all);
    assert_eq!(w.calls(), Vec::<String>::new());

    // Only a device that may choose accounts has programs asked.
    w.change(|x| x.only_reads = true);
    assert!(
        w.shows("/account")
            .await
            .contains("> Main        not known")
    );
}

#[tokio::test]
async fn a_thread_on_an_account_that_is_gone_can_see_the_way_out() {
    let w = window(&[(WORK, "Work")]);
    w.change(|x| {
        x.on = WORK.into();
        x.logins.iter_mut().for_each(|l| l.removed = l.id == WORK);
    });
    assert!(w.shows("/account").await.contains("> Work  removed\n"));
    // Its name is not taken for another one.
    let (message, _) = w.refused("/account work").await;
    assert_eq!(
        message,
        "There is no Claude Code account called \"work\". You have: main."
    );
    w.change(|x| x.logins.retain(|l| l.id != WORK));
    let text = w.shows("/account").await;
    assert!(
        text.contains("no longer has. /account main moves it."),
        "{text}"
    );
    w.shows("/account main").await;
    assert_eq!(w.on(), "claude");
}

#[tokio::test]
async fn with_one_login_it_says_how_to_add_another() {
    let w = window(&[]);
    assert_eq!(
        w.shows("/account").await,
        "Claude Code has one login here. Add another on the computer H7 runs on: h7 account add \
         claude <name>"
    );
    w.change(|x| x.on = "acp".into());
    assert_eq!(
        w.shows("/account").await,
        "ACP has one login here. H7 cannot add another."
    );
}

#[tokio::test]
async fn a_move_asks_once_and_only_a_yes_to_that_question_moves() {
    let w = window(&[(WORK, "Work")]);
    let question = "Move this thread to Claude Code (Work)?\n\
        Your next message also sends this conversation, including commands and file contents, \
        from Main to Work. If Work belongs to an organisation, its admins may be able to read \
        it. Work may keep notes from it for this project. The first answer uses more of the \
        limit, or paid extra usage if that is on.\n\
        Type /account Work yes to move it.";
    // A yes to nothing is no answer.
    assert_eq!(w.shows("/account work yes").await, question);
    assert_eq!(w.shows("/account work").await, question);
    assert_eq!(w.on(), "claude");
    // The thread says that it moved.
    assert_eq!(w.shows("/account WORK Yes").await, "");
    assert_eq!(w.on(), WORK);
    assert_eq!(w.shows("/account work").await, "already on Work");

    // Back and there again: nothing new is asked.
    assert_eq!(w.shows("/account main").await, "");
    assert_eq!(w.shows("/account work").await, "");
    assert_eq!(w.on(), WORK);
    // Another direction is asked about.
    w.change(|x| x.told.insert(WORK.into()).then_some(()).unwrap());
    let text = w.shows("/account main").await;
    assert!(text.contains(" from Work to Main."), "{text}");
    assert!(
        text.ends_with("Type /account main yes to move it."),
        "{text}"
    );
}

#[tokio::test]
async fn a_yes_does_not_cover_what_came_after_the_question() {
    let w = window(&[(WORK, "Work"), ("claude.aaaaaaa2", "Uni")]);
    w.shows("/account work").await;
    w.change(|x| {
        x.told.insert("claude.aaaaaaa2".into());
        x.told.insert("codex".into());
        let key = "This project's .claude/settings.json sets apiKeyHelper.\u{1b}[2J";
        x.settings.push(key.into());
    });
    let text = w.shows("/account work yes").await;
    assert_eq!(w.on(), "claude");
    assert!(
        text.contains(
            "from Claude Code (Main), Claude Code (Uni) and Codex (Main) to Claude Code (Work)."
        ),
        "{text}"
    );
    // A settings file is not H7's text: it cannot steer the terminal.
    assert!(
        text.contains("\nThis project's .claude/settings.json sets"),
        "{text}"
    );
    assert!(!text.contains('\u{1b}'), "{text:?}");
    w.shows("/account work yes").await;
    assert_eq!(w.on(), WORK);
}

#[tokio::test]
async fn the_question_says_what_the_account_costs_and_names_no_other() {
    let w = window(&[(WORK, "Work"), ("claude.aaaaaaa2", "Uni")]);
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let limit = |id: &str| u::PlanLimits {
        backend: id.into(),
        limited: true,
        resets_at_ms: Some(u64::try_from(now.as_millis()).unwrap() + 7_500_000),
        ..Default::default()
    };
    w.change(|x| {
        // The thread's own account being at its limit brings no hint.
        x.limits = vec![limit("claude")];
        x.logins
            .iter_mut()
            .for_each(|l| l.billing = "per_token".into());
    });
    let text = w.shows("/account work").await;
    assert!(text.contains("Work is billed per token.\nType"), "{text}");
    assert!(!text.contains("reached") && !text.contains("Uni"), "{text}");
    w.change(|x| x.limits.push(limit(WORK)));
    let text = w.shows("/account work").await;
    assert!(
        text.contains("\nWork has reached its limit. It resets in 2 h 5 min.\n"),
        "{text}"
    );
    assert!(!text.contains("Uni"), "{text}");
}

#[tokio::test]
async fn an_agreement_that_is_missing_for_the_threads_own_account_is_asked_for() {
    let w = window(&[(WORK, "Work")]);
    let key = "This project's .codex/config.toml sets x.";
    w.change(|x| {
        x.on = WORK.into();
        x.settings.push(key.into());
    });
    assert_eq!(
        w.shows("/account claude work").await,
        format!("This thread is on Claude Code (Work).\n{key}\nType /account Work yes to agree.")
    );
    assert_eq!(
        w.shows("/account claude work yes").await,
        "Agreed. This thread stays on Work."
    );
    assert_eq!(w.on(), WORK);
}

#[tokio::test]
async fn fresh_starts_a_new_chat_here_or_on_another_account() {
    let w = window(&[(WORK, "Work")]);
    assert_eq!(w.shows("/account fresh").await, "");
    assert_eq!(w.calls(), ["use claude fresh"]);
    let text = w.shows("/account fresh work").await;
    assert!(
        text.starts_with("Start a new chat on Claude Code (Work)?\n"),
        "{text}"
    );
    assert!(
        text.ends_with("Type /account fresh Work yes to start it."),
        "{text}"
    );
    assert_eq!(w.shows("/account fresh work yes").await, "");
    assert_eq!(
        w.calls(),
        [
            "use claude.aaaaaaa1 fresh",
            "use claude.aaaaaaa1 fresh accepted"
        ]
    );
    // One question, asked for the account the thread is on.
    w.change(|x| x.settings.push("A file sets a key.".into()));
    let text = w.shows("/account fresh").await;
    assert!(
        text.ends_with("Type /account fresh yes to start it."),
        "{text}"
    );
    assert_eq!(w.shows("/account fresh yes").await, "");
}

#[tokio::test]
async fn a_thread_that_cannot_move_says_why_and_the_yes_still_holds_later() {
    let w = window(&[(WORK, "Work")]);
    w.shows("/account work").await;
    let turn = "A turn is running; wait for it, or stop it.";
    w.change(|x| {
        let next = "nothing was changed";
        x.refuses = Some(ServiceError::new("h7/thread_cannot_swap", turn, next));
    });
    let nothing = "nothing was changed".to_owned();
    for line in ["/account work", "/account work yes", "/account fresh"] {
        assert_eq!(
            w.refused(line).await,
            (turn.to_owned(), nothing.clone()),
            "{line}"
        );
    }
    // Neither the list nor the account it is on needs the turn to end.
    assert!(w.shows("/account").await.contains("> Main"));
    assert_eq!(w.shows("/account main").await, "already on Main");
    w.change(|x| x.refuses = None);
    assert_eq!(w.shows("/account work yes").await, "");
    assert_eq!(w.on(), WORK);
}

#[tokio::test]
async fn a_move_of_a_working_thread_says_that_it_waits() {
    let w = window(&[(WORK, "Work")]);
    w.change(|x| {
        x.told.clear();
        x.works = true;
    });
    let text = w.shows("/account work").await;
    assert_eq!(text, "This thread moves to Work when its turn ends.");
    assert_ne!(w.on(), WORK);
}

#[tokio::test]
async fn names_with_spaces_quotes_and_other_scripts_are_found() {
    let w = window(&[
        ("claude.aaaaaaa1", "Big Client"),
        ("claude.aaaaaaa2", "Büro Köln"),
        ("claude.aaaaaaa3", "仕事 用"),
        ("claude.aaaaaaa4", "Bob's \"lab\""),
        ("claude.aaaaaaa5", "yes"),
        ("claude.aaaaaaa6", "Fresh start"),
    ]);
    w.change(|x| x.told.clear());
    for (line, id) in [
        ("/account big client", "claude.aaaaaaa1"),
        ("/account \"BIG CLIENT\"", "claude.aaaaaaa1"),
        ("/account 'Big Client'", "claude.aaaaaaa1"),
        ("/account  big   client ", "claude.aaaaaaa1"),
        ("/account claude Big Client yes", "claude.aaaaaaa1"),
        ("/account Claude Code big client", "claude.aaaaaaa1"),
        ("/account BÜRO köln", "claude.aaaaaaa2"),
        ("/account 仕事 用", "claude.aaaaaaa3"),
        ("/account 仕事\u{3000}用", "claude.aaaaaaa3"),
        ("/account bob's \"lab\"", "claude.aaaaaaa4"),
        // As a hint of H7 quotes it on Unix, and on Windows.
        (r#"/account claude 'Bob'\''s "lab"'"#, "claude.aaaaaaa4"),
        (r#"/account claude "Bob's \"lab\"""#, "claude.aaaaaaa4"),
        ("/account yes", "claude.aaaaaaa5"),
        ("/account yes yes", "claude.aaaaaaa5"),
        ("/account fresh start", "claude.aaaaaaa6"),
        ("/account claude.aaaaaaa6", "claude.aaaaaaa6"),
        ("/account main", "claude"),
    ] {
        // On none of them, so that each line is a move.
        w.change(|x| x.on = "claude.elsewhere".into());
        assert_eq!(w.shows(line).await, "", "{line}");
        assert_eq!(w.on(), id, "{line}");
    }
}

#[tokio::test]
async fn a_name_under_two_providers_means_the_threads_own() {
    let w = window(&[
        (WORK, "Work"),
        ("codex.bbbbbbb1", "Work"),
        ("codex.bbbbbbb2", "Club"),
    ]);
    w.change(|x| x.told.clear());
    w.shows("/account work").await;
    assert_eq!(w.on(), WORK);
    // Another provider's is refused until it is named.
    let (message, next) = w.refused("/account club").await;
    assert_eq!(
        message,
        "Club is an account of Codex, and this thread is on Claude Code."
    );
    assert_eq!(next, "to move it there, type /account codex Club");
    assert_eq!(w.on(), WORK);
    w.shows("/account codex work").await;
    assert_eq!(w.on(), "codex.bbbbbbb1");
    w.shows("/account main").await;
    assert_eq!(w.on(), "codex");
}

#[tokio::test]
async fn a_line_that_fits_two_accounts_changes_nothing() {
    let w = window(&[
        (WORK, "Work"),
        ("claude.aaaaaaa2", "Work yes"),
        ("claude.aaaaaaa3", "Codex club"),
        ("codex.bbbbbbb1", "Club"),
    ]);
    w.change(|x| x.told.clear());
    for (line, next) in [
        (
            "/account work yes",
            "type /account \"Work yes\" or /account \"Work\" yes",
        ),
        (
            "/account codex club",
            "type /account \"Codex club\" or /account codex \"Club\"",
        ),
    ] {
        let (message, said) = w.refused(line).await;
        assert_eq!(
            message,
            "That can mean more than one thing. Nothing was changed."
        );
        assert_eq!(said, next);
    }
    assert_eq!(w.calls(), Vec::<String>::new());
    // Its question can be answered.
    w.change(|x| x.told.insert("claude".into()).then_some(()).unwrap());
    let text = w.shows("/account work").await;
    assert!(
        text.ends_with("Type /account \"Work\" yes to move it."),
        "{text}"
    );
    assert_eq!(w.shows("/account \"Work\" yes").await, "");
    assert_eq!(w.on(), WORK);
}

#[tokio::test]
async fn an_unknown_name_is_answered_with_the_ones_there_are() {
    let w = window(&[(WORK, "Work"), ("codex.bbbbbbb1", "Club")]);
    let have = "account called \"wrok\". You have: main, Work.";
    for line in [
        "/account wrok",
        "/account wrok yes",
        "/account claude \"wrok\"",
        "/account fresh wrok",
        "/account default wrok",
        "/account agree wrok",
    ] {
        let (message, next) = w.refused(line).await;
        assert_eq!(message, format!("There is no Claude Code {have}"), "{line}");
        assert_eq!(next, "/account shows them", "{line}");
    }
    let (message, _) = w.refused("/account codex wrok").await;
    assert!(message.ends_with("You have: main, Club."), "{message}");
    for (line, usage) in [
        ("/account default", "usage: /account default <name>"),
        ("/account agree", "usage: /account agree <name>"),
    ] {
        assert_eq!(w.refused(line).await.0, usage);
    }
    assert_eq!(w.calls(), Vec::<String>::new());
}

#[tokio::test]
async fn the_default_and_an_agreement_move_no_thread() {
    let w = window(&[(WORK, "Work"), ("codex.bbbbbbb1", "Club")]);
    assert_eq!(
        w.shows("/account default work").await,
        "New Claude Code threads start on Work. Open threads stay where they are."
    );
    w.change(|x| {
        x.on = WORK.into();
        x.told.insert(WORK.into());
    });
    // An agent on Club would have text of both.
    assert_eq!(
        w.shows("/account agree codex club").await,
        "You agreed that conversations may go from Claude Code (Main) and Claude Code (Work) to \
         Codex (Club), in all your threads. This thread stays on Work. To take it back, on the \
         computer H7 runs on: h7 account agreed"
    );
    assert_eq!(
        w.calls(),
        [
            "default claude.aaaaaaa1",
            "agree claude codex.bbbbbbb1",
            "agree claude.aaaaaaa1 codex.bbbbbbb1"
        ]
    );
    w.change(|x| x.told = BTreeSet::from([WORK.into()]));
    let text = w.shows("/account agree work").await;
    assert!(text.starts_with("There is nothing to agree to"), "{text}");
    assert_eq!(w.on(), WORK);
}

#[tokio::test]
async fn what_needs_a_terminal_is_named_and_not_done() {
    let w = window(&[(WORK, "Work")]);
    let add = "Accounts are added on the computer H7 runs on. Run there: h7 account add claude";
    let quoted = h7_accounts::shell_word("My Lab");
    let anns = h7_accounts::shell_word("Ann's Lab");
    for (line, want) in [
        ("/account add work2", format!("{add} work2")),
        ("/account add", format!("{add} <name>")),
        ("/account add claude", format!("{add} <name>")),
        ("/account add My Lab", format!("{add} {quoted}")),
        ("/account add Ann's Lab", format!("{add} {anns}")),
        (
            "/account remove work",
            "That is done on the computer H7 runs on. Run there: h7 account remove work".into(),
        ),
    ] {
        assert_eq!(w.shows(line).await, want, "{line}");
    }
    assert_eq!(w.calls(), Vec::<String>::new());
}

#[tokio::test]
async fn without_a_thread_it_lists_all_and_moves_nothing() {
    let mut w = window(&[(WORK, "Work"), ("codex.bbbbbbb1", "Work")]);
    w.thread = None;
    let text = w.shows("/account").await;
    assert!(
        text.contains("Claude Code\n  Main") && text.contains("Codex\n  Main"),
        "{text}"
    );
    assert!(
        text.ends_with("In a thread, /account <name> moves it."),
        "{text}"
    );
    for line in [
        "/account claude work",
        "/account fresh",
        "/account agree claude work",
    ] {
        let (message, _) = w.refused(line).await;
        assert_eq!(message, "No thread is open.", "{line}");
    }
    let (_, next) = w.refused("/account default work").await;
    assert_eq!(
        next,
        "type /account default claude Work or /account default codex Work"
    );
    w.shows("/account default codex work").await;
    assert_eq!(w.calls(), ["default codex.bbbbbbb1"]);
}

#[tokio::test]
async fn a_device_without_the_right_is_told_how_to_get_it() {
    let w = window(&[(WORK, "Work")]);
    w.change(|x| x.only_reads = true);
    let lines = [
        "/account work",
        "/account default work",
        "/account agree work",
    ];
    for line in lines {
        let (message, next) = w.refused(line).await;
        assert_eq!(message, "This device may not change accounts.", "{line}");
        assert!(next.contains("--tools '*,accounts:use'"), "{line}: {next}");
    }
    assert_eq!(w.on(), "claude");
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(h7_test_support::cases(48)))]

    /// Whatever the accounts are called, the line a question tells the user
    /// to type is the answer to it.
    #[test]
    fn the_line_in_a_question_answers_it(
        names in proptest::collection::btree_set(
            "(yes|work|codex|claude|fresh|main|'|\"|é| ){1,4}", 1..5
        ),
        pick in 0usize..5,
        fresh: bool,
    ) {
        let rt = tokio::runtime::Builder::new_current_thread().build().unwrap();
        rt.block_on(async {
            // Two that differ in spaces alone are told apart by their ids.
            let names: Vec<&str> = names
                .iter()
                .map(|n| n.trim())
                .filter(|n| !n.is_empty() && *n != "main" && *n != "fresh")
                .collect();
            let ids: Vec<String> = (0..names.len())
                .map(|n| format!("{}.aaaaaaa{n}", if n % 2 == 0 { "claude" } else { "codex" }))
                .collect();
            let added: Vec<(&str, &str)> =
                ids.iter().map(String::as_str).zip(names.iter().copied()).collect();
            let w = window(&added);
            let Some(id) = ids.get(pick) else { return };
            // By its id, which nothing else is.
            let verb = if fresh { "fresh " } else { "" };
            let text = w.shows(&format!("/account {verb}{id}")).await;
            let line = text.lines().last().unwrap();
            let line = line.strip_prefix("Type ").unwrap();
            let line = line.rsplit_once(if fresh { " to start" } else { " to move" }).unwrap().0;
            assert_eq!(w.shows(line).await, "", "{line}");
            assert_eq!(w.on(), *id, "{line}");
        });
    }
}

#[tokio::test]
async fn similar_names_mean_one_account_each() {
    let names = [
        "Work",
        "Work 2",
        "work-2",
        "Work2",
        "Wor\u{43a}",
        "Work yes",
        "Work main",
        "1",
        "Client 1",
        "Client 10",
        "default Work",
        "Yes",
        "claude Work",
        "agreed",
        "list",
    ];
    let ids: Vec<String> = (0..names.len())
        .map(|n| format!("claude.aaaaaa{n:02}"))
        .collect();
    let added: Vec<_> = ids.iter().map(String::as_str).zip(names).collect();
    for (id, name) in &added {
        let w = window(&added);
        match w.types(&format!("/account {name}")).await {
            Ok(text) => {
                let line = text.lines().last().unwrap();
                let line = line
                    .strip_prefix("Type ")
                    .unwrap_or_else(|| panic!("{name}: {text}"));
                let line = line.strip_suffix(" to move it.").unwrap();
                w.shows(line).await;
                assert_eq!(w.on(), *id, "{name}: {line}");
            }
            Err(e) => {
                let e = ServiceError::from(e);
                assert_eq!(w.on(), "claude");
                assert!(!e.next.contains("claude.aaaa"), "{name}: {}", e.next);
            }
        }
    }
}

#[test]
fn names_are_compared_as_the_accounts_file_compares_them() {
    for name in [
        " My  Work ",
        "my\u{a0}work",
        "Cafe\u{301}",
        "CAF\u{c9}",
        "Work\u{fe0f}",
        "W\u{e0100}ork",
        "Stra\u{df}e",
        "\u{130}\u{3a3}",
    ] {
        let key = h7_commands::account::key(name);
        assert_eq!(key, h7_accounts::name_key(name), "{name:?}");
    }
}

#[tokio::test]
async fn names_that_look_the_same_are_told_apart_in_words() {
    let names = [(WORK, "My Work"), ("claude.aaaaaaa2", "My  Work")];
    let w = window(&names);
    let (_, next) = w.refused("/account my work").await;
    assert!(!next.contains("claude.aaaaaaa"), "{next}");
    // Each line it names reaches its own account.
    let lines = next.strip_prefix("type ").unwrap().split(" or ");
    for (line, (id, _)) in lines.zip(names) {
        let w = window(&names);
        w.types(line).await.unwrap();
        w.shows(&format!("{line} yes")).await;
        assert_eq!(w.on(), id, "{line}");
    }
}

/// Work was removed and signed in to anew; the old one has text.
#[tokio::test]
async fn a_removed_source_is_told_apart_from_a_new_account_of_its_name() {
    let w = window(&[(WORK, "Work"), ("claude.aaaaaaa2", "Work")]);
    w.change(|x| {
        x.logins
            .iter_mut()
            .filter(|l| l.id == WORK)
            .for_each(|l| l.removed = true);
        x.told = BTreeSet::from([WORK.into()]);
        x.on = WORK.into();
    });
    let text = w.shows("/account work").await;
    assert!(text.contains("from Work (removed) to Work."), "{text}");
    // With another provider in the question, each is named with its own.
    w.change(|x| {
        x.told.insert("codex".into());
    });
    let text = w.shows("/account work").await;
    assert!(text.contains("Claude Code (Work, removed)"), "{text}");
    assert!(text.contains(" to Claude Code (Work)."), "{text}");
}

#[tokio::test]
async fn fifty_accounts_are_all_in_the_list_and_the_question() {
    let names: Vec<String> = (0..50).map(|n| format!("Client {n}")).collect();
    let ids: Vec<String> = (0..50).map(|n| format!("claude.aaaaaa{n:02}")).collect();
    let added: Vec<_> = ids
        .iter()
        .map(String::as_str)
        .zip(names.iter().map(String::as_str))
        .collect();
    let w = window(&added);
    let list = w.shows("/account").await;
    assert!(
        names
            .iter()
            .all(|n| list.lines().any(|l| l.contains(&format!("{n} "))))
    );
    w.change(|x| x.told = ids[..49].iter().cloned().collect());
    let text = w.shows("/account client 49").await;
    assert!(names[..49].iter().all(|n| text.contains(n)));
    assert_eq!(w.shows("/account client 49 yes").await, "");
    assert_eq!(w.on(), ids[49]);
}
