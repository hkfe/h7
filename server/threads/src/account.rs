//! Which login a thread's text may go to. Only the user moves a thread to
//! another account (`thread.use_account`), and a login gets text that was
//! said on another one only once the user agreed to that direction. Nothing
//! here picks an account because another one is at its limit or cannot be
//! used.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_accounts::{AccountsError, is_main};
use h7_backend_contract::BackendManifest;
use h7_backend_runtime::login::SignedIn;
use h7_kernel::{ActorFault, Body, Ctx, Letter};
use h7_services_api::errors::ThreadError as SvcError;
use h7_services_api::{pb, rt};
use prost::Message;

use crate::ThreadError;
use crate::actor::ThreadActor;
use crate::calls::{failed, ok};
use crate::children::Place;
use crate::codes;
use crate::logins::Logins;
use crate::moves::{Move, Moved, Refused};
use crate::payers::Payer;

/// The provider of a login.
pub(crate) fn provider(id: &str) -> &str {
    id.split_once('.').map_or(id, |(provider, _)| provider)
}

/// The login `id`, called `name`, as the words of an `/account` command.
pub(crate) fn words(id: &str, name: &str) -> String {
    match is_main(id) {
        true => format!("{id} main"),
        false => format!("{} {}", provider(id), h7_accounts::shell_word(name)),
    }
}

/// The refusal for text that would go to the login `name` without the user's
/// word; `words` name it in a command, and `asked` is as [`Questions::list`]
/// has it.
fn needs_ok(name: &str, words: &str, asked: &[String]) -> ThreadError {
    let settings: Vec<&str> = asked
        .iter()
        .map(String::as_str)
        .filter(|q| q.contains(' '))
        .collect();
    let why = match settings.len() == asked.len() {
        true => settings.join(" "),
        false => {
            format!("This would send the conversation to {name}, and you have not agreed to that.")
        }
    };
    ThreadError::NeedsOk {
        why,
        how: format!("type /account {words}"),
    }
}

/// The two rules of a message (`ThreadActor::may_send`), for a call that is
/// none but sends text of a thread too.
impl Logins {
    /// Text of `seen` may go to `id`.
    pub async fn agreed(
        self: &Arc<Self>,
        seen: &BTreeSet<String>,
        id: &str,
    ) -> Result<(), ThreadError> {
        let asked = self.needs_ok(seen, id).await;
        self.only_if_nothing(id, asked.map_err(refused)?)
    }

    /// No settings that `id` gets in `cwd` make somebody else pay.
    pub async fn pays_itself(
        self: &Arc<Self>,
        manifest: &BackendManifest,
        id: &str,
        cwd: &Path,
    ) -> Result<(), ThreadError> {
        let payers = self.payers(manifest, id, cwd).await.map_err(refused)?;
        let payers = payers.ok_or_else(|| {
            refused(AccountsError::NoAnswer {
                name: self.name_of(id),
                folder: cwd.to_owned(),
            })
        })?;
        self.only_if_nothing(id, payers.into_iter().map(|p| p.text).collect())
    }

    fn only_if_nothing(&self, id: &str, asked: Vec<String>) -> Result<(), ThreadError> {
        if asked.is_empty() {
            return Ok(());
        }
        let name = self.name_of(id);
        Err(needs_ok(&name, &words(id, &name), &asked))
    }
}

fn refused(why: AccountsError) -> ThreadError {
    ThreadError::login(&crate::host::host_addr(), why)
}

/// What the user must be asked before a login gets text.
#[derive(Default)]
struct Questions {
    /// Logins whose text would go there without an agreement.
    from: Vec<String>,
    /// Settings that can make somebody else pay.
    payers: Vec<Payer>,
}

impl Questions {
    /// As `use_account` lists them.
    fn list(&self) -> Vec<String> {
        let payers = self.payers.iter().map(|p| p.text.clone());
        self.from.iter().cloned().chain(payers).collect()
    }
}

impl ThreadActor {
    fn login_error(&self, why: AccountsError) -> ThreadError {
        ThreadError::login(&self.me, why)
    }

    /// What people call the login `id`, without its provider.
    pub(crate) fn login_name(&self, id: &str) -> String {
        match self.deps.host.logins() {
            Some(logins) => logins.name_of(id),
            None => "Main".to_owned(),
        }
    }

    /// The login `id` as the words of an `/account` command.
    pub(crate) fn login_words(&self, id: &str) -> String {
        words(id, &self.login_name(id))
    }

    /// What to ask before text of `seen` goes to `target`, and before the
    /// thread runs there at all.
    async fn questions(
        &self,
        seen: &BTreeSet<String>,
        target: &str,
    ) -> Result<Questions, ThreadError> {
        let Some(logins) = self.deps.host.logins() else {
            return Ok(Questions::default());
        };
        let from = logins.needs_ok(seen, target).await;
        let from = from.map_err(|e| self.login_error(e))?;
        let created = self.state.created.as_ref();
        let cwd = created.map_or_else(PathBuf::new, |c| c.cwd.clone());
        let payers = self.deps.host.payers(&self.me, target, &cwd).await?;
        // A setting that nobody could look for counts as one.
        let payers = payers.ok_or_else(|| {
            self.login_error(AccountsError::NoAnswer {
                name: "This project".to_owned(),
                folder: cwd,
            })
        })?;
        Ok(Questions { from, payers })
    }

