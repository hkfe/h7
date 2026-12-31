//! `h7 account` (`h7-server account`): the logins of the providers. It
//! runs in a terminal on the machine H7 runs on, because the provider's own
//! program does the login there; H7 sees no password and no token.
//!
//! Only this command adds, renames, moves or removes an account, and
//! nothing here moves a thread or proposes another account. What a provider
//! prints about a login goes to this terminal and nowhere else.
//!
//! A login ends in the user's own answer: neither the exit code of the
//! provider's program nor its words make an account ready.

mod change;
mod login;
mod show;
mod terminal;
mod threads;
mod who;

use std::path::{Path, PathBuf};

use h7_accounts::{Accounts, AccountsFile};

use crate::boot;
use crate::error::ServerError;
use terminal::Terminal;
use who::Agents;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AccountOptions {
    pub home: Option<PathBuf>,
    /// Wait for Enter at the end: the window closes with the command, as
    /// one the desktop app opened does.
    pub stay: bool,
    pub command: AccountCommand,
}

/// One command. `who` is a name, or a provider and a name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AccountCommand {
    Help,
    Add {
        provider: String,
        /// None: the command asks for it.
        name: Option<String>,
        folder: Option<PathBuf>,
        /// Only say what would run.
        print: bool,
        /// For the provider's own login command.
        login: Vec<String>,
    },
    Login {
        who: Vec<String>,
        print: bool,
        login: Vec<String>,
    },
    /// One login; nothing or a provider: every login there.
    Status {
        who: Vec<String>,
    },
    List {
        provider: Option<String>,
    },
    Rename {
        who: Vec<String>,
        name: String,
    },
    Default {
        who: Vec<String>,
    },
    Folder {
        who: Vec<String>,
        folder: PathBuf,
    },
    /// Accept the folder Main has in this shell.
    Main {
        provider: String,
    },
    Agreed,
    Forget {
        between: Vec<String>,
    },
    Remove {
        who: Vec<String>,
    },
}

pub const USAGE: &str = "\
usage: h7 account <command> [--home <dir>]
  add <provider> [<name>] [--folder <path>] [--print] [-- <login arguments>]
                                    add a login of your own and sign in
  login [<provider>] <name> [--print] [-- <login arguments>]
                                    sign in again
  status [<provider>] [<name>]      ask the provider's program who is signed in
  list [<provider>]                 the logins H7 knows
  rename [<provider>] <name> <new name>
  default [<provider>] <name>       where new threads start
  folder [<provider>] <name> <path> say where its folder is now
  main <provider>                   accept the usual login this shell has
  agreed [--forget <from> <to>]     what you agreed may be sent where
  remove [<provider>] <name>        forget a login; its folder stays
<provider> is claude or codex. The usual login is called main.
With --stay, add and login wait for Enter at the end.";

fn usage(why: &str) -> ServerError {
    ServerError::Usage(format!("{why}\n{USAGE}"))
}

