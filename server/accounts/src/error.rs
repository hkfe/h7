//! What can go wrong with accounts. Messages carry no code; `code()` has
//! it, and `next_step()` says what to do.
//!
//! Some messages name a login folder. Only the local terminal and clients
//! that may use accounts see those; everybody else gets
//! [`AccountsError::without_paths`].

use std::io;
use std::path::PathBuf;

use h7_errors::{Code, Coded, INTERNAL, codes};

/// Why an account's folder counts as missing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Gone {
    /// Nothing is there.
    Folder,
    /// The folder is there without H7's marker: an empty mount point, for
    /// one.
    Marker,
    /// The marker is another account's.
    OtherAccount,
    /// The account was made in another `H7_HOME`: this one is a copy, or it
    /// was moved.
    OtherHome,
    /// It is there, and H7 cannot look into it.
    Unreadable(io::ErrorKind),
}

#[derive(Debug, thiserror::Error)]
pub enum AccountsError {
    /// `text` is what was typed; `have` the names that exist.
    #[error("There is no {provider} account called {text:?}. You have: {}.", have.join(", "))]
    Unknown {
        provider: String,
        text: String,
        have: Vec<String>,
    },
    #[error("There is no account {0:?} here. Nothing was sent, and no other account was used.")]
    UnknownId(String),
    #[error(
        "{name}'s folder {}: {}{}. Nothing was sent, and no other account was used.",
        state(*why),
        folder.display(),
        gone(*why)
    )]
    Missing {
        backend: String,
        name: String,
        folder: PathBuf,
        why: Gone,
    },
    /// Its disk may be gone, or only slow: nobody knows.
    #[error("{name}'s folder does not answer: {}. Nothing was sent.", folder.display())]
    NoAnswer { name: String, folder: PathBuf },
    #[error("{name} was removed. Nothing was sent.")]
    Removed { backend: String, name: String },
    #[error("The login of {name} is not finished. Nothing was sent.")]
    NotReady { backend: String, name: String },
    #[error(
        "H7 was started with another login folder for {backend} than before. Nothing was sent to Main."
    )]
    MainChanged { backend: String },
    #[error("{backend}'s Main points at the login folder of {name}. Nothing was sent to Main.")]
    MainIsAccount { backend: String, name: String },
    #[error("H7 cannot write in {name}'s folder")]
    NotWritable {
        name: String,
        #[source]
        source: io::Error,
    },
    /// `at` holds nothing private; `why` may quote the file.
    #[error("H7 cannot read accounts.toml: {at}. Threads on Main go on.")]
    Unreadable { at: String, why: String },
    /// Nothing changed: the old file is as it was.
    #[error("H7 could not save accounts.toml; nothing was changed")]
    NotSaved(#[source] io::Error),
    #[error("{name:?} cannot be an account's name: {why}")]
    BadName { name: String, why: String },
    #[error("H7 cannot use the folder {}: {why}", folder.display())]
    BadFolder { folder: PathBuf, why: String },
    #[error("Main is your usual login. H7 cannot {0} it.")]
    IsMain(&'static str),
}

fn state(why: Gone) -> &'static str {
    match why {
        Gone::Unreadable(_) => "cannot be read",
        _ => "is missing",
    }
}

fn gone(why: Gone) -> String {
    let why = match why {
        Gone::Folder => "",
        Gone::Marker => " (it has no .h7-account file; is its disk connected?)",
        Gone::OtherAccount => " (the folder there is another account's)",
        Gone::OtherHome => " (it belongs to another H7 home)",
        Gone::Unreadable(kind) => return format!(" ({kind})"),
    };
    why.to_owned()
}

/// A name as one word of a shell command.
pub fn shell_word(name: &str) -> String {
    if name
        .chars()
        .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
    {
        name.to_owned()
    } else if cfg!(windows) {
        format!("\"{}\"", name.replace('"', "\\\""))
    } else {
        // Single quotes keep everything as it is; one inside closes them.
        format!("'{}'", name.replace('\'', r"'\''"))
    }
}

