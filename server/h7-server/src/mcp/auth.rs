//! Who may use the MCP endpoint (plugin API v3 14.1, 19.9): each backend
//! session gets its own bearer token, bound to one thread and to how much
//! of the session's tool calls H7's gate sees already.
//!
//! - A token is 32 random bytes, in hex. Only its blake3 hash is kept, so
//!   a lookup never compares the secret itself.
//! - A session's URL names its thread by [`thread_key`]. A token used on
//!   another thread's URL is refused, so one session never reaches
//!   another thread's tools or gate.
//! - Closing a session, or its thread, ends its tokens at once.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use h7_backend_contract::Reach;
use h7_kernel::Address;

use super::McpError;

/// What one token lets its holder do.
#[derive(Debug, Clone, PartialEq)]
pub struct Grant {
    /// The thread whose tool calls the session makes.
    pub thread: Address,
    /// The backend's `tool_check` coverage: `all` means its own request
    /// already reached the gate, so the endpoint does not gate again.
    pub reach: Reach,
}

/// Why a request is refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// No `Authorization: Bearer` header.
    NoToken,
    /// A token no open session holds.
    BadToken,
    /// A good token, on another thread's URL.
    OtherThread,
}

/// The open sessions, by the hash of their token.
#[derive(Default)]
pub struct Sessions {
    held: Mutex<HashMap<[u8; 32], Grant>>,
}

impl Sessions {
    fn lock(&self) -> MutexGuard<'_, HashMap<[u8; 32], Grant>> {
        self.held.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A new token for a session of `thread` on a backend with `reach`.
    pub fn open(&self, thread: &Address, reach: Reach) -> Result<String, McpError> {
        let mut bytes = [0u8; 32];
        getrandom::fill(&mut bytes).map_err(|_| McpError::Entropy)?;
        let token = hex::encode(bytes);
        let grant = Grant {
            thread: thread.clone(),
            reach,
        };
        self.lock().insert(digest(&token), grant);
        Ok(token)
    }

    /// Ends `token`'s session. False when no session held it.
    pub fn close(&self, token: &str) -> bool {
        self.lock().remove(&digest(token)).is_some()
    }

    /// Ends every session of `thread`.
    pub fn close_thread(&self, thread: &Address) {
        self.lock().retain(|_, g| g.thread != *thread);
    }

    /// Ends every session.
    pub fn clear(&self) {
        self.lock().clear();
    }

    /// The grant of the request with the `Authorization` header
    /// `authorization`, on the URL of the thread with key `key`.
    pub fn check(&self, authorization: Option<&str>, key: &str) -> Result<Grant, Refused> {
        let token = authorization.and_then(bearer).ok_or(Refused::NoToken)?;
        let grant = (self.lock().get(&digest(token)).cloned()).ok_or(Refused::BadToken)?;
        if thread_key(&grant.thread) != key {
            return Err(Refused::OtherThread);
        }
        Ok(grant)
    }
}

/// The token of a `Bearer <token>` header value.
fn bearer(value: &str) -> Option<&str> {
    let (scheme, token) = value.trim().split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

fn digest(token: &str) -> [u8; 32] {
    *blake3::hash(token.as_bytes()).as_bytes()
}

/// How a session's URL names `thread`: 16 hex characters of the hash of
/// its address, so the URL shows no folder or name.
pub fn thread_key(thread: &Address) -> String {
    let hash = blake3::hash(thread.to_string().as_bytes());
    hex::encode(&hash.as_bytes()[..8])
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn thread(id: &str) -> Address {
        format!("h7://you/laptop/thread/{id}").parse().unwrap()
    }

    #[test]
    fn a_token_is_good_only_for_its_own_thread_and_until_closed() {
        let sessions = Sessions::default();
        let (one, two) = (thread("1"), thread("2"));
        let token = sessions.open(&one, Reach::Asked).unwrap();
        let header = format!("Bearer {token}");
        let got = sessions
            .check(Some(header.as_str()), &thread_key(&one))
            .unwrap();
        assert_eq!((got.thread, got.reach), (one.clone(), Reach::Asked));
        assert_eq!(
            sessions.check(Some(header.as_str()), &thread_key(&two)),
            Err(Refused::OtherThread)
        );
        let key = thread_key(&one);
        for bad in [
            None,
            Some("Bearer"),
            Some("Basic abc"),
            Some(token.as_str()),
        ] {
            assert_eq!(sessions.check(bad, &key), Err(Refused::NoToken), "{bad:?}");
        }
        assert_eq!(
            sessions.check(Some("Bearer 00"), &key),
            Err(Refused::BadToken)
        );
        assert!(sessions.close(&token));
        assert_eq!(
            sessions.check(Some(header.as_str()), &key),
            Err(Refused::BadToken)
        );
    }

    #[test]
    fn closing_a_thread_ends_its_sessions_only() {
        let sessions = Sessions::default();
        let (one, two) = (thread("1"), thread("2"));
        let a = sessions.open(&one, Reach::All).unwrap();
        let b = sessions.open(&two, Reach::All).unwrap();
        assert_ne!(a, b);
        sessions.close_thread(&one);
        let check = |t: &str, at: &Address| {
            sessions.check(Some(format!("Bearer {t}").as_str()), &thread_key(at))
        };
        assert_eq!(check(&a, &one), Err(Refused::BadToken));
        assert!(check(&b, &two).is_ok());
    }
}
