//! Discord Rich Presence for H7: what a plugin with the `presence`
//! permission shows on the user's Discord profile.
//!
//! [`Presence`] owns one connection to the local Discord, on its own
//! thread. It connects only once a plugin sets an activity, to whichever
//! Discord runs (Stable, PTB or Canary: the first of `discord-ipc-0` to
//! `-9` that answers), shakes hands with the app id the plugin passes
//! (H7's own when it passes none), and sends `SET_ACTIVITY` with H7's pid.
//!
//! - Without Discord it tries again quietly every 30 s ([`RETRY`]); a
//!   Discord that restarts is found again, and gets the latest activity.
//!   While something shows, it is sent again every [`RETRY`]: Discord
//!   that quits or restarts says nothing, and this is how a dead
//!   connection is noticed even when the activity does not change.
//! - It sends at most one update every 5 s ([`MIN_INTERVAL`]), and at
//!   most [`BUDGET`] (4) in any [`BUDGET`] intervals (20 s), even across a
//!   reconnect: a margin under Discord's rate limit of 5 in 20 s. It
//!   always sends the latest: the ones in between are dropped.
//! - A new app id (1 to 20 digits, else the update is dropped) reconnects
//!   at most once every [`MIN_INTERVAL`]; while Discord is not running it
//!   waits for the next try. With nothing to show, nothing connects.
//! - [`Presence::stop`] clears the activity before H7 exits.

mod ipc;

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use serde_json::{Value, json};

pub use ipc::{CLOSE, FRAME, Failure, HANDSHAKE, PING, PONG, endpoints, read_frame, write_frame};

/// H7's own Discord app (`h7.dev`), used when the plugin passes no app
/// id. The one place to change it.
pub const DEFAULT_CLIENT_ID: &str = "1582945260609474593";

/// How often to look for Discord again when it is not running.
pub const RETRY: Duration = Duration::from_secs(30);

/// The least time between two updates. Discord allows 5 in 20 s; H7
/// keeps a margin and sends at most [`BUDGET`] in `BUDGET` intervals.
pub const MIN_INTERVAL: Duration = Duration::from_secs(5);

/// How many updates may go in any `BUDGET * min_interval` (20 s).
pub const BUDGET: usize = 4;

/// When the next update may go: no sooner than `min_interval` after the
/// last, and never a `BUDGET + 1`th within `BUDGET * min_interval`. It is
/// kept across reconnects, so a Discord that restarts gets no burst.
struct Limiter {
    min_interval: Duration,
    /// The last [`BUDGET`] sends, oldest first.
    sent: std::collections::VecDeque<Instant>,
}

impl Limiter {
    fn new(min_interval: Duration) -> Limiter {
        Limiter {
            min_interval,
            sent: std::collections::VecDeque::with_capacity(BUDGET),
        }
    }

    /// The first moment an update may go; in the past means now.
    fn ready(&self) -> Option<Instant> {
        let after_last = self.sent.back().map(|&t| t + self.min_interval);
        let window = self.min_interval * BUDGET as u32;
        let after_budget = (self.sent.len() >= BUDGET)
            .then(|| self.sent.front().map(|&t| t + window))
            .flatten();
        after_last.max(after_budget)
    }

    fn sent(&mut self, at: Instant) {
        if self.sent.len() >= BUDGET {
            self.sent.pop_front();
        }
        self.sent.push_back(at);
    }
}

/// What to do when no app id is set (only if [`DEFAULT_CLIENT_ID`] is
/// emptied), for `/plugin info` and the one-time notice.
pub const SETUP_HELP: &str = "Discord shows nothing yet: H7 has no Discord app id. Create an app \
     at https://discord.com/developers/applications, then set its Application ID as \
     client_id in plugins/discord/settings.toml in the H7 folder, the discord plugin's \
     setting (docs/reference/discord.md has the steps).";

/// The app id to use: the plugin's, else [`DEFAULT_CLIENT_ID`].
pub fn client_id(configured: Option<&str>) -> String {
    configured
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .unwrap_or(DEFAULT_CLIENT_ID)
        .to_string()
}

