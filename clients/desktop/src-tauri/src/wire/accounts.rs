//! `thread.use_account`: a chat goes on with another account. Only the user
//! does that, so each move waits for their yes in a system dialog. The page
//! names an account by its id; what the dialog calls it is from the server's
//! own list (`accounts.list`), which the core reads on its way to the page.

use std::collections::HashMap;
use std::fmt::Write as _;

use crate::dialogs::Question;
use crate::quote::{inline, quoted};
use crate::wire::gate::Verdict;
use crate::wire::lasting::provider_name;
use crate::wire::pb::{self, Value};

/// How much a dialog shows of a name, and of a sentence of the server's.
const NAME: usize = 60;
const SAID: usize = 400;

#[derive(Debug)]
struct Account {
    provider: String,
    name: String,
    removed: bool,
}

/// The accounts the server listed last, by id.
#[derive(Debug, Default)]
pub struct Accounts(HashMap<String, Account>);

impl Accounts {
    /// A `Reply` of the accounts service: ok = 1, a `ListReply` (accounts = 1,
    /// each id = 1, backend = 2, name = 3, removed = 7). A failed one changes
    /// nothing.
    pub fn hear(&mut self, payload: &[u8]) {
        let Ok(list) = pb::bytes_at(payload, 1).and_then(pb::fields) else {
            return;
        };
        let read: HashMap<_, _> = (list.into_iter())
            .filter_map(|(field, value)| match (field, value) {
                (1, Value::Bytes(one)) => account(one).ok(),
                _ => None,
            })
            .collect();
        // A `check` lists one provider: the others stay as they were.
        (self.0).retain(|_, old| !read.values().any(|new| new.provider == old.provider));
        self.0.extend(read);
    }

    /// The account `id` in the words of a dialog for a move to `provider`.
    fn named(&self, id: &str, provider: &str) -> String {
        let Some(account) = self.0.get(id) else {
            return "an account that is no longer listed".into();
        };
        let mut name = inline(&account.name, NAME);
        if account.removed {
            name.push_str(" (removed)");
        }
        match account.provider == provider {
            true => name,
            false => format!("{} ({name})", provider_name(&account.provider)),
        }
    }

    /// The question before `thread`, on the login `from`, goes on as `args`
    /// says: account = 1, model = 2, accepted = 3, fresh = 4.
    pub fn check(&self, args: &[u8], thread: &str, from: &str, named: &str) -> Verdict {
        match self.asked(args, thread, from, named) {
            Ok(question) => Verdict::Confirm(question),
            Err(why) => Verdict::Refuse(why),
        }
    }

    fn asked(
        &self,
        args: &[u8],
        thread: &str,
        from: &str,
        named: &str,
    ) -> Result<Question, String> {
        let bad = |pb::Bad(why)| format!("an unreadable account: {why}");
        let to = pb::text_at(args, 1).map_err(bad)?;
        let mut accepted = Vec::new();
        for (field, value) in pb::fields(args).map_err(bad)? {
            match (field, value) {
                (1, _) => {}
                (3, Value::Bytes(one)) => {
                    accepted.push(std::str::from_utf8(one).map_err(|_| "an unreadable account")?);
                }
                _ => return Err("the app only moves a chat, as it is".into()),
            }
        }
        let account = (self.0.get(to).filter(|a| !a.removed))
            .ok_or("the server lists no such account: open the list again")?;
        let provider = provider_name(&account.provider);
        let name = inline(&account.name, NAME);
        // An id has no space; what is said of a settings file is a sentence.
        let (settings, texts): (Vec<&str>, Vec<&str>) =
            accepted.iter().partition(|one| one.contains(' '));
        let mut text = format!("{named}\n\n");
        if texts.is_empty() {
            let _ = write!(
                text,
                "From the next message on, this chat runs on your {provider} account {name}. \
                 That account gets what it does not have of the conversation yet. \
                 A message that waits in this chat goes there as soon as it moves. \
                 You can move back at any time."
            );
        } else {
            let from: Vec<String> = (texts.iter())
                .map(|id| self.named(id, &account.provider))
                .collect();
            let _ = write!(
                text,
                "The next message also sends this conversation, including commands and file \
                 contents, from {} to {name} ({provider}). A message that waits in this chat \
                 goes there as soon as it moves. If {name} belongs to an \
                 organization, its admins may be able to read it. Your yes counts for this \
                 direction in all your chats.",
                from.join(" and ")
            );
        }
        // In words the page passed on: they never pass for the dialog's own.
        if !settings.is_empty() {
            text.push_str("\n\nWhat h7 found in this chat's settings:");
        }
        for one in settings {
            let _ = write!(text, "\n{}", quoted(one, SAID).text);
        }
        let (title, yes) = match (from == to, accepted.is_empty()) {
            (true, _) => (format!("Go on with {name} in this chat?"), "Go on"),
            (false, true) => (format!("Move this chat to {name}?"), "Move"),
            (false, false) => (
                format!("Send this conversation to {name}?"),
                "Send and move",
            ),
        };
        Ok(Question {
            title,
            text,
            yes: yes.into(),
            about: format!("account {thread} {from} {to} {}", accepted.join("\n")),
        })
    }
}

