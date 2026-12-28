//! Asking the person before an install (spec 9.3: the server never blocks
//! on a client, so asking is a Prompt node any client answers, first answer
//! wins, with a timeout; Task 16 implements [`Consent`] over the prompt
//! desk).

use std::future::Future;
use std::pin::Pin;

use semver::Version;

/// A boxed future that may cross threads.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

/// The prompt's answers, in the order a client shows them.
pub const CHOICES: [&str; 2] = ["install", "cancel"];

/// What one install asks about: the plugin asked for, and what comes
/// with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ask {
    pub name: String,
    pub version: Version,
    pub tier: String,
    /// The tools its grant would hold, over every build installed.
    pub tools: Vec<String>,
    /// The dependencies installed with it, as `name version (tier)`.
    pub dependencies: Vec<String>,
    /// The plugins of this install that would change files in the
    /// person's workspaces (G6); every plugin reads them. Saying install
    /// lets them, and the lock records it until the person takes it back.
    pub writes: Vec<String>,
    /// The plugins of this install that would run the programs they
    /// declare on the person's machine (`consent:exec`).
    pub runs: Vec<String>,
    /// The plugins of this install that would fetch from git remotes and
    /// add worktrees (`consent:git`).
    pub git_remotes: Vec<String>,
}

impl Ask {
    /// The prompt's text.
    pub fn question(&self) -> String {
        let mut q = format!("Install {} {} ({})?", self.name, self.version, self.tier);
        if self.tools.is_empty() {
            q.push_str(" It uses no services.");
        } else {
            q.push_str(&format!(" It may use: {}.", self.tools.join(", ")));
        }
        if !self.dependencies.is_empty() {
            q.push_str(&format!(
                " It also installs: {}.",
                self.dependencies.join(", ")
            ));
        }
        self.say(&mut q, &self.writes, "change files in your workspaces");
        self.say(&mut q, &self.runs, "run commands on your machine");
        self.say(
            &mut q,
            &self.git_remotes,
            "fetch from git remotes and add worktrees",
        );
        q
    }

    /// "It may <what>." when only the plugin asked for does, else "These
    /// may <what>: a, b."
    fn say(&self, q: &mut String, who: &[String], what: &str) {
        match who {
            [] => {}
            [one] if *one == self.name => q.push_str(&format!(" It may {what}.")),
            many => q.push_str(&format!(" These may {what}: {}.", many.join(", "))),
        }
    }
}

/// Who answers an [`Ask`].
pub trait Consent: Send + Sync {
    /// `true` to install; `false` when declined or not answered in time.
    fn ask<'a>(&'a self, ask: Ask) -> BoxFuture<'a, bool>;
}
