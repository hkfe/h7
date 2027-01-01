#![allow(clippy::expect_used, clippy::unwrap_used)]

//! `h7 account` as a person runs it: the real binary in a temporary home,
//! with fake provider programs that write down their arguments and their
//! environment (`support/providers.rs`). No real program and no real login.

use crate::providers;
use crate::support;

use std::fs;
use std::path::{Path, PathBuf};

use h7_accounts::{Account, Accounts, AccountsFile};
use providers::{EMAIL, LOGIN, Machine, Ran};

impl Machine {
    fn accounts(&self) -> Accounts {
        AccountsFile::new(&self.home()).read().unwrap()
    }

    /// The only account that was ever added.
    fn one(&self) -> Account {
        let accounts = self.accounts();
        assert_eq!(accounts.all().len(), 1);
        accounts.all()[0].clone()
    }

    /// The newest account of this name.
    fn named(&self, name: &str) -> Account {
        let accounts = self.accounts();
        let mut all = accounts.all().iter().rev();
        all.find(|a| a.name == name && !a.removed).unwrap().clone()
    }

    /// Adds an account and confirms it.
    fn have(&self, provider: &str, name: &str) -> Account {
        let answers = if provider == "claude" {
            "n\ny\n"
        } else {
            "y\n"
        };
        self.run(&["add", provider, name], answers).ok();
        self.named(name)
    }
}

/// Every file below `dir`, as text.
fn texts(dir: &Path, into: &mut Vec<(PathBuf, String)>) {
    for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
        let path = entry.path();
        if path.is_dir() {
            texts(&path, into);
        } else if let Ok(bytes) = fs::read(&path) {
            into.push((path, String::from_utf8_lossy(&bytes).into_owned()));
        }
    }
}

#[test]
fn a_confirmed_login_makes_the_account_ready() {
    let m = Machine::new();
    let ran = m.run(&["add", "claude", "Work"], "\ny\n").ok();
    let account = m.one();
    assert!(account.ready && account.made_by_h7);
    assert_eq!((account.name.as_str(), account.login), ("Work", 1));
    for text in [
        &*account.folder.display().to_string(),
        "H7 does not see your password",
        "cleanupPeriodDays",
        "Check the name before you",
        &format!("Signed in as {EMAIL}\n"),
        "Is this the account you want as Work? [y/N]",
        "Work is ready. In a thread, type /account work",
    ] {
        ran.says(text);
    }
    // The documented way to share the notes, and nothing else.
    let notes = fs::read_to_string(account.folder.join("CLAUDE.md")).unwrap();
    assert_eq!(notes, "@~/.claude/CLAUDE.md\n");
    assert_eq!(
        m.commands("claude"),
        ["--version", "auth status", "auth login", "auth status"]
    );
}

#[test]
fn login_and_status_get_the_account_s_folder_and_no_key_of_the_shell() {
    let mut m = Machine::new();
    for (name, value) in [
        ("ANTHROPIC_API_KEY", "key-marker"),
        ("ANTHROPIC_NEW_THING", "thing-marker"),
        ("CLAUDE_CODE_USE_BEDROCK", "1"),
        ("CLAUDE_CODE_USE_POWERSHELL_TOOL", "1"),
        ("CLAUDECODE", "1"),
    ] {
        m.set(name, value);
    }
    let ran = m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    ran.says(
        "without these variables of this shell: \
         ANTHROPIC_API_KEY, ANTHROPIC_NEW_THING, CLAUDE_CODE_USE_BEDROCK",
    );
    ran.never_says("-marker");
    let folder = m.one().folder;
    let calls = m.calls("claude");
    let on_work: Vec<_> = calls
        .iter()
        .filter(|c| c.env.contains_key("CLAUDE_CONFIG_DIR"))
        .collect();
    let ran: Vec<&str> = on_work.iter().map(|c| c.args.as_str()).collect();
    assert_eq!(ran, ["auth login", "auth status"]);
    for call in on_work {
        assert_eq!(Path::new(&call.env["CLAUDE_CONFIG_DIR"]), folder);
        let profiles = Path::new(&call.env["ANTHROPIC_CONFIG_DIR"]);
        assert_eq!(profiles, folder.join("anthropic"));
        for gone in [
            "ANTHROPIC_API_KEY",
            "ANTHROPIC_NEW_THING",
            "CLAUDE_CODE_USE_BEDROCK",
            "CLAUDECODE",
        ] {
            assert!(!call.env.contains_key(gone), "{gone}: {}", call.args);
        }
        assert_eq!(call.env["CLAUDE_CODE_USE_POWERSHELL_TOOL"], "1");
    }
    // Main was asked as the shell has it.
    let main = calls
        .iter()
        .find(|c| c.args == "auth status" && !c.env.contains_key("CLAUDE_CONFIG_DIR"))
        .unwrap();
    assert_eq!(main.env["ANTHROPIC_API_KEY"], "key-marker");
    assert!(!main.env.contains_key("ANTHROPIC_CONFIG_DIR"));
}