    /// Records what the user accepted, once that is everything. Otherwise
    /// the whole list, to ask. `hands`: the next message brings text of the
    /// conversation there.
    pub(crate) async fn ask_or_accept(&self, to: &Move, hands: bool) -> Result<(), Refused> {
        let seen = match hands {
            true => self.seen().await?,
            false => BTreeSet::new(),
        };
        let asked = self.questions(&seen, &to.backend).await?;
        let list = asked.list();
        if list.is_empty() {
            return Ok(());
        }
        let Some(logins) = self.deps.host.logins() else {
            return Ok(());
        };
        if !list.iter().all(|q| to.accepted.contains(q)) {
            return Err(Refused::Ask(list));
        }
        let target = to.backend.clone();
        let saved = logins.update(move |accounts| {
            for from in &asked.from {
                accounts.agree(from, &target)?;
            }
            for payer in asked.payers {
                accounts.accept_payer(payer.key)?;
            }
            Ok(())
        });
        saved.await.map_err(|e| self.login_error(e).into())
    }

    /// Whether the login `to` can be used, before a move: its folder, that
    /// it can be written to, and that somebody is signed in. `true`: it is a
    /// main login that says nobody is, which is no reason to refuse, as it
    /// can be paid in ways H7 does not see.
    pub(crate) async fn check_target(&self, to: &str) -> Result<bool, ThreadError> {
        let host = &self.deps.host;
        host.login(&self.me, to).await?;
        if let Some(why) = host.not_writable(&self.me, to).await {
            return Err(why);
        }
        // Between main logins nothing is asked, as before there were
        // accounts.
        if is_main(to) && is_main(self.state.backend()) {
            return Ok(false);
        }
        match host.signed_in(to).await {
            SignedIn::No if is_main(to) => Ok(true),
            SignedIn::No => Err(ThreadError::SignedOut {
                name: self.login_name(to),
                account: self.login_words(to),
            }),
            _ => Ok(false),
        }
    }

    /// As [`needs_ok`], for `target`.
    pub(crate) fn needs_ok(&self, target: &str, asked: &[String]) -> ThreadError {
        needs_ok(&self.login_name(target), &self.login_words(target), asked)
    }

    /// Before a message goes to the thread's login; `hands`: text of the
    /// conversation goes with it. An agreement can have been taken back since
    /// the move, and a project's settings can have changed.
    pub(crate) async fn may_send(&self, hands: bool) -> Result<(), ThreadError> {
        let on = self.state.backend();
        let seen = match hands {
            true => self.seen().await?,
            false => BTreeSet::new(),
        };
        let asked = self.questions(&seen, on).await?.list();
        match asked.is_empty() {
            true => Ok(()),
            false => Err(self.needs_ok(on, &asked)),
        }
    }

    /// The login a new thread of `backend` starts on: the user's default.
    pub(crate) async fn default_login(&self, backend: &str) -> Result<String, ThreadError> {
        match self.deps.host.logins() {
            Some(logins) if self.deps.host.has_accounts(backend) => {
                let login = logins.default_for(backend).await;
                login.map_err(|e| self.login_error(e))
            }
            _ => Ok(backend.to_owned()),
        }
    }

    /// Every login that has text of the conversation, also when only the log
    /// of the thread this one was forked from says so.
    async fn seen(&self) -> Result<BTreeSet<String>, ThreadError> {
        crate::seen::seen_by(&self.deps.store, self.deps.facts.as_ref(), &self.state).await
    }

    /// The logins that have the text of a child's prompt: an agent on this
    /// thread's login wrote it from the conversation.
    pub(crate) async fn told(&self) -> Result<BTreeSet<String>, ThreadError> {
        let mut seen = self.seen().await?;
        seen.insert(self.state.backend().to_owned());
        Ok(seen)
    }

    /// Where a child on `backend` starts: on this thread's own login, or on
    /// the default of another provider if the user agreed that text goes
    /// there.
    pub(crate) async fn child_place(&self, backend: &str) -> Result<Place, ThreadError> {
        let told = self.told().await?;
        let own = self.state.backend();
        if provider(own) == backend {
            let login = own.to_owned();
            return Ok(Place { login, told });
        }
        let login = self.default_login(backend).await?;
        let place = Place { login, told };
        self.may_tell(&place).await?;
        Ok(place)
    }

    /// Whether the user agreed that a child at `place` gets its prompt.
    pub(crate) async fn may_tell(&self, place: &Place) -> Result<(), ThreadError> {
        let login = &place.login;
        let Some(logins) = self.deps.host.logins() else {
            return Ok(());
        };
        let asked = logins.needs_ok(&place.told, login).await;
        if asked.map_err(|e| self.login_error(e))?.is_empty() {
            return Ok(());
        }
        let name = self.login_name(login);
        Err(ThreadError::NeedsOk {
            why: format!(
                "This would send text of this conversation to {name}, and you have not agreed \
                 to that."
            ),
            how: format!("type /account agree {}", self.login_words(login)),
        })
    }

