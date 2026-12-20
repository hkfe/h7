//! Launch tokens: how the hub knows which thread an MCP connection serves
//! (spec §10.2).
//!
//! - Each launch of a backend gets a fresh token for one thread. The token
//!   reaches `h7-server mcp` in its environment, through the config file.
//! - A connection that shows the token and its thread is bound to that
//!   thread; the hub, not the plugin, then sets the thread of every call.
//! - A token is refused for any other thread, and for every thread once
//!   its launch has ended (its [`Grant`] is dropped).
//! - A binding belongs to its launch: once that launch ends it is dead
//!   ([`Binding::is_live`]), even if the same thread launches again.
//! - Only a hash of each token is kept, so a lookup never compares the
//!   secret itself.

use std::collections::HashMap;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use sha2::{Digest, Sha256};

type Hash = [u8; 32];

/// One running launch: its thread, and whether it still runs.
#[derive(Debug)]
struct Launch {
    thread: String,
    live: Arc<AtomicBool>,
}

type Launches = Arc<Mutex<HashMap<Hash, Launch>>>;

/// The tokens of every running launch.
#[derive(Debug, Clone, Default)]
pub struct Tokens {
    launches: Launches,
}

/// One launch's token. Dropping it revokes the token and ends every
/// binding made with it. Its `Debug` hides the token.
pub struct Grant {
    token: String,
    live: Arc<AtomicBool>,
    launches: Launches,
}

/// A connection bound to one thread, for one launch.
#[derive(Debug, Clone)]
pub struct Binding {
    thread: String,
    live: Arc<AtomicBool>,
}

/// Two bindings are equal when they are for the same launch.
impl PartialEq for Binding {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.live, &other.live)
    }
}

impl Eq for Binding {}

/// Why a connection was refused. The client is told only that it was.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    /// Not a token of any running launch.
    Unknown,
    /// A token of a launch for another thread.
    OtherThread,
}

impl Tokens {
    pub fn new() -> Self {
        Self::default()
    }

    /// A fresh token for one launch on `thread`.
    pub fn issue(&self, thread: &str) -> io::Result<Grant> {
        // 32 random bytes, as 64 hex characters.
        let token = h7_protocol::transport::nonce()? + &h7_protocol::transport::nonce()?;
        let live = Arc::new(AtomicBool::new(true));
        lock(&self.launches).insert(
            hash(&token),
            Launch {
                thread: thread.to_owned(),
                live: Arc::clone(&live),
            },
        );
        Ok(Grant {
            token,
            live,
            launches: Arc::clone(&self.launches),
        })
    }

    /// Binds a connection that says it serves `thread` and shows `token`.
    pub fn bind(&self, token: &str, thread: &str) -> Result<Binding, Refused> {
        match lock(&self.launches).get(&hash(token)) {
            None => Err(Refused::Unknown),
            Some(launch) if launch.thread != thread => Err(Refused::OtherThread),
            Some(launch) => Ok(Binding {
                thread: launch.thread.clone(),
                live: Arc::clone(&launch.live),
            }),
        }
    }
}

impl Grant {
    /// The secret, for the launch's environment only.
    pub fn token(&self) -> &str {
        &self.token
    }
}

impl std::fmt::Debug for Grant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Grant { .. }")
    }
}

impl Drop for Grant {
    fn drop(&mut self) {
        self.live.store(false, Ordering::SeqCst);
        lock(&self.launches).remove(&hash(&self.token));
    }
}

impl Binding {
    /// The thread every call on this connection runs for.
    pub fn thread(&self) -> &str {
        &self.thread
    }

    /// Whether its launch still runs. The hub refuses calls on a dead
    /// binding: a token is good for one launch only.
    pub fn is_live(&self) -> bool {
        self.live.load(Ordering::SeqCst)
    }
}

fn hash(token: &str) -> Hash {
    Sha256::digest(token.as_bytes()).into()
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_token_for_thread_a_is_refused_for_b() {
        let tokens = Tokens::new();
        let a = tokens.issue("A").unwrap();
        let _b = tokens.issue("B").unwrap();
        assert_eq!(tokens.bind(a.token(), "B"), Err(Refused::OtherThread));
        assert_eq!(tokens.bind(a.token(), "A").unwrap().thread(), "A");
    }

    #[test]
    fn a_token_ends_with_its_launch() {
        let tokens = Tokens::new();
        let grant = tokens.issue("A").unwrap();
        let token = grant.token().to_owned();
        assert!(tokens.bind(&token, "A").is_ok());
        drop(grant);
        assert_eq!(tokens.bind(&token, "A"), Err(Refused::Unknown));
        // A new launch of the same thread gets a new token.
        let again = tokens.issue("A").unwrap();
        assert_ne!(again.token(), token);
        assert_eq!(tokens.bind(&token, "A"), Err(Refused::Unknown));
    }

    #[test]
    fn a_binding_dies_with_its_launch_and_a_relaunch_does_not_revive_it() {
        let tokens = Tokens::new();
        let first = tokens.issue("A").unwrap();
        let old = tokens.bind(first.token(), "A").unwrap();
        assert!(old.is_live());
        drop(first);
        assert!(!old.is_live());
        // The next launch of the same thread.
        let second = tokens.issue("A").unwrap();
        let new = tokens.bind(second.token(), "A").unwrap();
        assert!(new.is_live());
        assert!(!old.is_live());
        assert_ne!(old, new);
        assert_eq!(new, tokens.bind(second.token(), "A").unwrap());
        drop(second);
        assert!(!new.is_live());
    }

    #[test]
    fn a_made_up_token_is_refused() {
        let tokens = Tokens::new();
        let grant = tokens.issue("A").unwrap();
        let upper = grant.token().to_uppercase();
        for bad in ["", "A", &grant.token()[..63], upper.as_str()] {
            assert_eq!(tokens.bind(bad, "A"), Err(Refused::Unknown), "{bad:?}");
        }
    }

    #[test]
    fn tokens_are_64_hex_characters_and_never_repeat() {
        let tokens = Tokens::new();
        let grants: Vec<Grant> = (0..32).map(|_| tokens.issue("A").unwrap()).collect();
        let mut seen = std::collections::HashSet::new();
        for grant in &grants {
            assert_eq!(grant.token().len(), 64);
            assert!(grant.token().bytes().all(|b| b.is_ascii_hexdigit()));
            assert!(seen.insert(grant.token().to_owned()));
        }
    }

    #[test]
    fn the_debug_form_of_the_tokens_never_shows_a_secret() {
        let tokens = Tokens::new();
        let grant = tokens.issue("A").unwrap();
        assert!(!format!("{tokens:?}").contains(grant.token()));
        assert!(!format!("{grant:?}").contains(grant.token()));
    }
}