fn account(one: &[u8]) -> Result<(String, Account), pb::Bad> {
    let account = Account {
        provider: pb::text_at(one, 2)?.to_owned(),
        name: pb::text_at(one, 3)?.to_owned(),
        removed: pb::uint_at(one, 7)? != 0,
    };
    Ok((pb::text_at(one, 1)?.to_owned(), account))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::wire::pb::put_bytes;

    pub const WORK: &str = "claude.k7fm2q9x";
    const THREAD: &str = "h7://ann/box/thread/7";

    /// The payload of the reply that lists `accounts`: id, provider, name, removed.
    pub fn listed(accounts: &[(&str, &str, &str, bool)]) -> Vec<u8> {
        let mut list = Vec::new();
        for (id, provider, name, removed) in accounts {
            let mut one = Vec::new();
            put_bytes(&mut one, 1, id.as_bytes());
            put_bytes(&mut one, 2, provider.as_bytes());
            put_bytes(&mut one, 3, name.as_bytes());
            if *removed {
                one.extend([7 << 3, 1]);
            }
            put_bytes(&mut list, 1, &one);
        }
        let mut reply = Vec::new();
        put_bytes(&mut reply, 1, &list);
        reply
    }

    pub fn accounts() -> Accounts {
        let mut all = Accounts::default();
        all.hear(&listed(&[
            ("claude", "claude", "Main", false),
            (WORK, "claude", "Work", false),
            ("claude.old0old0", "claude", "Uni", true),
            ("codex", "codex", "Main", false),
        ]));
        all
    }

    pub fn args(account: &str, accepted: &[&str]) -> Vec<u8> {
        let mut out = Vec::new();
        put_bytes(&mut out, 1, account.as_bytes());
        for one in accepted {
            put_bytes(&mut out, 3, one.as_bytes());
        }
        out
    }

    fn asked(from: &str, to: &str, accepted: &[&str]) -> Question {
        match accounts().check(&args(to, accepted), THREAD, from, "│ Fix it") {
            Verdict::Confirm(question) => question,
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn every_move_is_asked_about_by_the_name_the_server_gave() {
        let q = asked("claude", WORK, &[]);
        assert_eq!(q.title, "Move this chat to Work?");
        assert!(q.text.contains("│ Fix it") && q.text.contains("Claude Code account Work"));
        assert!(!q.text.contains(WORK), "an id is never shown");
        // Also back, and to the one it is on.
        assert!(asked(WORK, "claude", &[]).title.contains("Main"));
        assert!(
            asked(WORK, WORK, &["claude"])
                .title
                .starts_with("Go on with")
        );
    }

    #[test]
    fn what_goes_along_is_named_before_the_yes() {
        let q = asked("claude", WORK, &["claude", "claude.old0old0", "codex"]);
        assert!(
            q.text
                .contains("from Main and Uni (removed) and Codex (Main) to Work"),
            "{}",
            q.text
        );
        let paid = "A key in .claude/settings.json pays for this.";
        let q = asked("claude", WORK, &[paid]);
        assert!(q.text.contains(&format!("│ {paid}")), "{}", q.text);
        assert!(
            !q.text.contains("also sends"),
            "only the settings are asked"
        );
        // A yes to less is no yes to more.
        assert_ne!(asked("claude", WORK, &[]).about, q.about);
    }

    #[test]
    fn what_the_server_does_not_list_is_refused() {
        let refused = |args: &[u8]| {
            let said = accounts().check(args, THREAD, "claude", "");
            matches!(said, Verdict::Refuse(_))
        };
        assert!(refused(&args("claude.nobody00", &[])));
        assert!(refused(&args("claude.old0old0", &[])), "a removed one");
        assert!(refused(&[]));
        // A new chat or another model comes with no words for it here.
        let mut fresh = args(WORK, &[]);
        fresh.extend([4 << 3, 1]);
        assert!(refused(&fresh));
        let mut none = Accounts::default();
        none.hear(&pb::reply_error("h7/x", "no"));
        let said = none.check(&args(WORK, &[]), THREAD, "claude", "");
        assert!(matches!(said, Verdict::Refuse(_)));
    }

    #[test]
    fn a_list_of_one_provider_keeps_the_others() {
        let mut all = accounts();
        all.hear(&listed(&[
            ("claude", "claude", "Main", false),
            (WORK, "claude", "Office", false),
        ]));
        let args = args(WORK, &["codex", "claude.old0old0"]);
        let Verdict::Confirm(q) = all.check(&args, THREAD, "claude", "") else {
            panic!("a question")
        };
        assert!(q.title.contains("Office"), "{}", q.title);
        assert!(
            q.text
                .contains("from Codex (Main) and an account that is no longer listed"),
            "{}",
            q.text
        );
    }

    #[test]
    fn a_failed_answer_keeps_the_list() {
        let mut all = accounts();
        all.hear(&pb::reply_error("h7/x", "no"));
        let said = all.check(&args(WORK, &[]), THREAD, "claude", "");
        assert!(matches!(said, Verdict::Confirm(_)));
    }
}