    /// Where `thread.swap_backend` goes on `backend`: to the login the
    /// thread was on last there. It never chooses among several.
    pub(crate) async fn last_login(&self, backend: &str) -> Result<String, ThreadError> {
        if let Some(last) = self.state.last.get(backend) {
            return Ok(last.clone());
        }
        let host = &self.deps.host;
        if let Some(logins) = host.logins().filter(|_| host.has_accounts(backend)) {
            let several = logins.several(backend).await;
            if several.map_err(|e| self.login_error(e))? {
                let name = host.manifest(backend).map(|m| m.backend.name);
                let name = name.unwrap_or_else(|| backend.to_owned());
                return Err(ThreadError::NeedsOk {
                    why: format!(
                        "This thread was never on {}, which has more than one account.",
                        name.trim_end_matches(" (Main)")
                    ),
                    how: format!("choose one: type /account {backend} and its name"),
                });
            }
        }
        Ok(backend.to_owned())
    }

    /// `thread.account`: which login the thread is on, and which have text
    /// of it.
    pub(crate) async fn which_account(&mut self) -> Result<Option<Body>, ActorFault> {
        self.sync_state().await?;
        if self.state.created.is_none() {
            return Ok(self.not_created());
        }
        let told = match self.told().await {
            Ok(told) => told,
            Err(e) => return Ok(failed(crate::calls::coded(&e))),
        };
        let reply = pb::thread::AccountReply {
            account: self.state.backend().to_owned(),
            told: told.into_iter().collect(),
        };
        Ok(ok(reply.encode_to_vec()))
    }

    /// `thread.use_account`: the user moves the thread to an account.
    pub(crate) async fn use_account(
        &mut self,
        ctx: &Ctx,
        letter: &Letter,
        args: &[u8],
    ) -> Result<Option<Body>, ActorFault> {
        // The Warden asked for the tool already. This is a second wall: an
        // agent or a plugin must never get here.
        if !self.may_use_accounts(&letter.grant) {
            return Ok(failed(rt::ServiceError::new(
                h7_errors::codes::TOOL_NOT_GRANTED.as_str(),
                "This device may not change accounts.",
                "the owner can pair it again with --tools '*,accounts:use'",
            )));
        }
        let req = match pb::thread::UseAccountRequest::decode(args) {
            Ok(req) => req,
            Err(e) => return Ok(crate::calls::bad_request(e)),
        };
        if self.state.created.is_none() {
            return Ok(self.not_created());
        }
        let model = req.model.filter(|m| !m.trim().is_empty());
        let same = provider(&req.account) == provider(self.state.backend());
        let to = Move {
            // A chosen model stays with its provider.
            model: model.or_else(|| self.state.asked_model.clone().filter(|_| same)),
            backend: req.account,
            fresh: req.fresh,
            accepted: req.accepted,
        };
        let done =
            |moved, needs_ok| ok(pb::thread::UseAccountReply { moved, needs_ok }.encode_to_vec());
        Ok(match self.move_to(ctx, to).await? {
            Ok(Moved::Yes) => done(true, Vec::new()),
            Ok(Moved::Stays) => done(false, Vec::new()),
            Err(Refused::Ask(list)) => done(false, list),
            Err(Refused::Busy(why) | Refused::Cannot(why)) => failed(self.cannot_move(&why)),
            Err(Refused::Left(left)) => failed(self.cannot_move(&left.to_string())),
            Err(Refused::Backend(e)) => failed(e),
            Err(Refused::Error(e)) => failed(rt::ServiceError::new(
                e.code(),
                e.with_paths(),
                e.next_step(),
            )),
        })
    }

    /// `why` as the whole answer, for a person who typed `/account`.
    fn cannot_move(&self, why: &str) -> rt::ServiceError {
        let mut e = rt::ServiceError::from(SvcError::ThreadCannotSwap {
            why: why.to_owned(),
        });
        let mut rest = why.chars();
        let first = rest.next().map(|c| c.to_uppercase().to_string());
        let end = if why.ends_with('.') { "" } else { "." };
        e.message = format!("{}{}{end}", first.unwrap_or_default(), rest.as_str());
        // The reason has the way out; the code's own next step speaks of
        // changing the backend.
        e.next = "nothing was changed".into();
        e
    }

    /// The code a letter's reply gives for a refused move.
    pub(crate) fn refused(&self, to: &str, why: Refused) -> (&'static str, String) {
        match why {
            Refused::Busy(why) | Refused::Cannot(why) => (codes::THREAD_CANNOT_SWAP, why),
            Refused::Left(left) => (codes::THREAD_CANNOT_SWAP, left.to_string()),
            Refused::Backend(e) => (codes::THREAD_SESSION_FAILED, e.message),
            Refused::Ask(asked) => {
                let e = self.needs_ok(to, &asked);
                (e.code(), e.to_string())
            }
            Refused::Error(e) => (e.code(), e.to_string()),
        }
    }
}