/// Whether `id` can be a Discord app id: 1 to 20 ASCII digits (a
/// snowflake). Anything else, the plugin's or [`Options::client_id`]'s,
/// never reaches a handshake.
pub fn valid_app_id(id: &str) -> bool {
    (1..=20).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_digit())
}

/// What shows on the profile. Texts are cut to Discord's 128 characters
/// (counted as UTF-16 units, as Discord counts them), and one shorter than
/// Discord's 2 is left out.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Activity {
    /// The first line, e.g. the chat's title.
    pub details: Option<String>,
    /// The second line, e.g. `Working · 3 agents`.
    pub state: Option<String>,
    /// Unix time in seconds the elapsed time counts from.
    pub start: Option<u64>,
    /// An asset key of the Discord app, e.g. `h7`.
    pub large_image: Option<String>,
    pub large_text: Option<String>,
    pub small_image: Option<String>,
    pub small_text: Option<String>,
    /// At most two links.
    pub buttons: Vec<Button>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
pub struct Button {
    pub label: String,
    pub url: String,
}

/// `value` cut to at most `max` UTF-16 units, Discord's way of counting:
/// an emoji outside the BMP counts as 2. Never splits a character.
fn cut(value: &str, max: usize) -> String {
    let mut units = 0;
    (value.chars())
        .take_while(|c| {
            units += c.len_utf16();
            units <= max
        })
        .collect()
}

/// `text` without surrounding space, at most `max` UTF-16 units, or `None`
/// when shorter than 2.
fn text(value: &Option<String>, max: usize) -> Option<String> {
    let cut = cut(value.as_deref()?.trim(), max);
    (cut.chars().count() >= 2).then_some(cut)
}

impl Activity {
    /// The activity as `SET_ACTIVITY` wants it.
    pub fn to_discord(&self) -> Value {
        let mut out = json!({});
        if let Some(details) = text(&self.details, 128) {
            out["details"] = json!(details);
        }
        if let Some(state) = text(&self.state, 128) {
            out["state"] = json!(state);
        }
        if let Some(start) = self.start {
            out["timestamps"] = json!({ "start": start.saturating_mul(1000) });
        }
        let mut assets = json!({});
        for (key, value) in [
            ("large_image", &self.large_image),
            ("large_text", &self.large_text),
            ("small_image", &self.small_image),
            ("small_text", &self.small_text),
        ] {
            if let Some(value) = text(value, 128) {
                assets[key] = json!(value);
            }
        }
        if assets.as_object().is_some_and(|a| !a.is_empty()) {
            out["assets"] = assets;
        }
        let buttons: Vec<Value> = (self.buttons.iter())
            .filter(|b| b.url.starts_with("https://") || b.url.starts_with("http://"))
            .filter_map(|b| {
                let label = cut(b.label.trim(), 32);
                (!label.is_empty() && b.url.len() <= 512)
                    .then(|| json!({ "label": label, "url": b.url }))
            })
            .take(2)
            .collect();
        if !buttons.is_empty() {
            out["buttons"] = json!(buttons);
        }
        out
    }
}

/// Where the connection is.
#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    /// No plugin has set an activity yet: nothing connects.
    Unused,
    /// No app id: neither the plugin nor [`Options::client_id`] has one
    /// that [`valid_app_id`] takes.
    NoClientId,
    /// Discord is not running; it is tried again every [`RETRY`].
    Waiting,
    Connected,
    /// Discord refused the app id; it is tried again every [`RETRY`].
    Refused(String),
    /// Nothing to show and no connection: the activity was cleared (or
    /// H7 is stopping), so no try is coming.
    Stopped,
}

impl Status {
    /// The short word plugins see: `unused`, `no_client_id`, `waiting`,
    /// `connected`, `refused` or `stopped`.
    pub fn word(&self) -> &'static str {
        match self {
            Status::Unused => "unused",
            Status::NoClientId => "no_client_id",
            Status::Waiting => "waiting",
            Status::Connected => "connected",
            Status::Refused(_) => "refused",
            Status::Stopped => "stopped",
        }
    }
}

