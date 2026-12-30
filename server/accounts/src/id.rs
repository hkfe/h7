//! Account ids: `<backend>.<8 random letters and digits>`. A `.` is legal
//! in an address but not in a backend's id, so an account never clashes
//! with a backend. The id holds no part of the name: it reaches the log and
//! paired devices.

use std::fmt;
use std::io;

use serde::{Deserialize, Serialize};

const RANDOM: usize = 8;
const ALPHABET: &[u8; 36] = b"abcdefghijklmnopqrstuvwxyz0123456789";

/// The id of an added account. Never the id of a main login.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub struct AccountId(String);

/// The text is not `<backend>.<8 letters and digits>`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error("an account id is <backend>.<8 lowercase letters and digits>")]
pub struct BadId;

impl AccountId {
    pub fn parse(text: &str) -> Option<AccountId> {
        let (backend, random) = text.split_once('.')?;
        let ok = is_backend(backend)
            && random.len() == RANDOM
            && random.bytes().all(|b| ALPHABET.contains(&b));
        ok.then(|| AccountId(text.to_owned()))
    }

    /// A new id for `backend`, which must be a backend's id.
    pub(crate) fn random(backend: &str) -> io::Result<AccountId> {
        let mut id = format!("{backend}.");
        let full = id.len() + RANDOM;
        while id.len() < full {
            let mut bytes = [0u8; RANDOM];
            getrandom::fill(&mut bytes).map_err(|e| match e.raw_os_error() {
                Some(code) => io::Error::from_raw_os_error(code),
                None => io::ErrorKind::Other.into(),
            })?;
            for b in bytes {
                // 252 is 7 * 36: larger bytes would favour some letters.
                if b < 252 && id.len() < full {
                    id.push(char::from(ALPHABET[usize::from(b) % ALPHABET.len()]));
                }
            }
        }
        Ok(AccountId(id))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    pub fn backend(&self) -> &str {
        self.0.split('.').next().unwrap_or_default()
    }
}

impl TryFrom<String> for AccountId {
    type Error = BadId;

    fn try_from(text: String) -> Result<AccountId, BadId> {
        AccountId::parse(&text).ok_or(BadId)
    }
}

impl From<AccountId> for String {
    fn from(id: AccountId) -> String {
        id.0
    }
}

impl fmt::Display for AccountId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

/// A backend's id, as its manifest allows it: lowercase letters, digits and
/// dashes.
pub(crate) fn is_backend(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// Whether `id` is a main login (a backend's own id).
pub fn is_main(id: &str) -> bool {
    is_backend(id)
}

/// The backend of a main login or an account; `None` when `id` is neither.
pub fn backend_of(id: &str) -> Option<&str> {
    if is_main(id) {
        return Some(id);
    }
    AccountId::parse(id)?;
    id.split('.').next()
}
