//! Several logins ("accounts") of one provider: the list in
//! `<H7_HOME>/accounts.toml`, the login folders with their markers, the
//! recorded folder of each provider's main login, and the rule that says
//! which account may be handed the text of which other.
//!
//! - An added account is `<backend>.<8 letters and digits>` ([`AccountId`]).
//!   The main login is the backend's own id and has no entry.
//! - [`AccountsFile`] reads and changes the file. Every change holds a file
//!   lock and replaces the file whole. A file H7 cannot read is an error,
//!   never an empty list, and is never overwritten.
//! - [`Accounts`] is one reading of it. [`Accounts::usable`] says whether a
//!   process may start on an account; there is no fallback to another one.
//!
//! - [`Shield`] keeps the login folders and files out of an agent's reach,
//!   and folders, ids and names out of the log and of bug reports.
//!
//! H7 stores no token, email or organisation, opens no login file, and
//! never deletes a login folder that was ever in use. Nothing here picks or
//! proposes an account: only the user moves a thread.
//!
//! Everything that touches a folder blocks, and a dead network disk may
//! block it for long: call it off the async runtime, with a time limit.

mod accounts;
mod ask;
mod error;
mod file;
mod folder;
mod id;
mod name;
mod shield;

pub use accounts::{Account, Accounts, Agreed, PaidBy};
pub use error::{AccountsError, CODES, Gone, shell_word};
pub use file::{AccountsFile, FILE, LOCK, NewAccount};
pub use folder::{Around, FOLDERS, MARKER};
pub use id::{AccountId, backend_of, is_main};
pub use name::{MAIN, MAX_NAME, RESERVED, check_name, name_key};
pub use shield::{ACCOUNT_GONE, EMAIL_GONE, FOLDER_GONE, Provider, Reach, Shield};