#[test]
fn an_account_without_a_saved_and_confirmed_login_is_not_ready() {
    let unsigned = "Work is saved but not signed in. Try again: h7 account login work";
    let not_ready = "Work is not ready. Sign in again: h7 account login work";
    for (mode, answers, says) in [
        ("login-fails", "n\ny\n", unsigned),
        // "Login successful." and exit code 0, with nothing saved.
        ("login-lies", "n\ny\n", unsigned),
        ("status-hangs", "n\ny\n", unsigned),
        ("status-gone", "n\ny\n", unsigned),
        ("", "n\nn\n", not_ready),
        ("", "n\n\n", not_ready),
        ("", "n\nsure\n", not_ready),
        // The terminal was closed.
        ("", "n\n", not_ready),
        ("", "", not_ready),
        ("status-unclear", "n\n\n", not_ready),
    ] {
        let m = Machine::new();
        m.mode("claude", mode);
        let ran = m.run(&["add", "claude", "Work"], answers).fails();
        ran.says(says);
        ran.never_says("is ready");
        // Said once, without an error code after it.
        ran.never_says("h7/server_");
        let account = m.one();
        assert!(!account.ready, "{mode}: {answers:?}");
        assert!(account.folder.is_dir());
        m.run(&["list"], "")
            .ok()
            .says("Work  not ready")
            .says("h7 account login work");
    }
}

#[test]
fn an_unclear_status_leaves_the_answer_to_the_person() {
    let m = Machine::new();
    m.mode("claude", "status-unclear");
    let ran = m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    ran.says("H7 cannot tell from this whether you are signed in.");
    assert!(m.one().ready);
}

#[test]
fn nothing_is_made_when_the_program_is_missing_or_too_old() {
    let mut m = Machine::new();
    m.mode("claude", "old");
    let ran = m.run(&["add", "claude", "Work"], "y\ny\n").fails();
    ran.says("is older than").says("h7/backend_version");
    assert!(m.accounts().all().is_empty());
    m.without_programs();
    let ran = m.run(&["add", "claude", "Work"], "y\ny\n").fails();
    ran.says("Install Claude Code")
        .says("h7/backend_spawn_failed");
    assert!(m.accounts().all().is_empty());
    assert!(!m.home().join("accounts").exists());
}

#[test]
fn status_answers_before_h7_ever_started_here() {
    let m = Machine::new();
    m.sign_in_main("claude");
    assert!(!m.home().exists());
    m.run(&["status", "claude"], "").ok().says("login saved");
}

#[test]
fn a_missing_program_leaves_a_ready_account_ready() {
    let mut m = Machine::new();
    m.have("claude", "Work");
    m.without_programs();
    m.run(&["login", "work"], "y\n").fails();
    m.run(&["status", "work"], "")
        .fails()
        .says("Install Claude Code");
    assert!(m.one().ready);
}

#[test]
fn a_login_that_signs_main_out_is_said() {
    let m = Machine::new();
    m.sign_in_main("claude");
    m.mode("claude", "login-takes-main");
    let ran = m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    ran.says("Main of Claude Code was signed in before and is signed out now.")
        .says("h7 account login claude main");
    // Main was never signed in: nothing was lost.
    let m = Machine::new();
    let ran = m.run(&["add", "claude", "Work"], "n\ny\n").ok();
    ran.never_says("signed out now");
}

#[test]
fn a_new_login_needs_the_same_person_and_stops_the_account_meanwhile() {
    let m = Machine::new();
    m.have("claude", "Work");
    let ran = m.run(&["login", "WORK"], "y\n").ok();
    ran.says("Is this the same account as before? [y/N]");
    // The list as it was while the provider's login ran.
    let during = fs::read_to_string(m.programs().join("during")).unwrap();
    assert!(during.contains("ready = false") && during.contains("login = 2"));
    let account = m.one();
    assert!(account.ready);
    assert_eq!(account.login, 2);

    let ran = m.run(&["login", "work"], "n\n").fails();
    ran.says("Then Work must not go on")
        .says("add this one under a new name");
    assert!(!m.one().ready);
    // "Before" could mean the one that was not confirmed.
    let ran = m.run(&["login", "work"], "y\n").ok();
    ran.never_says("same account as before?")
        .says("Is this the account you confirmed? [y/N]");
    assert!(m.one().ready);
}

