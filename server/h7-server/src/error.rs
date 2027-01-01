//! The binary's own errors: each is coded (spec 10.2) and registered in
//! `h7_errors::BUILTIN`; errors of the crates it wires keep their codes.

use std::path::PathBuf;

use h7_errors::{Code, Coded, H7Error};

/// The binary's codes, each also in `h7_errors::BUILTIN`.
pub mod codes {
    use h7_errors::Code;
    pub const SERVER_USAGE: Code = h7_errors::codes::SERVER_USAGE;
    pub const SERVER_START: Code = h7_errors::codes::SERVER_START;
    pub const SERVER_OLD_HOME: Code = h7_errors::codes::SERVER_OLD_HOME;
    pub const PAIR_INVALID: Code = h7_errors::codes::PAIR_INVALID;
    pub const SERVER_UNENCODABLE: Code = h7_errors::codes::SERVER_UNENCODABLE;
    pub const BUG_REPORT: Code = h7_errors::codes::BUG_REPORT;
}

#[derive(Debug, thiserror::Error)]
pub enum ServerError {
    #[error("{0}")]
    Usage(String),
    #[error("{} holds H7 0.5 data that could not be moved into {}", home.display(), backup.display())]
    OldHome {
        home: PathBuf,
        backup: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("{0}")]
    Pair(String),
    #[error("{what} did not start")]
    Start {
        what: &'static str,
        #[source]
        source: Box<dyn std::error::Error + Send + Sync>,
    },
    #[error("an actor sent a client a value the server cannot encode")]
    Unencodable,
    /// `h7 bug` could not write or file its report.
    #[error(transparent)]
    Bug(#[from] crate::bug::BugError),
    /// `h7 account`: accounts.toml, a login folder or a name.
    #[error(transparent)]
    Account(#[from] h7_accounts::AccountsError),
    /// The command did not do what was asked and has said so in full:
    /// only the exit code is left.
    #[error("the command did not finish")]
    Said,
    #[error(transparent)]
    Coded(#[from] H7Error),
    #[error(transparent)]
    Plugin(#[from] crate::plugin_cmd::PluginCmdError),
}

impl ServerError {
    pub fn start(
        what: &'static str,
        source: impl std::error::Error + Send + Sync + 'static,
    ) -> ServerError {
        ServerError::Start {
            what,
            source: Box::new(source),
        }
    }
}

impl Coded for ServerError {
    fn code(&self) -> Code {
        match self {
            ServerError::Usage(_) => codes::SERVER_USAGE,
            ServerError::OldHome { .. } => codes::SERVER_OLD_HOME,
            ServerError::Pair(_) => codes::PAIR_INVALID,
            ServerError::Start { .. } => codes::SERVER_START,
            ServerError::Unencodable => codes::SERVER_UNENCODABLE,
            ServerError::Bug(_) => codes::BUG_REPORT,
            ServerError::Account(e) => Coded::code(e),
            ServerError::Said => codes::SERVER_USAGE,
            ServerError::Coded(e) => e.code(),
            ServerError::Plugin(e) => e.code(),
        }
    }

    fn next_step(&self) -> Option<String> {
        match self {
            ServerError::Usage(_) => Some("run h7-server --help for the commands".into()),
            ServerError::OldHome { backup, .. } => Some(format!(
                "stop any H7 0.5 server (h7 stop), then start again; what was moved is in {}, nothing was deleted",
                backup.display()
            )),
            ServerError::Pair(_) => Some(
                "h7-server pair <name> <64-hex key> [--tools a,b|*] [--isolation I1]".into(),
            ),
            ServerError::Start { .. } => Some(
                "read the cause; server.log in the home's logs folder has the details".into(),
            ),
            ServerError::Unencodable => Some(
                "it was logged in server.log; /log h7/server_unencodable shows it, attach those lines to a bug report"
                    .into(),
            ),
            ServerError::Bug(_) => {
                Some("nothing was sent; fix the cause and run h7 bug again".into())
            }
            // Its own next step is for a chat.
            ServerError::Account(h7_accounts::AccountsError::Unknown { .. }) => {
                Some("h7 account list shows them".into())
            }
            ServerError::Account(e) => Some(e.next_step()),
            ServerError::Said => None,
            ServerError::Coded(e) => e.next_step().map(str::to_string),
            ServerError::Plugin(e) => e.next_step(),
        }
    }
}
