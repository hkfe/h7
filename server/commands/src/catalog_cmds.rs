//! The built-ins backed by the catalog (contract spec 6.5): `/model`,
//! `/mode`, `/effort` and `/backend`. With no words each opens its picker
//! in the calling window. With words they pick through `catalog.select`
//! with the caller's grant, so the thread's Selection follows. A mode that
//! lets the agent do more without asking (risk `elevated` or `bypass`) is
//! confirmed first. `/backend <id>` and `/model` of another provider's
//! model move the thread to another agent with a pick, which the catalog
//! sends to `thread.set_route` (routes spec 12, T4 and T5). A started
//! thread then sends its history with its next message, so the reply says
//! how much. A move asked for while a turn runs waits for it to end.
//! `/backend <id> --new`, or an agent that cannot take a thread over, opens
//! a new thread in the same folder instead.

use h7_services_api::errors::{CatalogError, CommandsError};
use h7_services_api::pb::catalog::{
    Choice, ModelEntry, Option as CatOption, ProviderSetEvent, Risk, SelectReply, SelectRequest,
    SelectedEvent,
};
use h7_services_api::pb::commands::{Action, RunReply};
use h7_services_api::pb::intents::{
    Ask, AskForm, Caller as Window, Intent, IntentKind, Reply, Tone, View, ViewKind,
};
use h7_services_api::pb::thread::{Route, SetRouteReply, SetRouteRequest};
use h7_services_api::pb::threads::{CreateReply, CreateRequest};
use h7_services_api::rt::BoxFuture;
use prost::Message;

use crate::builtin;
use crate::service::Caller;

pub const MODEL_USAGE: &str = "/model [model] [effort]";
pub const MODE_USAGE: &str = "/mode [mode]";
pub const EFFORT_USAGE: &str = "/effort [effort]";
pub const BACKEND_USAGE: &str = "/backend [<id> [--new]]";

/// The catalog Option ids the commands pick, as pickers and
/// `Selection.options` name them.
const MODEL: &str = "model";
const MODE: &str = "mode";
const EFFORT: &str = "effort";
const BACKEND: &str = "backend";

/// The id the catalog's errors name an agent by, as `catalog.select` does.
const PROVIDER: &str = "provider";

/// Between a thread's title and its agent in a new thread's title.
const SEP: &str = " · ";

/// A catalog built-in, parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CatalogLine {
    /// `/model [model] [effort]`.
    Model {
        model: Option<String>,
        effort: Option<String>,
    },
    /// `/mode [mode]`.
    Mode(Option<String>),
    /// `/effort [effort]`.
    Effort(Option<String>),
    /// `/backend [<id> [--new]]`.
    Backend { id: Option<String>, new: bool },
}

impl CatalogLine {
    pub fn usage(&self) -> &'static str {
        match self {
            CatalogLine::Model { .. } => MODEL_USAGE,
            CatalogLine::Mode(_) => MODE_USAGE,
            CatalogLine::Effort(_) => EFFORT_USAGE,
            CatalogLine::Backend { .. } => BACKEND_USAGE,
        }
    }
}

/// The words after `name` (lowercase) as a catalog built-in; `None` when
/// `name` is not one. A mode, an effort or an agent may be named by its
/// label, which may hold spaces.
// h7-lint: allow(plain-error) the error is the usage line; parse() wraps it in ParseError::Usage -> h7/command_usage
pub fn parse_words(name: &str, words: &[&str]) -> Option<Result<CatalogLine, &'static str>> {
    let joined = || (!words.is_empty()).then(|| words.join(" "));
    Some(match name {
        "model" => match words {
            [] => Ok(CatalogLine::Model {
                model: None,
                effort: None,
            }),
            [model] => Ok(CatalogLine::Model {
                model: Some((*model).to_string()),
                effort: None,
            }),
            [model, effort] => Ok(CatalogLine::Model {
                model: Some((*model).to_string()),
                effort: Some((*effort).to_string()),
            }),
            _ => Err(MODEL_USAGE),
        },
        "mode" => Ok(CatalogLine::Mode(joined())),
        "effort" => Ok(CatalogLine::Effort(joined())),
        "backend" => backend_words(words),
        _ => return None,
    })
}