#[test]
fn main_signs_in_in_its_recorded_folder() {
    let mut m = Machine::new();
    m.have("claude", "Work");
    // Another shell, set up for Work.
    let work = m.one().folder;
    m.set("CLAUDE_CONFIG_DIR", work.to_str().unwrap());
    m.forget_calls("claude");
    // Nothing was agreed about Main, but its chats hang on who it is.
    m.run(&["login", "claude", "main"], "y\n").ok();
    assert_eq!(m.accounts().main_login("claude"), 0);
    m.run(&["status", "main"], "")
        .ok()
        .says("Main has a saved login");
    let calls = m.calls("claude");
    assert_eq!(calls.len(), 4);
    for call in calls.iter().filter(|c| c.args != "--version") {
        assert!(!call.env.contains_key("CLAUDE_CONFIG_DIR"), "{}", call.args);
    }
    let id = m.one().id;
    let agree = |a: &mut Accounts| {
        a.agree("claude", id.as_str())?;
        a.agree("codex", id.as_str())
    };
    AccountsFile::new(&m.home()).update(agree).unwrap();
    m.run(&["login", "claude", "main"], "y\n").ok();
    assert_eq!(m.accounts().agreed().len(), 2);
    // Somebody else is Main now: what was agreed was about another person.
    m.run(&["login", "claude", "main"], "n\n")
        .ok()
        .says("sends the");
    let left = m.accounts();
    assert_eq!(left.main_login("claude"), 1);
    assert_eq!(left.agreed().len(), 1);
    assert_eq!(left.agreed()[0].from, "codex");
}

#[test]
fn print_shows_the_commands_and_runs_and_changes_nothing() {
    let mut m = Machine::new();
    m.set("ANTHROPIC_API_KEY", "key-marker");
    let ran = m
        .run(&["add", "claude", "Work", "--print", "--", "--sso"], "")
        .ok();
    ran.says("claude auth login --sso")
        .says("claude auth status")
        .says("CLAUDE_CONFIG_DIR=")
        .says("without: ANTHROPIC_API_KEY")
        .never_says("key-marker");
    assert!(!m.home().exists());
    let work = m.have("claude", "Work");
    m.forget_calls("claude");
    let ran = m.run(&["login", "work", "--print"], "").ok();
    ran.says(&format!("CLAUDE_CONFIG_DIR={}", work.folder.display()));
    assert_eq!(m.one(), work);
    assert!(m.calls("claude").is_empty());
    m.run(&["add", "claude", "work", "--print"], "").fails();
}

#[test]
fn words_after_two_dashes_go_to_the_login() {
    let m = Machine::new();
    let ran = m
        .run(&["add", "codex", "Work", "--", "--device-auth"], "y\n")
        .ok();
    ran.says("Logged in using ChatGPT");
    // Codex has no notes file that can include another: no question.
    ran.never_says("Use your usual");
    assert_eq!(
        m.commands("codex"),
        [
            "--version",
            "login status",
            "login --device-auth",
            "login status"
        ]
    );
    let folder = m.one().folder;
    let calls = m.calls("codex");
    let login = calls
        .iter()
        .find(|c| c.args == "login --device-auth")
        .unwrap();
    assert_eq!(Path::new(&login.env["CODEX_HOME"]), folder);
}

#[test]
fn what_h7_cannot_add_is_refused_before_anything_runs() {
    let m = Machine::new();
    for (args, says) in [
        (
            &["add", "claude", "Work", "--", "--console"][..],
            "does not pass --console",
        ),
        (
            &["add", "claude", "Work", "--", "--console=1"],
            "does not pass --console",
        ),
        (
            &["add", "acp", "Work"],
            "This agent has one login here. H7 cannot add another.",
        ),
        (&["add", "gpt", "Work"], "claude, codex"),
        (
            &["login", "claude", "wrok"],
            "no Claude Code account called \"wrok\"",
        ),
        (&["login", "wrok"], "h7 account list shows them"),
        (&["status", "main"], "name the provider too"),
        (&["remove", "claude"], "is a provider"),
        (&["add", "claude", "--print"], "h7/server_usage"),
        (&["frob"], "unknown account command"),
        (&["list", "--print"], "h7/server_usage"),
    ] {
        m.run(args, "y\ny\n").fails().says(says);
    }
    for name in ["main", "", "claude", "a\u{7}b"] {
        let ran = m.run(&["add", "claude", name], "y\ny\n").fails();
        ran.says("h7/account_bad_name");
    }
    assert!(m.accounts().all().is_empty());
    assert!(!m.commands("claude").iter().any(|c| c.contains("login")));
}