impl AccountsError {
    pub fn code(&self) -> &'static str {
        use AccountsError::*;
        match self {
            Unknown { .. } | UnknownId(_) => codes::ACCOUNT_UNKNOWN.as_str(),
            Missing { .. } | NoAnswer { .. } | Removed { .. } => codes::ACCOUNT_MISSING.as_str(),
            NotReady { .. } => codes::ACCOUNT_NOT_READY.as_str(),
            MainChanged { .. } | MainIsAccount { .. } => codes::ACCOUNT_MAIN_CHANGED.as_str(),
            NotWritable { .. } => codes::ACCOUNT_NOT_WRITABLE.as_str(),
            Unreadable { .. } => codes::ACCOUNT_LIST_UNREADABLE.as_str(),
            NotSaved(_) => codes::ACCOUNT_LIST_NOT_SAVED.as_str(),
            BadName { .. } => codes::ACCOUNT_BAD_NAME.as_str(),
            BadFolder { .. } => codes::ACCOUNT_BAD_FOLDER.as_str(),
            IsMain(_) => codes::ACCOUNT_IS_MAIN.as_str(),
        }
    }

    /// Commands name the provider: a name may exist under two of them.
    pub fn next_step(&self) -> String {
        use AccountsError::*;
        match self {
            Unknown { .. } | UnknownId(_) => "/account shows them".to_owned(),
            Missing {
                why: Gone::Unreadable(_),
                ..
            } => "check its permissions and its disk, then try again".to_owned(),
            Missing { backend, name, .. } => format!(
                "put it back, or run h7 account folder {backend} {} <new path>",
                shell_word(name)
            ),
            NoAnswer { .. } => "check the disk, then try again".to_owned(),
            Removed { backend, .. } => format!("type /account {backend} main to carry on"),
            NotReady { backend, name } => format!(
                "on the computer H7 runs on: h7 account login {backend} {}",
                shell_word(name)
            ),
            MainChanged { backend } => {
                format!("restart H7 from your usual shell, or accept it: h7 account main {backend}")
            }
            MainIsAccount { .. } => {
                "restart H7 from a shell that does not set this account's folder; if Main's \
                 usual folder is a link to it, take the link away"
                    .to_owned()
            }
            NotWritable { .. } => "free some space or fix its permissions".to_owned(),
            Unreadable { .. } => "fix the file, then try again".to_owned(),
            NotSaved(_) => {
                "check that H7_HOME is writable and its disk is not full, then try again".to_owned()
            }
            BadName { .. } => "choose another name of 1 to 32 characters".to_owned(),
            BadFolder { .. } => {
                "choose another folder, or leave --folder out and H7 makes one".to_owned()
            }
            IsMain(_) => "name one of the accounts you added".to_owned(),
        }
    }

    /// The message for a client that may not see where login folders are.
    pub fn without_paths(&self) -> String {
        match self {
            AccountsError::Missing { name, why, .. } => format!(
                "{name}'s folder {}. Nothing was sent, and no other account was used.",
                state(*why)
            ),
            AccountsError::NoAnswer { name, .. } => {
                format!("{name}'s folder does not answer. Nothing was sent.")
            }
            AccountsError::BadFolder { why, .. } => format!("H7 cannot use that folder: {why}"),
            other => other.to_string(),
        }
    }
}

impl Coded for AccountsError {
    fn code(&self) -> Code {
        Code::parse(AccountsError::code(self)).unwrap_or(INTERNAL)
    }

    fn next_step(&self) -> Option<String> {
        Some(AccountsError::next_step(self))
    }
}

/// Every code [`AccountsError`] returns.
pub const CODES: &[&str] = &[
    codes::ACCOUNT_BAD_FOLDER.as_str(),
    codes::ACCOUNT_BAD_NAME.as_str(),
    codes::ACCOUNT_IS_MAIN.as_str(),
    codes::ACCOUNT_MAIN_CHANGED.as_str(),
    codes::ACCOUNT_MISSING.as_str(),
    codes::ACCOUNT_NOT_READY.as_str(),
    codes::ACCOUNT_NOT_WRITABLE.as_str(),
    codes::ACCOUNT_UNKNOWN.as_str(),
    codes::ACCOUNT_LIST_NOT_SAVED.as_str(),
    codes::ACCOUNT_LIST_UNREADABLE.as_str(),
];