/// `/backend`'s words: an agent and `--new`, in any order. Any other flag,
/// or `--new` with no agent, is the usage line.
// h7-lint: allow(plain-error) the error is the usage line; parse() wraps it in ParseError::Usage -> h7/command_usage
fn backend_words(words: &[&str]) -> Result<CatalogLine, &'static str> {
    let mut new = false;
    let mut id = Vec::new();
    for word in words {
        if word.eq_ignore_ascii_case("--new") {
            new = true;
        } else if word.starts_with('-') {
            return Err(BACKEND_USAGE);
        } else {
            id.push(*word);
        }
    }
    if id.is_empty() && new {
        return Err(BACKEND_USAGE);
    }
    Ok(CatalogLine::Backend {
        id: (!id.is_empty()).then(|| id.join(" ")),
        new,
    })
}

/// A thread as the commands see it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ThreadFacts {
    pub title: String,
    /// The folder it works in; empty when unknown.
    pub cwd: String,
    /// The agent it runs on.
    pub backend: String,
    /// Whether it has started a session with its agent.
    pub started: bool,
    /// The route it runs on, once known.
    pub route: Option<Route>,
    /// The route that waits for its turn to end, if any.
    pub pending: Option<Route>,
    /// H7's estimate of its history as a seed, in tokens, once known.
    pub history_tokens: Option<u64>,
}

/// What the catalog and the state tree say, read when a command runs.
pub trait CatalogFacts: Send + Sync {
    /// The thread at `thread`, or `None` when there is none.
    fn thread<'a>(&'a self, thread: &'a str) -> BoxFuture<'a, Option<ThreadFacts>>;

    /// Every provider, in display order, with its models and options.
    fn providers(&self) -> BoxFuture<'_, Vec<ProviderSetEvent>>;

    /// The thread's pick, or `None` before its first.
    fn selection<'a>(&'a self, thread: &'a str) -> BoxFuture<'a, Option<SelectedEvent>>;
}

/// Asks the person before a risky pick. The server has none yet, so a
/// risky `/mode` opens the mode picker to confirm it there.
pub trait Confirmer: Send + Sync {
    /// Sends `ask` (an `ask confirm` intent) to the window `caller` names
    /// and waits for the answer: `Some(true)` for yes, `Some(false)` for no
    /// or no answer, `None` when it cannot ask. `ask.prompt` comes empty:
    /// the confirmer makes the Prompt node and puts its address there.
    fn confirm<'a>(
        &'a self,
        caller: Option<&'a Window>,
        ask: Intent,
    ) -> BoxFuture<'a, Option<bool>>;
}

/// Who answers for a catalog built-in besides the services it calls.
#[derive(Clone, Copy, Default)]
pub struct Helpers<'a> {
    pub facts: Option<&'a dyn CatalogFacts>,
    pub confirmer: Option<&'a dyn Confirmer>,
}

/// What the commands know of one thread when they run.
#[derive(Default)]
struct Seen {
    providers: Vec<ProviderSetEvent>,
    selection: Option<SelectedEvent>,
    thread: Option<ThreadFacts>,
}

impl Seen {
    async fn of(facts: Option<&dyn CatalogFacts>, thread: &str) -> Seen {
        let Some(facts) = facts else {
            return Seen::default();
        };
        // The catalog lists a provider once, whichever of its accounts the
        // thread is on. These commands never change the account.
        let thread_facts = facts.thread(thread).await.map(|t| ThreadFacts {
            backend: crate::account::provider_of(&t.backend).to_owned(),
            ..t
        });
        Seen {
            providers: facts.providers().await,
            selection: facts.selection(thread).await,
            thread: thread_facts,
        }
    }

    /// The provider the thread picks from: the agent it runs on, else its
    /// selection's. The agent wins when the two differ, so a pick never
    /// lands on an agent the thread has left.
    fn provider_id(&self) -> Option<&str> {
        self.thread
            .as_ref()
            .map(|t| t.backend.as_str())
            .filter(|p| !p.is_empty())
            .or_else(|| self.selection.as_ref().map(|s| s.provider.as_str()))
            .filter(|p| !p.is_empty())
    }

    /// The selection, when it is of the provider the thread picks from.
    fn current(&self) -> Option<&SelectedEvent> {
        let id = self.provider_id()?;
        self.selection.as_ref().filter(|s| s.provider == id)
    }

    fn provider(&self) -> Option<&ProviderSetEvent> {
        let id = self.provider_id()?;
        self.providers.iter().find(|p| p.id == id)
    }