/// How [`Presence`] connects; [`Options::new`] is Discord's.
#[derive(Clone)]
pub struct Options {
    /// The app id when the activity names none ([`Presence::set_as`]),
    /// asked again before each connection. Empty, or not an app id
    /// ([`valid_app_id`]): none.
    pub client_id: Arc<dyn Fn() -> String + Send + Sync>,
    /// Tried in order; the first that answers is used.
    pub endpoints: Vec<PathBuf>,
    pub retry: Duration,
    pub min_interval: Duration,
    /// The process the activity belongs to.
    pub pid: u32,
}

impl Options {
    pub fn new(client_id: Arc<dyn Fn() -> String + Send + Sync>) -> Options {
        Options {
            client_id,
            endpoints: endpoints(),
            retry: RETRY,
            min_interval: MIN_INTERVAL,
            pid: std::process::id(),
        }
    }
}

#[derive(Default)]
struct Shared {
    /// The latest activity asked for; `None` clears.
    wanted: Option<Activity>,
    /// The app id `wanted` is for; `None`: [`Options::client_id`]. Set
    /// with `wanted`, under the same lock, so an activity is never sent
    /// over another app's connection. A clear keeps it, so the clear goes
    /// to the app that shows the card; with nothing to show, no new
    /// connection is made for it.
    app_id: Option<String>,
    /// `wanted` is not on Discord yet.
    dirty: bool,
    /// An activity was set once: connect from now on.
    used: bool,
    stop: bool,
    /// Goes up with every change, so the thread never sleeps through one.
    changes: u64,
    status: Option<Status>,
    /// What Discord said to the last update, if it refused it.
    error: Option<String>,
}

/// The Rich Presence connection; see the crate's documentation.
pub struct Presence {
    shared: Arc<(Mutex<Shared>, Condvar)>,
    client_id: Arc<dyn Fn() -> String + Send + Sync>,
    retry: Duration,
    done: Mutex<Option<Receiver<()>>>,
}