/// The words after `account`.
pub fn parse(args: &[String]) -> Result<AccountOptions, ServerError> {
    let (mut words, mut home, mut folder) = (Vec::new(), None, None);
    let (mut print, mut stay, mut forget, mut login) = (false, false, false, None);
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        let mut value = || {
            let value = rest.next().map(PathBuf::from);
            value.ok_or_else(|| usage(&format!("{arg} needs a value")))
        };
        match arg.as_str() {
            "--home" => home = Some(value()?),
            "--folder" => folder = Some(value()?),
            "--print" => print = true,
            "--stay" => stay = true,
            "--forget" => forget = true,
            "--help" | "-h" => {
                return Ok(AccountOptions {
                    home,
                    stay: false,
                    command: AccountCommand::Help,
                });
            }
            "--" => login = Some(rest.by_ref().cloned().collect::<Vec<_>>()),
            flag if flag.starts_with('-') => return Err(usage(&format!("unknown flag {flag}"))),
            _ => words.push(arg.clone()),
        }
    }
    let command = words.first().map_or("help", String::as_str).to_owned();
    let words = words.get(1..).unwrap_or_default().to_vec();
    let signs_in = matches!(command.as_str(), "add" | "login");
    if (print || stay || login.is_some()) && !signs_in {
        return Err(usage("--print, --stay and -- go with add and login"));
    }
    if folder.is_some() && command != "add" {
        return Err(usage("--folder goes with add"));
    }
    if forget && command != "agreed" {
        return Err(usage("--forget goes with agreed"));
    }
    let login = login.unwrap_or_default();
    let command = match (command.as_str(), words.as_slice()) {
        ("help", _) => AccountCommand::Help,
        ("add", [provider, name]) => AccountCommand::Add {
            provider: provider.clone(),
            name: Some(name.clone()),
            folder,
            print,
            login,
        },
        ("add", [provider]) if !print => AccountCommand::Add {
            provider: provider.clone(),
            name: None,
            folder,
            print,
            login,
        },
        ("add", _) => return Err(usage("add takes a provider and one name")),
        ("login", [_] | [_, _]) => AccountCommand::Login {
            who: words,
            print,
            login,
        },
        ("status", [] | [_] | [_, _]) => AccountCommand::Status { who: words },
        ("list", [] | [_]) => AccountCommand::List {
            provider: words.into_iter().next(),
        },
        ("rename", [who @ .., name]) if matches!(who.len(), 1 | 2) => AccountCommand::Rename {
            who: who.to_vec(),
            name: name.clone(),
        },
        ("folder", [who @ .., folder]) if matches!(who.len(), 1 | 2) => AccountCommand::Folder {
            who: who.to_vec(),
            folder: PathBuf::from(folder),
        },
        ("default", [_] | [_, _]) => AccountCommand::Default { who: words },
        ("remove", [_] | [_, _]) => AccountCommand::Remove { who: words },
        ("main", [provider]) => AccountCommand::Main {
            provider: provider.clone(),
        },
        ("agreed", []) if !forget => AccountCommand::Agreed,
        ("agreed", [_, _, ..]) if forget && words.len() <= 4 => {
            AccountCommand::Forget { between: words }
        }
        (
            "login" | "status" | "list" | "rename" | "folder" | "default" | "remove" | "main"
            | "agreed",
            _,
        ) => return Err(usage(&format!("{command} got the wrong number of words"))),
        (other, _) => return Err(usage(&format!("unknown account command {other}"))),
    };
    Ok(AccountOptions {
        home,
        stay,
        command,
    })
}

/// What every command works with.
struct App {
    home: PathBuf,
    file: AccountsFile,
    agents: Agents,
    terminal: Terminal,
}

impl App {
    fn read(&self) -> Result<Accounts, ServerError> {
        Ok(self.file.read()?)
    }
}

/// `path` as this process would open it.
fn absolute(path: &Path) -> PathBuf {
    std::path::absolute(path).unwrap_or_else(|_| path.to_owned())
}

pub fn run(opts: AccountOptions) -> Result<(), ServerError> {
    if !opts.stay {
        return run_now(opts);
    }
    let done = run_now(opts).map_err(|e| {
        match e {
            ServerError::Said => {}
            ServerError::Coded(e) => crate::tell(&e),
            other => crate::tell(&other.into()),
        }
        ServerError::Said
    });
    terminal::line("\nPress Enter to close this window.");
    done
}

fn run_now(opts: AccountOptions) -> Result<(), ServerError> {
    use AccountCommand as C;
    if opts.command == C::Help {
        println!("{USAGE}");
        return Ok(());
    }
    // The folders of accounts are absolute, so the home must be too.
    let home = absolute(&boot::resolve_home(opts.home.as_deref()));
    let looks = matches!(
        opts.command,
        C::Status { .. } | C::List { .. } | C::Agreed | C::Add { print: true, .. }
    );
    if !looks {
        // A 0.5 home is set aside at the first 0.6 start: whatever was
        // written before that would go with it.
        crate::said_backup(boot::check_home(&home)?);
    }
    let app = App {
        file: AccountsFile::new(&home),
        agents: Agents::shipped(&home)?,
        home,
        terminal: Terminal::new()?,
    };
    match opts.command {
        C::Help => Ok(()),
        C::Add {
            provider,
            name,
            folder,
            print,
            login,
        } => {
            let new = login::New {
                provider: &provider,
                name: name.as_deref(),
                folder: folder.as_deref(),
                login: &login,
            };
            if print {
                app.print_add(&new)
            } else {
                app.add(&new)
            }
        }
        C::Login { who, print, login } => app.login(&who, print, &login),
        C::Status { who } => app.status(&who),
        C::List { provider } => app.list(provider.as_deref()),
        C::Rename { who, name } => app.rename(&who, &name),
        C::Default { who } => app.set_default(&who),
        C::Folder { who, folder } => app.folder(&who, &folder),
        C::Main { provider } => app.main(&provider),
        C::Agreed => app.agreed(),
        C::Forget { between } => app.forget(&between),
        C::Remove { who } => app.remove(&who),
    }
}