    /// The model the thread runs: its selection's, else the provider's
    /// default, else its first.
    fn model(&self) -> Option<&ModelEntry> {
        let provider = self.provider()?;
        let picked = self.current().map(|s| s.model.as_str());
        match picked {
            Some(id) => provider.models.iter().find(|m| m.id == id),
            None => provider
                .models
                .iter()
                .find(|m| m.default)
                .or_else(|| provider.models.first()),
        }
    }

    /// The thread's current value of option `id`.
    fn picked(&self, id: &str) -> Option<&str> {
        self.current()
            .and_then(|s| s.options.get(id))
            .map(String::as_str)
    }
}

/// Names match in any case.
fn same(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

fn option_of<'m>(model: Option<&'m ModelEntry>, id: &str) -> Option<&'m CatOption> {
    model?.options.iter().find(|o| o.id == id)
}

/// The choice of `option` that `typed` names, by value or label.
fn choice_of<'o>(option: Option<&'o CatOption>, typed: &str) -> Option<&'o Choice> {
    option?
        .choices
        .iter()
        .find(|c| same(&c.value, typed) || same(&c.label, typed))
}

/// The value to pick and its label: the choice `typed` names, else what
/// was typed, which `catalog.select` checks.
fn value_of(choice: Option<&Choice>, typed: &str) -> (String, String) {
    match choice {
        Some(c) => (c.value.clone(), c.label.clone()),
        None => (typed.to_string(), typed.to_string()),
    }
}

fn catalog_error(e: CatalogError) -> CommandsError {
    CommandsError::Other(e.into())
}

/// What became of a move: it applied, it waits for the turn to end, or
/// the person is asked first.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Moved {
    pending: bool,
    asked: bool,
}

impl Moved {
    /// The end of a reply: when the move happens, if not now. `None` when
    /// it applied.
    fn when(self) -> Option<&'static str> {
        if self.asked {
            Some("once you confirm")
        } else if self.pending {
            Some("after this turn")
        } else {
            None
        }
    }
}

/// `catalog.select` with the caller's grant. An empty or unreadable reply
/// reads as applied.
async fn select<C: Caller + ?Sized>(
    caller: &C,
    req: SelectRequest,
) -> Result<Moved, CommandsError> {
    let bytes = caller
        .call("catalog", "select", req.encode_to_vec())
        .await
        .map_err(CommandsError::Other)?;
    let reply = SelectReply::decode(bytes.as_slice()).unwrap_or_default();
    Ok(Moved {
        pending: reply.pending.unwrap_or(false),
        asked: reply.asked.unwrap_or(false),
    })
}

