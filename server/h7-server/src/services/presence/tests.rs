#![allow(clippy::unwrap_used)]

use std::sync::Mutex;
use std::time::Duration;

use super::*;
use crate::services::FakeClock;
use crate::services::api::{BAD_ARGUMENT, SCOPE_DENIED};

/// A provider that keeps what it was told to show, with any app id
/// starting `fake:`.
struct Fake {
    shown: Mutex<Vec<Option<Activity>>>,
    word: Mutex<String>,
}

impl Fake {
    fn new() -> Arc<Fake> {
        Arc::new(Fake {
            shown: Mutex::default(),
            word: Mutex::new("unused".into()),
        })
    }

    /// What was sent, `-` for a clear, else `details@app_id`.
    fn sent(&self) -> Vec<String> {
        (self.shown.lock().unwrap().iter())
            .map(|a| match a {
                None => "-".to_string(),
                Some(a) => format!(
                    "{}@{}",
                    a.details.as_deref().unwrap_or(""),
                    a.app_id.as_deref().unwrap_or("h7")
                ),
            })
            .collect()
    }
}

impl PresenceProvider for Fake {
    fn set(&self, activity: Activity) {
        self.shown.lock().unwrap().push(Some(activity));
    }

    fn clear(&self) {
        self.shown.lock().unwrap().push(None);
    }

    fn word(&self) -> String {
        self.word.lock().unwrap().clone()
    }

    fn describe(&self) -> String {
        format!("fake is {}", self.word())
    }

    fn check_app_id(&self, id: &str) -> Result<(), String> {
        if id.starts_with("fake:") {
            Ok(())
        } else {
            Err("must start with fake:".into())
        }
    }

    fn stop(&self, _wait: Duration) {}
}

struct Kit {
    svc: PresenceService,
    fake: Arc<Fake>,
    clock: FakeClock,
    lua: Lua,
}

fn discord() -> Grant {
    Grant::new("demo").with_param(SERVICE, "providers", &["discord"])
}

fn kit() -> Kit {
    let fake = Fake::new();
    let clock = FakeClock::at(10_000);
    let provider: Arc<dyn PresenceProvider> = fake.clone();
    let svc = PresenceService::new(
        Arc::new(clock.clone()),
        vec![("discord".to_string(), provider)],
    );
    let kit = Kit {
        svc,
        fake,
        clock,
        lua: Lua::new(),
    };
    kit.expose("Presence", &discord());
    kit
}

impl Kit {
    /// `Presence` (or `name`) as a global for `grant`.
    fn expose(&self, name: &str, grant: &Grant) {
        let t = self.lua.create_table().unwrap();
        let (h, g) = (self.svc.clone(), grant.clone());
        let connect = self
            .lua
            .create_function(move |lua, (_this, opts): (Value, Table)| h.connect(lua, &g, opts))
            .unwrap();
        t.set("Connect", connect).unwrap();
        self.lua.globals().set(name, t).unwrap();
    }

    fn run(&self, code: &str) {
        self.lua.load(code).exec().unwrap();
    }

    fn eval<T: mlua::FromLua>(&self, code: &str) -> T {
        self.lua.load(code).eval().unwrap()
    }

    fn error(&self, code: &str) -> String {
        self.lua.load(code).exec().unwrap_err().to_string()
    }
}

#[test]
fn connect_needs_the_provider_in_the_providers_parameter() {
    let k = kit();
    k.expose("Undeclared", &Grant::new("demo"));
    let none = k.error("Undeclared:Connect({Provider = 'discord'})");
    assert!(none.contains(SCOPE_DENIED), "{none}");
    k.expose(
        "Other",
        &Grant::new("demo").with_param(SERVICE, "providers", &["slack"]),
    );
    let other = k.error("Other:Connect({Provider = 'discord'})");
    assert!(other.contains(SCOPE_DENIED), "{other}");
    assert!(other.contains("providers"), "{other}");
    k.run("c = Presence:Connect({Provider = 'discord'})");
    let unknown = k.error("Presence:Connect({Provider = 'teams'})");
    assert!(unknown.contains(BAD_ARGUMENT), "{unknown}");
}

#[test]
fn the_app_id_is_the_providers_to_check_and_empty_means_h7s_own() {
    let k = kit();
    let bad = k.error("Presence:Connect({Provider = 'discord', AppId = '1234'})");
    assert!(bad.contains(BAD_ARGUMENT), "{bad}");
    assert!(bad.contains("AppId must start with fake:"), "{bad}");
    k.run(
        "a = Presence:Connect({Provider = 'discord', AppId = ' fake:1 '})
         a:Set({Details = 'Working'})",
    );
    assert_eq!(k.fake.sent(), ["Working@fake:1"]);
    k.clock.advance(UPDATE_GAP_MS);
    // Another plugin with no app id shows under H7's own.
    k.expose(
        "Other",
        &Grant::new("other").with_param(SERVICE, "providers", &["discord"]),
    );
    k.run(
        "b = Other:Connect({Provider = 'discord', AppId = ''})
         b:Set({Details = 'Own'})",
    );
    assert_eq!(k.fake.sent(), ["Working@fake:1", "Own@h7"]);
}