#[test]
fn a_chosen_folder_must_be_free() {
    let mut m = Machine::new();
    let user = m.user();
    let project = user.join("project");
    for dir in [&user.join(".claude"), &user.join(".codex"), &project] {
        fs::create_dir_all(dir).unwrap();
    }
    fs::create_dir_all(m.home()).unwrap();
    let book = format!("[workspaces]\np = '{}'\n", project.display());
    fs::write(m.home().join("workspaces.toml"), book).unwrap();
    let inside = project.join("login");
    fs::create_dir_all(&inside).unwrap();
    let profiles = user.join(".config");
    fs::create_dir_all(profiles.join("anthropic")).unwrap();
    let moved = user.join("moved");
    fs::create_dir_all(moved.join("anthropic")).unwrap();
    let here = moved.join("anthropic");
    m.set("ANTHROPIC_CONFIG_DIR", here.to_str().unwrap());
    for (folder, why) in [
        (PathBuf::from("relative"), "absolute"),
        (user.join("nowhere"), "does not exist"),
        (user.join(".claude"), "usual login"),
        // Another provider's.
        (user.join(".codex"), "usual login"),
        // Main's profiles are in `anthropic` there, as an account's would be.
        (profiles.clone(), "usual login"),
        (profiles.join("anthropic"), "usual login"),
        // The same where a variable of this shell puts them.
        (moved.clone(), "usual login"),
        (inside, "inside a workspace"),
        (m.home(), "H7's own folder"),
    ] {
        let folder = folder.to_str().unwrap();
        let ran = m
            .run(&["add", "claude", "Work", "--folder", folder], "n\ny\n")
            .fails();
        ran.says("h7/account_bad_folder").says(why);
    }
    assert!(m.accounts().all().is_empty());

    // Its own notes are not asked about and not replaced.
    let own = user.join("my löogin");
    fs::create_dir_all(&own).unwrap();
    fs::write(own.join("CLAUDE.md"), "mine").unwrap();
    let own_text = own.to_str().unwrap();
    let ran = m
        .run(&["add", "claude", "Work", "--folder", own_text], "y\n")
        .ok();
    ran.never_says("Use your usual");
    assert_eq!(fs::read_to_string(own.join("CLAUDE.md")).unwrap(), "mine");
    let account = m.one();
    assert_eq!(account.folder, own);
    assert!(!account.made_by_h7);
    m.run(&["add", "codex", "Other", "--folder", own_text], "y\n")
        .fails()
        .says("h7/account_bad_folder");
}

#[test]
fn a_name_under_two_providers_needs_the_provider() {
    let m = Machine::new();
    m.have("claude", "Work");
    m.have("codex", "work");
    m.run(&["rename", "work", "Office"], "")
        .fails()
        .says("claude work, codex work");
    m.run(&["rename", "codex", "work", "My Office"], "")
        .ok()
        .says("work is called My Office now.");
    m.run(&["rename", "my office", "Lab"], "").ok();
    assert_eq!(m.named("Lab").backend(), "codex");
    // The provider's shown name works too.
    m.run(&["rename", "Claude Code", "WORK", "Office"], "").ok();
    assert_eq!(m.named("Office").backend(), "claude");
    m.run(&["rename", "claude", "main", "X"], "")
        .fails()
        .says("H7 cannot rename it");
}

#[test]
fn a_default_is_a_login_that_can_be_used() {
    let m = Machine::new();
    let work = m.have("claude", "Work");
    m.run(&["add", "claude", "Lab"], "n\nn\n").fails();
    m.run(&["default", "lab"], "")
        .fails()
        .says("h7/account_not_ready");
    m.run(&["default", "claude", "work"], "")
        .ok()
        .says("New Claude Code threads start on Work. Open threads stay where they are.");
    assert_eq!(m.accounts().default_for("claude"), work.id.as_str());
    let listed = m.run(&["list", "claude"], "").ok();
    let line = listed.line("Work");
    assert!(line.ends_with("new threads"), "{line}");
    m.run(&["default", "main"], "").ok().says("start on Main");
    assert_eq!(m.accounts().default_for("claude"), "claude");
}