/// What a move's next message sends, as the end of a reply: "Your next
/// message also sends this thread's history, about 182k tokens." Empty
/// before the thread has history or while its size is unknown.
fn history_note(thread: Option<&ThreadFacts>) -> String {
    match thread {
        Some(t) if t.started => match t.history_tokens {
            Some(n) if n > 0 => format!(
                ". Your next message also sends this thread's history, about {} tokens.",
                tokens(n)
            ),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// A token count, rounded: 950, 182k, 1.2M.
pub fn tokens(n: u64) -> String {
    if n < 1_000 {
        n.to_string()
    } else if n < 999_500 {
        format!("{}k", (n + 500) / 1_000)
    } else {
        let tenths = (n + 50_000) / 100_000;
        if tenths.is_multiple_of(10) {
            format!("{}M", tenths / 10)
        } else {
            format!("{}.{}M", tenths / 10, tenths % 10)
        }
    }
}

/// One pick of options for `thread`, on the provider it picks from.
fn pick(
    seen: &Seen,
    thread: &str,
    model: Option<String>,
    options: &[(&str, String)],
) -> SelectRequest {
    SelectRequest {
        thread: thread.to_string(),
        provider: seen.provider_id().map(str::to_string),
        model,
        options: options
            .iter()
            .map(|(id, value)| ((*id).to_string(), value.clone()))
            .collect(),
        account: None,
        caller: None,
        keep_login: None,
    }
}

/// Runs a catalog built-in for `thread`. Each needs a thread.
pub async fn run<C: Caller + ?Sized>(
    line: CatalogLine,
    thread: Option<&str>,
    window: Option<&Window>,
    helpers: Helpers<'_>,
    caller: &C,
) -> Result<RunReply, CommandsError> {
    let Some(thread) = thread.filter(|t| !t.is_empty()) else {
        return Err(CommandsError::CommandUsage {
            usage: format!("{}, in an open chat", line.usage()),
        });
    };
    match line {
        CatalogLine::Model { model: None, .. } => Ok(builtin::picker(MODEL)),
        CatalogLine::Mode(None) => Ok(builtin::picker(MODE)),
        CatalogLine::Effort(None) => Ok(builtin::picker(EFFORT)),
        CatalogLine::Backend { id: None, .. } => Ok(builtin::picker(BACKEND)),
        CatalogLine::Model {
            model: Some(typed),
            effort,
        } => {
            let seen = Seen::of(helpers.facts, thread).await;
            model(&seen, thread, &typed, effort.as_deref(), caller).await
        }
        CatalogLine::Mode(Some(typed)) => {
            let seen = Seen::of(helpers.facts, thread).await;
            mode(&seen, thread, &typed, window, helpers.confirmer, caller).await
        }
        CatalogLine::Effort(Some(typed)) => {
            let seen = Seen::of(helpers.facts, thread).await;
            let choice = choice_of(option_of(seen.model(), EFFORT), &typed);
            let (value, label) = value_of(choice, &typed);
            select(caller, pick(&seen, thread, None, &[(EFFORT, value)])).await?;
            Ok(builtin::show(format!("Effort: {label}")))
        }
        CatalogLine::Backend {
            id: Some(typed),
            new,
        } => {
            let seen = Seen::of(helpers.facts, thread).await;
            backend(&seen, thread, &typed, new, caller).await
        }
    }
}

/// The model `typed` names, by id or label: one of the thread's provider
/// first, else of the other providers in display order.
fn find_model<'s>(seen: &'s Seen, typed: &str) -> Option<(&'s ProviderSetEvent, &'s ModelEntry)> {
    let named = |p: &'s ProviderSetEvent| {
        p.models
            .iter()
            .find(|m| same(&m.id, typed) || same(&m.label, typed))
            .map(|m| (p, m))
    };
    let own = seen.provider();
    own.and_then(named).or_else(|| {
        seen.providers
            .iter()
            .filter(|p| own.is_none_or(|o| o.id != p.id))
            .find_map(named)
    })
}

/// `/model <model> [effort]`: one `catalog.select` sets both. The effort
/// is one of the named model's, else of the thread's model. A model of
/// another provider moves the thread there (routes spec 12, T5).
async fn model<C: Caller + ?Sized>(
    seen: &Seen,
    thread: &str,
    typed: &str,
    effort: Option<&str>,
    caller: &C,
) -> Result<RunReply, CommandsError> {
    let found = find_model(seen, typed);
    let elsewhere = found
        .map(|(p, _)| p)
        .filter(|p| seen.provider_id() != Some(p.id.as_str()));
    let listed = found.map(|(_, m)| m);
    let (id, mut label) = match listed {
        Some(m) => (m.id.clone(), m.label.clone()),
        None => (typed.to_string(), typed.to_string()),
    };
    if let Some(p) = elsewhere {
        label.push_str(&format!(" ({})", p.label));
    }
    let mut said = format!("Model: {label}");
    let mut options = Vec::new();
    if let Some(effort) = effort {
        let choice = choice_of(option_of(listed.or_else(|| seen.model()), EFFORT), effort);
        let (value, label) = value_of(choice, effort);
        said.push_str(&format!(", effort {label}"));
        options.push((EFFORT, value));
    }
    let mut req = pick(seen, thread, Some(id.clone()), &options);
    if let Some(p) = elsewhere {
        req.provider = Some(p.id.clone());
    }
    let mut moved = select(caller, req).await?;
    // A move to this model waits already: the Selection names it, so the
    // pick changed nothing, but the move still waits for the turn.
    let waits = seen.thread.as_ref().and_then(|t| t.pending.as_ref());
    if let (Some(p), Some(r)) = (elsewhere, waits)
        && moved.when().is_none()
        && r.backend == p.id
        && r.model.as_deref().is_none_or(|m| m == id)
    {
        moved.pending = true;
    }
    match moved.when() {
        Some(when) => said.push_str(&format!(", {when}.")),
        None if elsewhere.is_some() => said.push_str(&history_note(seen.thread.as_ref())),
        None => {}
    }
    Ok(builtin::show(said))
}

/// `/mode <mode>`: a change to a mode of risk `elevated` or `bypass` is
/// confirmed before it is picked. With no way to ask, the mode picker
/// opens, and the window confirms it there (contract spec 6.2).
async fn mode<C: Caller + ?Sized>(
    seen: &Seen,
    thread: &str,
    typed: &str,
    window: Option<&Window>,
    confirmer: Option<&dyn Confirmer>,
    caller: &C,
) -> Result<RunReply, CommandsError> {
    let choice = choice_of(option_of(seen.model(), MODE), typed);
    let (value, label) = value_of(choice, typed);
    let risk = choice
        .and_then(|c| c.risk)
        .filter(|r| *r == Risk::Elevated as i32 || *r == Risk::Bypass as i32);
    if let (Some(risk), Some(choice)) = (risk, choice)
        && seen.picked(MODE) != Some(choice.value.as_str())
    {
        let asked = match confirmer {
            Some(c) => c.confirm(window, confirm_ask(choice, risk)).await,
            None => None,
        };
        match asked {
            Some(true) => {}
            Some(false) => {
                return Ok(builtin::show(format!(
                    "Mode unchanged: {label} was not confirmed"
                )));
            }
            None => return Ok(confirm_in_picker(&label)),
        }
    }
    select(caller, pick(seen, thread, None, &[(MODE, value)])).await?;
    Ok(builtin::show(format!("Mode: {label}")))
}

/// The `ask confirm` intent for a risky mode. Its `prompt` is left empty
/// for the [`Confirmer`] to fill.
pub fn confirm_ask(choice: &Choice, risk: i32) -> Intent {
    let what = if risk == Risk::Bypass as i32 {
        "runs every tool without asking you"
    } else {
        "does more without asking you"
    };
    let mut question = format!(
        "Switch the mode to {}? The agent then {what}.",
        choice.label
    );
    if !choice.help.is_empty() {
        question.push(' ');
        question.push_str(&choice.help);
    }
    Intent {
        ask: Some(Ask {
            prompt: String::new(),
            form: AskForm::Confirm as i32,
            question,
            choices: Vec::new(),
            default: Some("no".to_string()),
            placeholder: None,
            timeout_ms: None,
            ..Default::default()
        }),
        ..builtin::intent(IntentKind::Ask)
    }
}

/// Nothing is picked: the mode picker opens, with a warning to confirm
/// the mode there.
fn confirm_in_picker(label: &str) -> RunReply {
    let text = format!(
        "{label} lets the agent do more without asking: pick it in the mode picker to confirm it"
    );
    let note = Intent {
        reply: Some(Reply {
            text: text.clone(),
            tone: Tone::Warn as i32,
            code: None,
            next: None,
            problem: None,
        }),
        ..builtin::intent(IntentKind::Reply)
    };
    let view = View {
        option: Some(MODE.to_string()),
        ..builtin::view(ViewKind::Picker)
    };
    builtin::handled(text, Action::Show, vec![builtin::open(view), note])
}

/// `/backend <id> [--new]`. The agent is named by its id or label. A
/// pick of the agent moves the thread there, with its history (routes
/// spec 12, T4). `--new`, or an agent that cannot take a thread over,
/// opens a new thread instead.
async fn backend<C: Caller + ?Sized>(
    seen: &Seen,
    thread: &str,
    typed: &str,
    new: bool,
    caller: &C,
) -> Result<RunReply, CommandsError> {
    let Some(to) = seen
        .providers
        .iter()
        .find(|p| same(&p.id, typed) || same(&p.label, typed))
    else {
        return Err(catalog_error(CatalogError::CatalogBadValue {
            id: PROVIDER.to_string(),
            value: typed.to_string(),
        }));
    };
    if !to.enabled {
        return Err(catalog_error(CatalogError::CatalogDisabled {
            id: PROVIDER.to_string(),
            reason: to.reason.clone().unwrap_or_default(),
        }));
    }
    let Some(from) = &seen.thread else {
        return Err(CommandsError::CommandFailed {
            what: format!("the thread {thread}"),
        });
    };
    let waits = from.pending.as_ref().map(|r| r.backend.as_str());
    if !new && from.backend == to.id {
        // Another account of this agent is no other agent: `/account` is
        // where that move is changed, so it goes on.
        let moves = match (&from.pending, &from.route) {
            (Some(to), Some(on)) => to.backend != on.backend || to.account == on.account,
            _ => false,
        };
        if let (true, Some(route)) = (moves, &from.route) {
            // A move to another agent waits: asking for the route the
            // thread runs drops it (routes spec 6.2 step 2).
            set_route(thread, route.clone(), caller).await?;
            return Ok(builtin::show(format!("Staying on {}", to.label)));
        }
        return Ok(builtin::show(format!("Already on {}", to.label)));
    }
    if new || (from.started && to.takes_over != Some(true)) {
        return new_thread(seen, thread, from, to, caller).await;
    }
    let picked = seen.selection.as_ref().filter(|s| s.provider == to.id);
    let moved = if waits == Some(to.id.as_str()) {
        // Asked for already: it waits for the turn to end.
        Moved {
            pending: true,
            asked: false,
        }
    } else if let Some(s) = picked {
        // The Selection names the agent but the thread never moved (a
        // thread from before routes), so a pick would change nothing: the
        // thread is asked directly.
        let route = Route {
            backend: s.provider.clone(),
            model: Some(s.model.clone()).filter(|m| !m.is_empty()),
            account: s.account.clone(),
        };
        set_route(thread, route, caller).await?
    } else {
        select(caller, pick_provider(thread, &to.id)).await?
    };
    let said = match moved.when() {
        Some(when) => format!("Moving to {}, {when}.", to.label),
        None if !from.started => format!("Now on {}", to.label),
        None => match history_note(Some(from)) {
            note if note.is_empty() => format!("Now on {}, with this conversation", to.label),
            note => format!("Now on {}{note}", to.label),
        },
    };
    Ok(builtin::show(said))
}

/// A pick of provider `id` alone: its default model, the account it
/// starts with.
fn pick_provider(thread: &str, id: &str) -> SelectRequest {
    SelectRequest {
        thread: thread.to_string(),
        provider: Some(id.to_string()),
        model: None,
        options: Default::default(),
        account: None,
        caller: None,
        keep_login: None,
    }
}

/// `thread.set_route` to `route`, for a move the Selection cannot ask
/// for because it names it already.
async fn set_route<C: Caller + ?Sized>(
    thread: &str,
    route: Route,
    caller: &C,
) -> Result<Moved, CommandsError> {
    let req = SetRouteRequest {
        route: Some(route),
        mode: None,
        effort: None,
        caller: None,
        keep_account: None,
        keep_login: None,
    };
    let bytes = caller
        .call_thread(thread, "set_route", req.encode_to_vec())
        .await
        .map_err(CommandsError::Other)?;
    let reply = SetRouteReply::decode(bytes.as_slice()).unwrap_or_default();
    Ok(Moved {
        pending: reply.pending,
        asked: reply.asked,
    })
}

/// A new, empty thread on `to` in the folder of `from`, opened in the
/// calling window. `from` stays in the thread list.
async fn new_thread<C: Caller + ?Sized>(
    seen: &Seen,
    thread: &str,
    from: &ThreadFacts,
    to: &ProviderSetEvent,
    caller: &C,
) -> Result<RunReply, CommandsError> {
    if from.cwd.is_empty() {
        return Err(CommandsError::CommandFailed {
            what: format!("the folder of {thread}"),
        });
    }
    let title = new_title(&from.title, &from.cwd, &seen.providers, &to.label);
    let req = CreateRequest {
        title: Some(title.clone()),
        backend: to.id.clone(),
        model: None,
        cwd: from.cwd.clone(),
    };
    let bytes = caller
        .call("threads", "create", req.encode_to_vec())
        .await
        .map_err(CommandsError::Other)?;
    let made = CreateReply::decode(bytes.as_slice()).map_err(|_| CommandsError::CommandFailed {
        what: "threads.create".to_string(),
    })?;
    let view = View {
        thread: Some(made.thread),
        ..builtin::view(ViewKind::Thread)
    };
    let text = format!("New thread on {}: {title}", to.label);
    Ok(builtin::handled(
        text.clone(),
        Action::Show,
        vec![builtin::open(view), builtin::reply_intent(text)],
    ))
}

/// A new thread's title: `title`, or the folder's name, then the agent. A
/// title that already ends with an agent (from an earlier move) loses it
/// first.
pub fn new_title(title: &str, cwd: &str, providers: &[ProviderSetEvent], agent: &str) -> String {
    let mut base = if title.is_empty() {
        folder_name(cwd)
    } else {
        title
    };
    for p in providers {
        let tail = format!("{SEP}{}", p.label);
        if let Some(cut) = base.strip_suffix(tail.as_str())
            && !cut.is_empty()
        {
            base = cut;
            break;
        }
    }
    format!("{base}{SEP}{agent}")
}

/// The last part of a folder path, either separator.
fn folder_name(cwd: &str) -> &str {
    let trimmed = cwd.trim_end_matches(['/', '\\']);
    match trimmed.rsplit(['/', '\\']).next() {
        Some(name) if !name.is_empty() => name,
        _ => cwd,
    }
}
