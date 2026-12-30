//! A question of `h7 account` to the running server: can it read this login
//! too? A keychain can be open for a terminal and closed for a server that
//! was started over ssh. The command has no connection of its own, so both
//! are files in the home. They hold an account's id and one word.

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::Path;

use h7_store::atomic;

use crate::AccountsFile;

const ASKED: &str = "accounts-login.ask";
const ANSWER: &str = "accounts-login.answer";

/// Far more than an id and a word.
const MAX_BYTES: u64 = 200;

impl AccountsFile {
    /// Asks the server of this home about the login `id`.
    pub fn ask_server(&self, id: &str) -> io::Result<()> {
        // What nobody waited for.
        take(&self.home().join(ANSWER));
        atomic::write(&self.home().join(ASKED), id.as_bytes())
    }

    /// For the server: the login a command asks about, once.
    pub fn asked(&self) -> Option<String> {
        take(&self.home().join(ASKED))
    }

    /// The server's answer: `word` is the login's state.
    pub fn answer(&self, id: &str, word: &str) -> io::Result<()> {
        atomic::write(&self.home().join(ANSWER), format!("{id} {word}").as_bytes())
    }

    /// The state the server told of the login `id`, if it did by now.
    pub fn answered(&self, id: &str) -> Option<String> {
        let text = take(&self.home().join(ANSWER))?;
        let (of, word) = text.split_once(' ')?;
        (of == id).then(|| word.to_owned())
    }

    /// The question is not asked any more.
    pub fn stop_asking(&self) {
        take(&self.home().join(ASKED));
        take(&self.home().join(ANSWER));
    }
}

/// Reads a file and removes it.
fn take(path: &Path) -> Option<String> {
    if !fs::symlink_metadata(path).ok()?.is_file() {
        return None;
    }
    let mut text = String::new();
    let read = File::open(path).and_then(|f| f.take(MAX_BYTES).read_to_string(&mut text));
    fs::remove_file(path).ok()?;
    read.ok().map(|_| text)
}