#[test]
fn the_status_of_all_asks_each_login_in_its_own_folder() {
    let m = Machine::new();
    m.run(&["list", "codex"], "")
        .ok()
        .says("Add another: h7 account add codex <name>");
    m.have("claude", "Work");
    m.have("claude", "Uni");
    fs::remove_file(m.named("Uni").folder.join(".credentials.json")).unwrap();
    m.have("claude", "Gone");
    fs::remove_dir_all(m.named("Gone").folder).unwrap();
    m.forget_calls("claude");
    let ran = m.run(&["status", "claude"], "").ok();
    assert!(ran.line("Main").contains("signed out"));
    assert!(ran.line("Work").contains("login saved"));
    let uni = ran.line("Uni");
    assert!(uni.contains("signed out") && uni.contains("h7 account login uni"));
    let gone = ran.line("Gone");
    assert!(gone.contains("folder missing") && gone.contains("h7 account folder gone"));
    // Nothing ran for the missing folder, and it was not made again.
    assert_eq!(m.commands("claude").len(), 3);
    assert!(!m.named("Gone").folder.exists());
    m.run(&["login", "gone"], "y\n")
        .fails()
        .says("h7/account_missing");
    assert!(m.named("Gone").ready);
}

#[test]
fn a_moved_folder_needs_the_marker_and_a_new_login() {
    let m = Machine::new();
    let work = m.have("claude", "Work");
    let moved = m.user().join("moved");
    fs::create_dir_all(&moved).unwrap();
    let to = moved.to_str().unwrap();
    m.run(&["folder", "work", to], "")
        .fails()
        .says("no .h7-account file");
    fs::remove_dir(&moved).unwrap();
    fs::rename(&work.folder, &moved).unwrap();
    m.run(&["folder", "work", to], "n\n")
        .ok()
        .says("It needs a new login")
        .says("h7 account login work");
    let account = m.one();
    assert_eq!((&account.id, &account.folder), (&work.id, &moved));
    assert!(!account.ready);
    m.run(&["folder", "work", to], "\ny\n").ok();
    assert!(m.one().ready);
    let last = m.calls("claude").pop().unwrap();
    assert!(last.args == "auth status");
}

#[test]
fn main_takes_the_shell_s_folder_and_forgets_what_was_agreed_about_it() {
    let mut m = Machine::new();
    let work = m.have("claude", "Work");
    let lab = m.have("claude", "Lab");
    AccountsFile::new(&m.home())
        .update(|a| {
            a.agree("claude", work.id.as_str())?;
            a.agree(work.id.as_str(), lab.id.as_str())
        })
        .unwrap();
    m.run(&["main", "claude"], "").ok().says("Nothing changed.");
    assert_eq!(m.accounts().agreed().len(), 2);
    m.set("CLAUDE_CONFIG_DIR", work.folder.to_str().unwrap());
    m.run(&["main", "claude"], "")
        .fails()
        .says("h7/account_main_changed");
    let other = m.user().join("other");
    m.set("CLAUDE_CONFIG_DIR", other.to_str().unwrap());
    // It gets the conversations of Main's threads, so that needs a yes.
    m.run(&["main", "claude"], "")
        .fails()
        .says("the conversation so far to that login")
        .says("Nothing changed.");
    assert_eq!(m.accounts().agreed().len(), 2);
    m.run(&["main", "claude"], "y\n").ok().says("Restart H7");
    let accounts = m.accounts();
    assert_eq!(accounts.main_folder("claude"), other.to_str());
    assert_eq!(accounts.agreed().len(), 1);
}

#[test]
fn an_agreement_can_be_taken_back_by_name() {
    let m = Machine::new();
    m.run(&["agreed"], "").ok().says("You have not agreed");
    let work = m.have("claude", "Work");
    let codex = m.have("codex", "Work");
    let agree = |pairs: &[(&str, &str)]| {
        AccountsFile::new(&m.home())
            .update(|a| pairs.iter().try_for_each(|(from, to)| a.agree(from, to)))
            .unwrap();
    };
    let (work, codex) = (work.id.as_str(), codex.id.as_str());
    agree(&[("claude", work), ("codex", work), ("codex", codex)]);
    m.run(&["agreed"], "")
        .ok()
        .says("from Claude Code (Main) to Claude Code (Work)")
        .says("from Codex (Main) to Claude Code (Work)");
    // Two providers have a Main and a Work.
    m.run(&["agreed", "--forget", "main", "work"], "")
        .fails()
        .says("name the provider");
    m.run(&["agreed", "--forget", "main", "claude", "work"], "")
        .ok()
        .says("from Claude Code (Main) to Claude Code (Work)");
    assert!(!m.accounts().has_agreed("claude", work));
    assert!(m.accounts().has_agreed("codex", work));
    m.run(
        &["agreed", "--forget", "codex", "main", "claude", "work"],
        "",
    )
    .ok();
    m.run(&["agreed", "--forget", "main", "nobody"], "").fails();
    let left = m.accounts();
    assert_eq!(left.agreed().len(), 1);
    assert!(left.has_agreed("codex", codex));
}