impl Presence {
    /// Starts the thread. It does nothing until the first [`set`](Self::set).
    pub fn start(options: Options) -> Presence {
        let shared: Arc<(Mutex<Shared>, Condvar)> = Arc::default();
        let (done, finished) = mpsc::channel();
        let worker = Arc::clone(&shared);
        let retry = options.retry;
        let client_id = Arc::clone(&options.client_id);
        thread::spawn(move || {
            run(&options, &worker);
            drop(done);
        });
        Presence {
            shared,
            client_id,
            retry,
            done: Mutex::new(Some(finished)),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Shared> {
        self.shared.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn changed(&self, mut shared: MutexGuard<'_, Shared>) {
        shared.changes += 1;
        drop(shared);
        self.shared.1.notify_all();
    }

    /// Shows `activity` with [`Options::client_id`]'s app id, now or as
    /// soon as Discord and the rate limit let.
    pub fn set(&self, activity: Activity) {
        self.set_as(None, activity);
    }

    /// Shows `activity` under the app `app_id` (empty or `None`:
    /// [`Options::client_id`]'s). Another app id than the connection's
    /// reconnects first, at most once every `min_interval`. An app id
    /// that is not 1 to 20 digits ([`valid_app_id`]) drops the update.
    pub fn set_as(&self, app_id: Option<&str>, activity: Activity) {
        let app_id = (app_id.map(str::trim))
            .filter(|id| !id.is_empty())
            .map(String::from);
        if app_id.as_deref().is_some_and(|id| !valid_app_id(id)) {
            return;
        }
        let mut shared = self.lock();
        if shared.stop {
            return;
        }
        shared.used = true;
        if shared.wanted.as_ref() != Some(&activity) || shared.app_id != app_id {
            shared.wanted = Some(activity);
            shared.app_id = app_id;
            shared.dirty = true;
        }
        self.changed(shared);
    }

    /// The app id the next connection uses.
    pub fn app_id(&self) -> String {
        let app_id = self.lock().app_id.clone();
        app_id.unwrap_or_else(|| (self.client_id)())
    }

    /// Clears what shows.
    pub fn clear(&self) {
        let mut shared = self.lock();
        if shared.wanted.take().is_some() {
            shared.dirty = true;
            self.changed(shared);
        }
    }

    pub fn status(&self) -> Status {
        let shared = self.lock();
        match &shared.status {
            Some(status) => status.clone(),
            None if shared.stop => Status::Stopped,
            None => Status::Unused,
        }
    }

    /// Whether an app id is set (the plugin's or [`Options::client_id`]'s)
    /// that can reach a handshake.
    pub fn has_client_id(&self) -> bool {
        valid_app_id(&self.app_id())
    }

    /// One line for `/plugin info`: how to set the app id when none is.
    pub fn describe(&self) -> String {
        if !self.has_client_id() {
            return format!("no Discord app id. {SETUP_HELP}");
        }
        let every = if self.retry >= Duration::from_secs(1) {
            format!("{} s", self.retry.as_secs())
        } else {
            format!("{} ms", self.retry.as_millis())
        };
        let error = self.lock().error.clone();
        let line = match self.status() {
            Status::Unused => "not in use yet: nothing has been shown".to_string(),
            Status::NoClientId => format!("no Discord app id. {SETUP_HELP}"),
            Status::Waiting => format!("Discord is not running; trying every {every}"),
            Status::Connected => "connected to Discord".to_string(),
            Status::Refused(why) => {
                format!("Discord refused the app id ({why}); trying every {every}")
            }
            Status::Stopped => "stopped".to_string(),
        };
        match error {
            Some(error) => format!("{line}; Discord refused the last update: {error}"),
            None => line,
        }
    }

    /// Clears the activity and closes the connection, waiting at most
    /// `wait` for Discord to take it.
    pub fn stop(&self, wait: Duration) {
        let mut shared = self.lock();
        shared.stop = true;
        self.changed(shared);
        let finished = self.done.lock().unwrap_or_else(|p| p.into_inner()).take();
        if let Some(finished) = finished {
            let _ = finished.recv_timeout(wait);
        }
    }
}

impl Drop for Presence {
    fn drop(&mut self) {
        self.stop(Duration::from_secs(1));
    }
}

/// The thread: connects, sends the latest activity no more often than the
/// rate limit lets, and clears it at the end.
fn run(options: &Options, shared: &(Mutex<Shared>, Condvar)) {
    let (lock, wake) = shared;
    let locked = || lock.lock().unwrap_or_else(|p| p.into_inner());
    // The connection, the plugin's app id it is for (`None`: the
    // fallback's) and the app id it shook hands with.
    let mut conn: Option<(ipc::Conn, Option<String>, String)> = None;
    // The app id last tried, connected or not.
    let mut tried: Option<String> = None;
    // Discord refused the last try: another app id is tried before `retry`.
    let mut refused = false;
    // What the last try came to (`Waiting` or `Refused`), shown again
    // when an activity comes back before the next try.
    let mut last_failure: Option<Status> = None;
    // When the last handshake began. One for a new app id waits
    // `min_interval` after it, so plugins that alternate app ids get at
    // most one handshake per interval, never one per event.
    let mut last_try: Option<Instant> = None;
    let mut next_try = Instant::now();
    let mut limiter = Limiter::new(options.min_interval);
    let mut shown = false;
    // When the last update went out; the next check of an idle
    // connection is `retry` after it.
    let mut last_sent = Instant::now();
    loop {
        let (used, seen, asked, wanted) = {
            let s = locked();
            if s.stop {
                break;
            }
            (s.used, s.changes, s.app_id.clone(), s.wanted.is_some())
        };
        let now = Instant::now();
        // How long to sleep, unless something changes.
        let mut sleep = options.retry;
        if used {
            // Asked outside the lock (the callback may take locks of its
            // own), and only once an activity was set.
            let id = (asked.clone()).unwrap_or_else(|| (options.client_id)());
            if !valid_app_id(&id) {
                if let Some((c, ..)) = conn.take() {
                    c.close();
                }
                locked().status = Some(Status::NoClientId);
            } else {
                // The earliest a handshake for a new app id may begin.
                let switch_at = last_try.map_or(now, |t| t + options.min_interval);
                let switching = conn.as_ref().is_some_and(|(.., c)| *c != id);
                if let Some((_, for_asked, _)) = &mut conn
                    && !switching
                {
                    for_asked.clone_from(&asked);
                }
                if switching {
                    // Another app id than the connection's: close it
                    // (Discord drops its card) once a handshake may go.
                    if now >= switch_at {
                        if let Some((c, ..)) = conn.take() {
                            c.close();
                        }
                        next_try = now;
                    }
                }
                // When this app id may shake hands. The one last tried
                // keeps its own deadline (`retry` after a failure, now
                // after a lost connection). A new one never goes before
                // `switch_at`, with or without a connection; after a
                // refusal it goes then, while Discord is not running it
                // also waits for the next try. `next_try` is left alone,
                // so going back to the refused id keeps its backoff.
                let due = if tried.as_deref() == Some(id.as_str()) {
                    next_try
                } else if refused {
                    switch_at
                } else {
                    next_try.max(switch_at)
                };
                if conn.is_none() {
                    let mut s = locked();
                    if !wanted {
                        // Nothing to show and, without a connection,
                        // nothing shown: there is nothing to connect for,
                        // and no try is coming. `None`: a first set and
                        // its clear came before this thread saw either.
                        if matches!(
                            s.status,
                            None | Some(Status::Connected | Status::Waiting | Status::Refused(_))
                        ) {
                            s.status = Some(Status::Stopped);
                        }
                    } else if s.status == Some(Status::Stopped)
                        && let Some(failure) = &last_failure
                    {
                        // Shown again before the next try: say how the
                        // last one went.
                        s.status = Some(failure.clone());
                    }
                }
                if conn.is_none() && wanted && now >= due {
                    // Cleared while the app id was asked: nothing to
                    // connect for. The next round says so.
                    if locked().wanted.is_none() {
                        continue;
                    }
                    tried = Some(id.clone());
                    last_try = Some(now);
                    refused = false;
                    let status = match ipc::Conn::connect(&options.endpoints, &id) {
                        Ok(c) => {
                            conn = Some((c, asked.clone(), id.clone()));
                            last_failure = None;
                            shown = false;
                            locked().dirty = true;
                            Status::Connected
                        }
                        Err(Failure::NotRunning) => Status::Waiting,
                        Err(Failure::Refused(why)) => {
                            refused = true;
                            Status::Refused(why)
                        }
                    };
                    if conn.is_none() {
                        next_try = now + options.retry;
                        last_failure = Some(status.clone());
                    }
                    locked().status = Some(status);
                }
                match &mut conn {
                    None if wanted => sleep = due.saturating_duration_since(Instant::now()),
                    None => {}
                    // Not switched yet: nothing goes over the old app's
                    // connection.
                    Some((_, _, connected)) if *connected != id => {
                        sleep = switch_at.saturating_duration_since(Instant::now());
                    }
                    Some((c, for_asked, _)) => {
                        let mut s = locked();
                        // Stopped or the app id changed since they were
                        // read (during the handshake, say): stop() may
                        // have returned already, or this connection may
                        // be the old app's. The next round sees which.
                        if s.stop || s.app_id != *for_asked {
                            continue;
                        }
                        // Discord that quits or restarts closes the
                        // connection without a word, and an unchanged
                        // activity is never sent: send it again every
                        // `retry`, so a dead connection is found and the
                        // card comes back.
                        if !s.dirty && s.wanted.is_some() {
                            let due = last_sent + options.retry;
                            let now = Instant::now();
                            if now >= due {
                                s.dirty = true;
                            } else {
                                sleep = due - now;
                            }
                        }
                        if s.dirty {
                            let ready = limiter.ready();
                            let now = Instant::now();
                            match ready.filter(|&t| t > now) {
                                Some(t) => sleep = t - now,
                                None => {
                                    let wanted = s.wanted.clone();
                                    s.dirty = false;
                                    drop(s);
                                    let mut cleared = false;
                                    // Each update counts once it goes
                                    // out, answered or not: one whose
                                    // reply never comes still reached
                                    // Discord, and the next connection
                                    // must wait for it too.
                                    last_sent = Instant::now();
                                    limiter.sent(last_sent);
                                    let sent = c
                                        .set_activity(options.pid, wanted.as_ref())
                                        .and_then(|error| {
                                            if error.is_none() || wanted.is_none() {
                                                return Ok(error);
                                            }
                                            // Discord refused it and keeps
                                            // the last card it took, which
                                            // is stale now: clear it.
                                            last_sent = Instant::now();
                                            limiter.sent(last_sent);
                                            c.set_activity(options.pid, None)?;
                                            cleared = true;
                                            Ok(error)
                                        });
                                    match sent {
                                        Ok(error) => {
                                            shown = wanted.is_some() && !cleared;
                                            locked().error = error;
                                        }
                                        Err(_) => {
                                            // Discord went away: look for it
                                            // again now, and send the latest.
                                            conn = None;
                                            next_try = Instant::now();
                                            let mut s = locked();
                                            s.dirty = true;
                                            s.status = Some(Status::Waiting);
                                        }
                                    }
                                    continue;
                                }
                            }
                        }
                    }
                }
            }
        }
        let s = locked();
        if s.changes == seen && !s.stop {
            let _ = wake.wait_timeout(s, sleep.max(Duration::from_millis(1)));
        }
    }
    if let Some((mut c, ..)) = conn {
        if shown {
            let _ = c.set_activity(options.pid, None);
        }
        c.close();
    }
    let mut s = locked();
    s.status = Some(Status::Stopped);
}

#[cfg(test)]
mod tests {
    use super::*;

    // A fake clock: each quick set goes out as soon as the limiter lets it.
    #[test]
    fn six_quick_sets_never_put_five_in_twenty_seconds() {
        let start = Instant::now();
        let mut limiter = Limiter::new(MIN_INTERVAL);
        let mut sends = Vec::new();
        for i in 0..6u64 {
            let asked = start + Duration::from_millis(100 * i);
            let at = limiter.ready().map_or(asked, |ready| ready.max(asked));
            limiter.sent(at);
            sends.push(at);
        }
        for pair in sends.windows(2) {
            assert!(pair[1] - pair[0] >= MIN_INTERVAL, "{sends:?}");
        }
        // Any five sends span at least 20 s: never five in 20 s.
        for five in sends.windows(BUDGET + 1) {
            assert!(
                five[BUDGET] - five[0] >= Duration::from_secs(20),
                "{sends:?}"
            );
        }
        assert_eq!(sends[5] - sends[0], Duration::from_secs(25));
    }

    // The budget alone holds when sends were spaced wider than the interval.
    #[test]
    fn the_budget_counts_the_last_four_sends() {
        let start = Instant::now();
        let mut limiter = Limiter::new(Duration::from_secs(5));
        assert_eq!(limiter.ready(), None);
        for secs in [0, 5, 10, 15] {
            limiter.sent(start + Duration::from_secs(secs));
        }
        assert_eq!(limiter.ready(), Some(start + Duration::from_secs(20)));
        limiter.sent(start + Duration::from_secs(30));
        assert_eq!(limiter.ready(), Some(start + Duration::from_secs(35)));
    }

    // A first set and its clear, both before the thread looks: nothing
    // was shown and no try is coming, so the status is Stopped, not
    // Unused ("nothing has been shown yet").
    #[test]
    fn a_set_and_clear_seen_together_say_stopped() {
        let shared: Arc<(Mutex<Shared>, Condvar)> = Arc::new((
            Mutex::new(Shared {
                used: true,
                ..Shared::default()
            }),
            Condvar::new(),
        ));
        let mut options = Options::new(Arc::new(|| DEFAULT_CLIENT_ID.to_string()));
        options.endpoints = vec![std::env::temp_dir().join("h7-test-no-discord-here")];
        let worker = Arc::clone(&shared);
        let thread = thread::spawn(move || run(&options, &worker));
        let start = Instant::now();
        let status = loop {
            if let Some(status) = shared.0.lock().unwrap().status.clone() {
                break status;
            }
            assert!(start.elapsed() < Duration::from_secs(10), "no status");
            thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(status, Status::Stopped);
        shared.0.lock().unwrap().stop = true;
        shared.1.notify_all();
        thread.join().unwrap();
    }

    #[test]
    fn an_app_id_is_one_to_twenty_digits() {
        assert!(valid_app_id("1"));
        assert!(valid_app_id(DEFAULT_CLIENT_ID));
        assert!(valid_app_id(&"9".repeat(20)));
        for bad in [
            "",
            "12a",
            "-1",
            "1 2",
            "\u{0661}",
            "1\n",
            "9".repeat(21).as_str(),
        ] {
            assert!(!valid_app_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn the_app_id_is_the_plugins_else_the_default() {
        assert_eq!(client_id(Some(" 1234 ")), "1234");
        assert_eq!(client_id(Some("")), DEFAULT_CLIENT_ID);
        assert_eq!(client_id(None), "1582945260609474593");
    }

    #[test]
    fn an_activity_becomes_discords_shape_within_its_limits() {
        let activity = Activity {
            details: Some("x".repeat(200)),
            state: Some("Working · 3 agents".into()),
            start: Some(1_700_000_000),
            large_image: Some("h7".into()),
            large_text: Some("h7.dev".into()),
            small_image: Some("o".into()),
            small_text: None,
            buttons: vec![
                Button {
                    label: "Site".into(),
                    url: "https://h7.adam.lol".into(),
                },
                Button {
                    label: "Bad".into(),
                    url: "javascript:alert(1)".into(),
                },
            ],
        };
        let out = activity.to_discord();
        assert_eq!(out["details"].as_str().unwrap().chars().count(), 128);
        assert_eq!(out["state"], "Working · 3 agents");
        assert_eq!(out["timestamps"]["start"], 1_700_000_000_000u64);
        assert_eq!(
            out["assets"],
            json!({"large_image": "h7", "large_text": "h7.dev"})
        );
        assert_eq!(
            out["buttons"],
            json!([{"label": "Site", "url": "https://h7.adam.lol"}])
        );
        assert_eq!(Activity::default().to_discord(), json!({}));
    }

    // Discord counts UTF-16 units: an emoji outside the BMP is 2 of them.
    #[test]
    fn texts_are_cut_to_128_utf16_units_without_splitting_an_emoji() {
        let activity = Activity {
            details: Some(format!("Working on a{} · h7", "\u{1F600}".repeat(100))),
            state: Some("\u{1F600}".repeat(70)),
            buttons: vec![Button {
                label: "\u{1F600}".repeat(20),
                url: "https://h7.adam.lol".into(),
            }],
            ..Activity::default()
        };
        let out = activity.to_discord();
        let units = |v: &Value| v.as_str().unwrap().encode_utf16().count();
        // "Working on a" is 12 units; 58 emoji fill 116 more, a 59th is 130.
        assert_eq!(units(&out["details"]), 128);
        assert!(out["details"].as_str().unwrap().ends_with('\u{1F600}'));
        assert_eq!(units(&out["state"]), 128);
        assert_eq!(units(&out["buttons"][0]["label"]), 32);

        let odd = Activity {
            details: Some(format!("a{}", "\u{1F600}".repeat(100))),
            ..Activity::default()
        };
        assert_eq!(units(&odd.to_discord()["details"]), 127);
    }
}