#[test]
fn an_activity_carries_every_field_and_refuses_unknown_ones() {
    let k = kit();
    k.run(
        "c = Presence:Connect({Provider = 'discord'})
         c:Set({Details = 'd', State = 's', Start = 1700000000, LargeImage = 'li',
                LargeText = 'lt', SmallImage = 'si', SmallText = 'st'})",
    );
    let shown = k.fake.shown.lock().unwrap().clone();
    let want = Activity {
        details: Some("d".into()),
        state: Some("s".into()),
        start: Some(1_700_000_000),
        large_image: Some("li".into()),
        large_text: Some("lt".into()),
        small_image: Some("si".into()),
        small_text: Some("st".into()),
        ..Activity::default()
    };
    assert_eq!(shown, [Some(want)]);
    let typo = k.error("c:Set({details = 'v1 name'})");
    assert!(
        typo.contains(BAD_ARGUMENT) && typo.contains("details"),
        "{typo}"
    );
    let start = k.error("c:Set({Start = -5})");
    assert!(
        start.contains(BAD_ARGUMENT) && start.contains("Start"),
        "{start}"
    );
}

#[test]
fn at_most_one_update_every_four_seconds_and_the_latest_wins() {
    let k = kit();
    k.run(
        "c = Presence:Connect({Provider = 'discord'})
         c:Set({Details = 'one'})
         c:Set({Details = 'two'})
         c:Set({Details = 'three'})",
    );
    assert_eq!(k.fake.sent(), ["one@h7"]);
    k.clock.advance(UPDATE_GAP_MS - 1);
    k.svc.tick();
    assert_eq!(k.fake.sent(), ["one@h7"]);
    k.clock.advance(1);
    k.svc.tick();
    assert_eq!(k.fake.sent(), ["one@h7", "three@h7"]);
    // Nothing new: nothing sent.
    k.clock.advance(UPDATE_GAP_MS);
    k.svc.tick();
    k.run("c:Set({Details = 'three'})");
    assert_eq!(k.fake.sent(), ["one@h7", "three@h7"]);
    // A change undone within the gap sends nothing either.
    k.run("c:Set({Details = 'four'})");
    k.run("c:Set({Details = 'five'}); c:Set({Details = 'four'})");
    k.clock.advance(UPDATE_GAP_MS);
    k.svc.tick();
    assert_eq!(k.fake.sent(), ["one@h7", "three@h7", "four@h7"]);
}

#[test]
fn one_activity_per_plugin_the_latest_set_shows_and_clear_falls_back() {
    let k = kit();
    k.expose(
        "Other",
        &Grant::new("other").with_param(SERVICE, "providers", &["discord"]),
    );
    let step = |code: &str| {
        k.run(code);
        k.clock.advance(UPDATE_GAP_MS);
        k.svc.tick();
    };
    step("a = Presence:Connect({Provider = 'discord'}); a:Set({Details = 'A'})");
    step("b = Other:Connect({Provider = 'discord'}); b:Set({Details = 'B'})");
    step("b:Clear()");
    step("a:Clear()");
    assert_eq!(k.fake.sent(), ["A@h7", "B@h7", "A@h7", "-"]);
    // Unload removes what a plugin showed.
    step("b:Set({Details = 'B2'})");
    k.svc.unload("other");
    k.clock.advance(UPDATE_GAP_MS);
    k.svc.tick();
    assert_eq!(k.fake.sent(), ["A@h7", "B@h7", "A@h7", "-", "B2@h7", "-"]);
}

#[test]
fn remove_and_a_second_connect_retire_the_old_connection() {
    let k = kit();
    let step = |code: &str| {
        k.run(code);
        k.clock.advance(UPDATE_GAP_MS);
        k.svc.tick();
    };
    step("a = Presence:Connect({Provider = 'discord'}); a:Set({Details = 'A'})");
    // The second replaces the first: what the first showed goes.
    step("b = Presence:Connect({Provider = 'discord', AppId = 'fake:2'})");
    step("a:Set({Details = 'stale'})");
    step("b:Set({Details = 'B'})");
    step("b:Remove(); b:Set({Details = 'after'})");
    assert_eq!(k.fake.sent(), ["A@h7", "-", "B@fake:2", "-"]);
}

#[test]
fn a_second_connect_inside_the_gap_clears_the_old_activity_at_the_next_tick() {
    let k = kit();
    k.run("a = Presence:Connect({Provider = 'discord'}); a:Set({Details = 'A'})");
    assert_eq!(k.fake.sent(), ["A@h7"]);
    k.clock.advance(1_000);
    k.run("b = Presence:Connect({Provider = 'discord'}); a:Set({Details = 'stale'})");
    assert_eq!(k.fake.sent(), ["A@h7"]);
    k.clock.advance(UPDATE_GAP_MS - 1_001);
    k.svc.tick();
    assert_eq!(k.fake.sent(), ["A@h7"]);
    k.clock.advance(1);
    k.svc.tick();
    assert_eq!(k.fake.sent(), ["A@h7", "-"]);
}

#[test]
fn status_maps_the_providers_word() {
    let k = kit();
    k.run("c = Presence:Connect({Provider = 'discord'})");
    for (word, state) in [
        ("unused", "off"),
        ("waiting", "connecting"),
        ("connected", "connected"),
        ("no_client_id", "unavailable"),
        ("refused", "unavailable"),
        ("stopped", "off"),
        ("off", "unavailable"),
    ] {
        *k.fake.word.lock().unwrap() = word.into();
        let got: String = k.eval("local s = c.Status:Get(); return s.State .. ' / ' .. s.Detail");
        assert_eq!(got, format!("{state} / fake is {word}"));
    }
}