#[test]
fn a_removed_account_keeps_its_folder_and_signs_out_only_when_asked() {
    let m = Machine::new();
    let work = m.have("claude", "Work");
    m.run(&["default", "work"], "").ok();
    let lab = m.have("claude", "Lab");
    m.forget_calls("claude");
    let ran = m.run(&["remove", "work"], "\n").ok();
    ran.says("Work is removed. Its folder still holds its chats:")
        .says(&work.folder.display().to_string());
    assert!(m.commands("claude").is_empty());
    assert!(work.folder.join(".credentials.json").exists());
    assert_eq!(m.accounts().default_for("claude"), "claude");
    m.run(&["status", "work"], "").fails();

    m.run(&["remove", "lab"], "y\n").ok();
    let calls = m.calls("claude");
    let logout = calls.iter().find(|c| c.args == "auth logout").unwrap();
    assert_eq!(Path::new(&logout.env["CLAUDE_CONFIG_DIR"]), lab.folder);
    assert!(!lab.folder.join(".credentials.json").exists());
    assert!(lab.folder.is_dir());

    m.have("claude", "Work");
    m.mode("claude", "logout-fails");
    let ran = m.run(&["remove", "work"], "y\n").fails();
    ran.says("could not sign out of Work")
        .says("Work is removed.");
    m.run(&["remove", "claude", "main"], "y\n")
        .fails()
        .says("Main is your usual login. H7 cannot remove it.");
}

#[test]
fn without_a_name_it_asks_until_there_is_one_the_account_can_have() {
    let m = Machine::new();
    m.have("claude", "Work");
    let answers = "\nmain\nWORK\n Uni \n\ny\n";
    let ran = m.run(&["add", "claude"], answers).ok();
    ran.says("A name for the new Claude Code account, such as Work:")
        .says("a name is not empty")
        .says("is the name of the usual login")
        .says("another account has it")
        .says("Uni is ready. In a thread, type /account uni");
    let names: Vec<_> = m.accounts().all().iter().map(|a| a.name.clone()).collect();
    assert_eq!(names, ["Work", "Uni"]);
    // Nobody there to answer: nothing is made.
    m.run(&["add", "codex"], "").fails().says("needs a name");
    m.run(&["add", "codex", "--print"], "").fails();
    assert_eq!(m.accounts().all().len(), 2);
}

#[test]
fn a_window_of_its_own_stays_until_enter_also_after_a_failure() {
    const STAYS: &str = "Press Enter to close this window.";
    let m = Machine::new();
    let mut running = m.start(&["add", "claude", "Work", "--stay"]);
    running = running.also_answer("\ny\n");
    running.wait_for("Work is ready.");
    running.wait_for(STAYS);
    running.answer("\n").ok();
    // Why it failed is said before, and once.
    let ran = m.run(&["add", "claude", "Work", "--stay"], "\n").fails();
    assert_eq!(ran.text().matches("another account has it").count(), 1);
    ran.says(STAYS);
    m.run(&["list"], "").ok().never_says(STAYS);
    m.run(&["list", "--stay"], "").fails();
}

#[test]
fn nothing_the_provider_says_about_a_person_is_kept() {
    let m = Machine::new();
    m.have("claude", "Work");
    m.run(&["status", "work"], "").ok().says(EMAIL);
    m.run(&["login", "work"], "n\n").fails();
    m.run(&["list"], "").ok().never_says(EMAIL);
    let mut files = Vec::new();
    texts(&m.home(), &mut files);
    assert!(files.len() > 2);
    for (path, text) in files {
        assert!(!text.contains(EMAIL), "{}", path.display());
        let login = path.ends_with(".credentials.json");
        assert_eq!(text.contains(LOGIN), login, "{}", path.display());
    }
}

#[test]
fn a_damaged_list_is_reported_and_kept() {
    let m = Machine::new();
    m.have("claude", "Work");
    let file = m.home().join("accounts.toml");
    let broken = fs::read_to_string(&file).unwrap() + "[[account\n";
    fs::write(&file, &broken).unwrap();
    for args in [
        &["list"][..],
        &["add", "claude", "Lab"],
        &["remove", "work"],
        &["login", "work"],
    ] {
        let ran: Ran = m.run(args, "n\ny\n").fails();
        ran.says("h7/account_list_unreadable");
    }
    assert_eq!(fs::read_to_string(&file).unwrap(), broken);
}

#[test]
fn a_second_login_waits_for_the_first() {
    let m = Machine::new();
    m.have("codex", "Work");
    let lock = fs::File::options()
        .write(true)
        .open(m.home().join("accounts-login.lock"))
        .unwrap();
    lock.lock().unwrap();
    let mut second = m.start(&["add", "codex", "Lab"]);
    second.wait_for("Another login is running");
    let logins = m.commands("codex");
    assert_eq!(logins.iter().filter(|c| *c == "login").count(), 1);
    drop(lock);
    second.answer("y\n").ok();
    assert!(m.named("Lab").ready);
}

/// Unix: Windows has no signal another process can send to one console
/// program without a console of its own.
#[cfg(unix)]
#[test]
fn ctrl_c_in_the_login_leaves_an_account_that_can_sign_in_later() {
    let m = Machine::new();
    m.mode("claude", "login-waits");
    let running = m.start(&["add", "claude", "Work"]);
    let mut running = running.also_answer("n\n");
    running.wait_for("waiting for the browser");
    running.interrupt();
    let ran = running.answer("").fails();
    ran.says("Work is saved but not signed in. Try again: h7 account login work");
    assert!(!m.one().ready);
    m.mode("claude", "");
    m.run(&["login", "work"], "y\n").ok();
    assert!(m.one().ready);
}

#[cfg(unix)]
#[test]
fn ctrl_c_at_a_question_says_how_to_go_on() {
    let m = Machine::new();
    let running = m.start(&["add", "claude", "Work"]);
    let mut running = running.also_answer("n\n");
    running.wait_for("Is this the account you want");
    running.interrupt();
    let ran = running.end().fails();
    ran.says("Work is not ready. Sign in again: h7 account login work");
    assert!(!m.one().ready);
}

/// A thread on `id` whose log ends inside a turn.
async fn thread_in_a_turn(home: &Path, id: &str) {
    use h7_services_api::pb::thread::{CreatedEvent, TierEvent};
    use h7_store::log::{LogOptions, LogStore, NewEntry};
    use h7_threads::kinds::{backend, thread};
    use prost::Message;
    let cfg = h7_store::StoreConfig::new(home);
    let logs = LogStore::open(&cfg.logs_dir(), LogOptions::from(&cfg)).unwrap();
    let me: h7_kernel::Address = "h7://o/n/thread/t".parse().unwrap();
    let created = CreatedEvent {
        backend: id.to_owned(),
        cwd: "/w".to_owned(),
        ..CreatedEvent::default()
    };
    let hot = TierEvent {
        tier: "hot".to_owned(),
        reason: "message".to_owned(),
        ..TierEvent::default()
    };
    for (kind, payload) in [
        (thread::CREATED, created.encode_to_vec()),
        (thread::TIER, hot.encode_to_vec()),
        (backend::TURN_STARTED, b"{}".to_vec()),
    ] {
        let entry = NewEntry::new(me.clone(), kind, payload);
        logs.append(&me, entry).await.unwrap();
    }
    logs.flush_all().await.unwrap();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_running_turn_is_only_stopped_when_the_person_says_so() {
    use h7_server::boot::boot;
    use h7_server::serve::{Server, default_endpoints};
    let m = Machine::new();
    let work = m.have("claude", "Work");
    let home = m.home();
    thread_in_a_turn(&home, work.id.as_str()).await;
    let pipe = default_endpoints(&home).remove(0);
    let server = Server::start(boot(&home, false).unwrap(), vec![pipe])
        .await
        .unwrap();
    let m = tokio::task::spawn_blocking(move || {
        let ran = m.run(&["remove", "work"], "n\n").fails();
        ran.says("1 thread is on Work. It keeps its history.")
            .says("A turn is running on Work. Stop it? [y/N]")
            .says("Work is not removed.");
        assert!(!m.one().removed);
        m
    })
    .await
    .unwrap();
    server.stop().await;
    // No server: a crash left the turn open, and there is nothing to stop.
    let ran = m.run(&["remove", "work"], "n\n").ok();
    ran.never_says("A turn is running");
    assert!(m.one().removed);
}

/// A yes to stopping a turn: the account goes first, and the command signs
/// out only when the server has ended the turn.
#[tokio::test(flavor = "multi_thread")]
async fn removing_waits_for_the_running_turn_to_end_and_then_signs_out() {
    use h7_identity::{KeyKind, Keypair};
    use h7_server::boot::boot;
    use h7_server::pair::{Pairing, pair};
    use h7_server::serve::{Server, default_endpoints};
    let m = Machine::new();
    let work = m.have("claude", "Work");
    let home = m.home();
    fs::write(home.join("node.toml"), "owner = \"o\"\nnode = \"n\"\n").unwrap();
    thread_in_a_turn(&home, work.id.as_str()).await;
    let key = Keypair::from_seed(KeyKind::Client, &[71; 32]);
    let tui = Pairing::new("tui-1", &key.public().to_hex(), None, None).unwrap();
    pair(&home, &tui).unwrap();
    let pipe = default_endpoints(&home).remove(0);
    let server = Server::start(boot(&home, false).unwrap(), vec![pipe])
        .await
        .unwrap();
    m.forget_calls("claude");
    let removing = std::thread::spawn(move || {
        let ran = m.run(&["remove", "work"], "y\ny\n").ok();
        (m, ran)
    });
    let file = AccountsFile::new(&home);
    while !file.read().unwrap().get(work.id.as_str()).unwrap().removed {
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    let login = work.folder.join(".credentials.json");
    assert!(login.exists(), "signed out before the turn ended");
    // The thread wakes up, and ends the turn that nothing runs any more.
    let me = server.node.child("client", "tui-1").unwrap();
    let client = support::Client::connect(&server.endpoints[0], me, key)
        .await
        .unwrap();
    let gateway = server.node.child("gateway", "main").unwrap();
    client.attach(&gateway).await;
    let thread = server.node.child("thread", "t").unwrap();
    client.call(&thread, "interrupt", Vec::new()).await;
    let (m, ran) = tokio::task::spawn_blocking(move || removing.join().unwrap())
        .await
        .unwrap();
    server.stop().await;
    ran.says("Work is removed.")
        .never_says("could not see it end");
    assert!(m.commands("claude").contains(&"auth logout".to_owned()));
    assert!(!login.exists());
}

#[test]
fn removing_the_default_says_where_new_threads_start() {
    let m = Machine::new();
    m.have("claude", "Work");
    m.have("claude", "Lab");
    m.run(&["default", "work"], "").ok();
    // Another one changes nothing for new threads.
    let ran = m.run(&["remove", "lab"], "\n").ok();
    ran.never_says("new threads");
    let ran = m.run(&["remove", "work"], "\n").ok();
    assert_eq!(m.accounts().default_for("claude"), "claude");
    ran.says("new threads of Claude Code start on Main.");
}

#[test]
fn similar_names_are_each_found_and_one_in_the_middle_goes_alone() {
    let m = Machine::new();
    let names = [
        "Work",
        "Work 2",
        "work-2",
        "Wor\u{43a}",
        "codex",
        "Client 1",
        "Client 10",
    ];
    let had: Vec<_> = names.iter().map(|n| m.have("claude", n)).collect();
    for name in names {
        let ran = m.run(&["status", "claude", name], "").ok();
        ran.says(&format!("{name} has a saved login."));
    }
    m.run(&["remove", "client 1"], "\n")
        .ok()
        .says("Client 1 is removed");
    let left = m.accounts();
    let left: Vec<_> = left.of("claude").map(|a| a.name.clone()).collect();
    assert_eq!(
        left,
        [
            "Work",
            "Work 2",
            "work-2",
            "Wor\u{43a}",
            "codex",
            "Client 10"
        ]
    );
    assert!(had[5].folder.is_dir());
    // The same name again is another account, and only that one goes.
    let new = m.have("claude", "Client 1");
    assert_ne!(new.folder, had[5].folder);
    m.run(&["agreed"], "").ok();
}

/// Both of a pair are called Work: one was removed and signed in to anew.
#[test]
fn forgetting_an_agreement_takes_the_new_account_of_a_removed_ones_name() {
    let m = Machine::new();
    let old = m.have("claude", "Work");
    let lab = m.have("claude", "Lab");
    m.run(&["remove", "work"], "\n").ok();
    let new = m.have("claude", "Work");
    AccountsFile::new(&m.home())
        .update(|a| {
            a.agree(old.id.as_str(), lab.id.as_str())?;
            a.agree(new.id.as_str(), lab.id.as_str())
        })
        .unwrap();
    m.run(&["agreed"], "")
        .ok()
        .says("from Claude Code (Work, removed) to Claude Code (Lab)")
        .says("from Claude Code (Work) to Claude Code (Lab)");
    m.run(&["agreed", "--forget", "work", "lab"], "").ok();
    assert!(!m.accounts().has_agreed(new.id.as_str(), lab.id.as_str()));
}
