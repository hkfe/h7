//! The `presence` permission: one [`PresenceProvider`] for the server
//! (Discord today), shown through plugins that declare
//! `--! permissions: presence` once the user lets them.
//!
//! Plugins and h7-lua see only the provider-neutral trait; h7-discord is
//! wired here and nowhere else (check-deps R11). The app id is the
//! plugin's (`app_id` in `h7.presence.set`), else the provider's own: core
//! reads no plugin setting. When the active discord plugin is older than
//! 0.3.1, which does not pass its `client_id`, `/plugin info discord` and
//! `server.log` say so: a user's own app would silently become H7's.
//!
//! Built without the `discord` feature, the provider is `Off`: plugins
//! may still call `h7.presence`, and nothing is shown.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use h7_core::Core;
use h7_lua::{Activity, PluginId, PresenceAccess};

use crate::plugins::Grants;

/// Where what the user does in H7 shows: a chat app's profile.
pub trait PresenceProvider: Send + Sync {
    /// Shows `activity` (with its app id), now or as soon as the provider
    /// lets.
    fn set(&self, activity: Activity);
    /// Clears what shows.
    fn clear(&self);
    /// The short word plugins see in `h7.presence.status()`.
    fn word(&self) -> String;
    /// One line for `/plugin info` and `h7.presence.status()`.
    fn describe(&self) -> String;
    /// Whether this provider takes `id` (trimmed, not empty) as an app id;
    /// `Err` says what it takes, after "app_id ": `must be ...`.
    fn check_app_id(&self, id: &str) -> Result<(), String>;
    /// Clears and lets go before H7 exits, waiting at most `wait`.
    fn stop(&self, wait: Duration);
}

/// No provider: what plugins show goes nowhere.
#[cfg(any(test, not(feature = "discord")))]
pub struct Off;

#[cfg(any(test, not(feature = "discord")))]
impl PresenceProvider for Off {
    fn set(&self, _activity: Activity) {}

    fn clear(&self) {}

    fn word(&self) -> String {
        "off".into()
    }

    fn describe(&self) -> String {
        "this H7 is built without Discord".into()
    }

    fn check_app_id(&self, _id: &str) -> Result<(), String> {
        Ok(())
    }

    fn stop(&self, _wait: Duration) {}
}

/// Built without Discord: nothing to start.
#[cfg(not(feature = "discord"))]
pub fn start(_core: &Arc<Core>) -> Arc<dyn PresenceProvider> {
    Arc::new(Off)
}

/// Starts the Discord provider's thread; it connects once a plugin shows
/// something.
#[cfg(feature = "discord")]
pub fn start(core: &Arc<Core>) -> Arc<dyn PresenceProvider> {
    let endpoints = std::env::var_os(discord::IPC_ENV)
        .filter(|v| !v.is_empty())
        .map(|paths| std::env::split_paths(&paths).collect());
    if let Some(advice) = old_discord(core.h7_home()) {
        crate::log::write(format!("presence: {advice}"));
    }
    let interval = discord::interval_from(std::env::var(discord::INTERVAL_ENV).ok());
    Arc::new(discord::Discord::start(endpoints, interval))
}

/// Said when the active discord plugin is older than 0.3.1. Core reads
/// no plugin setting, so it cannot tell whether a `client_id` is set.
pub const OLD_DISCORD: &str = "the discord plugin is older than 0.3.1 and does not \
     pass its client_id: if you set one, H7's own app shows instead; update the plugin \
     (h7 plugin update discord)";

/// Said when a loose `scripts/discord.luau` loads while a `discord/`
/// plugin folder is there too: the file replaces the folder, so updating
/// the plugin does not change what loads.
pub const LOOSE_DISCORD: &str = "a loose scripts/discord.luau loads instead of the \
     discord plugin folder, so updating the plugin does not change what loads; remove \
     that file if you want the discord plugin to load";

/// What to tell the user about the discord plugin that loads from
/// `<home>/scripts`: [`OLD_DISCORD`] when it is older than 0.3.1, or
/// [`LOOSE_DISCORD`] when a loose `discord.luau` replaces a `discord/`
/// folder, as the loader does. Nothing while `plugins.disabled` turns it
/// off. Names match exactly, as the loader's do, even where the file
/// system ignores case.
pub fn old_discord(home: &Path) -> Option<&'static str> {
    // `dir/name`, named exactly so.
    let named = |dir: &Path, name: &str| {
        (std::fs::read_dir(dir).into_iter().flatten())
            .filter_map(Result::ok)
            .find(|e| e.file_name() == name)
            .map(|e| e.path())
    };
    let scripts = home.join("scripts");
    // The loader takes a folder only with an entry named init.luau.
    let folder = named(&scripts, "discord")
        .filter(|f| named(f, "init.luau").is_some_and(|p| p.is_file()))?;
    let disabled = crate::plugins::disabled_in(home).unwrap_or_default();
    // As the loader does: `discord.luau` turns it off too.
    if (disabled.iter()).any(|n| n.strip_suffix(".luau").unwrap_or(n) == "discord") {
        return None;
    }
    if named(&scripts, "discord.luau").is_some_and(|p| p.is_file()) {
        return Some(LOOSE_DISCORD);
    }
    let old = match h7_manifest::parse_dir(&folder) {
        Ok(m) if m.schema >= 2 => (m.version.major, m.version.minor, m.version.patch) < (0, 3, 1),
        // A plugin without plugin.toml is older still.
        _ => true,
    };
    old.then_some(OLD_DISCORD)
}

/// What plugins get: H7's default plugins may show an activity; others
/// once the user said so.
pub fn access(grants: &Grants, provider: &Arc<dyn PresenceProvider>) -> PresenceAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let allowed = move |id: &PluginId| a.allowed(id, "presence");
    let allow = move |id: &PluginId| b.allow(id, "presence", "show what you do in H7");
    let p = Arc::clone(provider);
    let set = move |activity: Option<Activity>| match activity {
        Some(activity) => p.set(activity),
        None => p.clear(),
    };
    let p = Arc::clone(provider);
    let status = move || (p.word(), p.describe());
    let p = Arc::clone(provider);
    let check_app_id = move |id: &str| p.check_app_id(id);
    PresenceAccess {
        allowed: Arc::new(allowed),
        allow: Arc::new(allow),
        set: Arc::new(set),
        status: Arc::new(status),
        check_app_id: Arc::new(check_app_id),
    }
}

/// Discord Rich Presence ([`h7_discord::Presence`]) as a
/// [`PresenceProvider`].
#[cfg(feature = "discord")]
mod discord {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use h7_discord::{Options, Presence};
    use h7_lua::Activity;

    use super::PresenceProvider;

    /// Where to look for Discord instead of its own pipes or sockets:
    /// paths separated as in `PATH`. For tests, which must never reach a
    /// real Discord.
    pub const IPC_ENV: &str = "H7_DISCORD_IPC";

    /// Overrides [`h7_discord::MIN_INTERVAL`] between two updates, in
    /// milliseconds; for tests, which would otherwise wait 5 s an update.
    pub const INTERVAL_ENV: &str = "H7_DISCORD_INTERVAL_MS";

    /// The test override in `ms`, never under
    /// [`crate::hub::MIN_OVERRIDE`]; `None`: Discord's own pace.
    pub fn interval_from(ms: Option<String>) -> Option<Duration> {
        (ms.and_then(|ms| ms.trim().parse().ok()))
            .map(|ms: u64| Duration::from_millis(ms).max(crate::hub::MIN_OVERRIDE))
    }

    pub struct Discord {
        presence: Presence,
    }

    impl Discord {
        /// `endpoints`: where to look for Discord; `None`: its own places.
        /// `interval`: the least time between two updates; `None`:
        /// [`h7_discord::MIN_INTERVAL`].
        pub fn start(endpoints: Option<Vec<PathBuf>>, interval: Option<Duration>) -> Discord {
            // H7's own app, for an activity that names none.
            let mut options = Options::new(Arc::new(|| h7_discord::client_id(None)));
            if let Some(endpoints) = endpoints {
                options.endpoints = endpoints;
            }
            if let Some(interval) = interval {
                options.min_interval = interval;
            }
            Discord {
                presence: Presence::start(options),
            }
        }

        /// The app id the next connection uses.
        #[cfg(test)]
        pub fn app_id(&self) -> String {
            self.presence.app_id()
        }
    }

    impl PresenceProvider for Discord {
        fn set(&self, activity: Activity) {
            // The app id goes with the activity, so it is never shown
            // under another app.
            let app_id = activity.app_id.as_deref();
            self.presence.set_as(
                app_id,
                h7_discord::Activity {
                    details: activity.details,
                    state: activity.state,
                    start: activity.start,
                    large_image: activity.large_image,
                    large_text: activity.large_text,
                    small_image: activity.small_image,
                    small_text: activity.small_text,
                    buttons: (activity.buttons.into_iter())
                        .map(|b| h7_discord::Button {
                            label: b.label,
                            url: b.url,
                        })
                        .collect(),
                },
            );
        }

        fn clear(&self) {
            self.presence.clear();
        }

        fn word(&self) -> String {
            self.presence.status().word().to_string()
        }

        fn describe(&self) -> String {
            self.presence.describe()
        }

        fn check_app_id(&self, id: &str) -> Result<(), String> {
            if h7_discord::valid_app_id(id) {
                return Ok(());
            }
            let shown: String = id.chars().take(24).collect();
            Err(format!("must be 1 to 20 digits, not {shown:?}"))
        }

        fn stop(&self, wait: Duration) {
            self.presence.stop(wait);
        }
    }
}

/// The extra line `/plugin info <name>` shows for an installed plugin that
/// declares `presence`: how the Discord connection is, or how to set the
/// app id; for an old discord plugin, [`OLD_DISCORD`] too.
pub fn info_line(home: &Path, name: &str, describe: impl FnOnce() -> String) -> Option<String> {
    let old = (cfg!(feature = "discord") && name == "discord")
        .then(|| old_discord(home))
        .flatten();
    let describe = || {
        let line = describe();
        match old {
            Some(advice) => format!("{line}; {advice}"),
            None => line,
        }
    };
    let scripts = home.join("scripts");
    // A schema-2 plugin declares it in its plugin.toml.
    if let Ok(m) = h7_manifest::parse_dir(&scripts.join(name))
        && m.schema >= 2
    {
        return (m.permissions.has("presence")).then(|| format!("  presence:    {}", describe()));
    }
    let code = std::fs::read_to_string(scripts.join(name).join("init.luau"))
        .or_else(|_| std::fs::read_to_string(scripts.join(format!("{name}.luau"))))
        .ok()?;
    h7_lua::declared(&code)
        .contains("presence")
        .then(|| format!("  presence:    {}", describe()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_core::Core;

    #[test]
    fn plugin_info_says_how_discord_is_for_a_plugin_that_declares_presence() {
        let home = tempfile::tempdir().unwrap();
        let scripts = home.path().join("scripts");
        std::fs::create_dir_all(scripts.join("rpc")).unwrap();
        std::fs::write(
            scripts.join("rpc/init.luau"),
            "--! permissions: presence\nreturn nil\n",
        )
        .unwrap();
        std::fs::write(scripts.join("plain.luau"), "return nil\n").unwrap();
        assert_eq!(
            info_line(home.path(), "rpc", || "connected to Discord".into()),
            Some("  presence:    connected to Discord".into())
        );
        assert_eq!(info_line(home.path(), "plain", || unreachable!()), None);
        assert_eq!(info_line(home.path(), "missing", || unreachable!()), None);
        // A schema-2 plugin: its plugin.toml says, not its --! lines.
        let manifest = |permissions: &str| {
            format!(
                "schema = 2\nname = \"rpc\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n\n[permissions]\n{permissions}\n"
            )
        };
        let toml = scripts.join("rpc/plugin.toml");
        std::fs::write(&toml, manifest("presence = \"shows your work\"")).unwrap();
        std::fs::write(scripts.join("rpc/init.luau"), "return nil\n").unwrap();
        assert_eq!(
            info_line(home.path(), "rpc", || "connected to Discord".into()),
            Some("  presence:    connected to Discord".into())
        );
        std::fs::write(&toml, manifest("model = true")).unwrap();
        std::fs::write(
            scripts.join("rpc/init.luau"),
            "--! permissions: presence\nreturn nil\n",
        )
        .unwrap();
        assert_eq!(info_line(home.path(), "rpc", || unreachable!()), None);
    }

    /// A stand-in provider whose app ids are any text: what was shown.
    #[derive(Default)]
    struct Fake {
        shown: std::sync::Mutex<Vec<Option<Activity>>>,
    }

    impl PresenceProvider for Fake {
        fn set(&self, activity: Activity) {
            self.shown.lock().unwrap().push(Some(activity));
        }

        fn clear(&self) {
            self.shown.lock().unwrap().push(None);
        }

        fn word(&self) -> String {
            "connected".into()
        }

        fn describe(&self) -> String {
            "connected to Fake".into()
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

    // A plugin's `h7.presence.set` in Luau reaches the fake: its app ids
    // are the fake's to check, not Discord's.
    #[test]
    fn plugins_reach_any_provider_through_the_neutral_trait() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("h7");
        let scripts = home.join("scripts");
        std::fs::create_dir_all(&scripts).unwrap();
        std::fs::write(
            scripts.join("rpc.luau"),
            r#"--! permissions: presence
h7.command("show", "Show", function(args, ctx)
  if args == "" then
    h7.presence.clear()
  else
    h7.presence.set({ details = "Working", app_id = args })
  end
end)
h7.command("where", "Status", function(args, ctx)
  local s = h7.presence.status()
  ctx.notify(s.state .. ": " .. s.text)
end)"#,
        )
        .unwrap();
        let core = Arc::new(
            Core::new(
                home,
                dir.path().join("claude"),
                Arc::new(crate::backends::Drivers),
            )
            .unwrap(),
        );
        let grants = Grants::new(&core, &crate::plugins::DefaultCache::default());
        let fake = Arc::new(Fake::default());
        let provider: Arc<dyn PresenceProvider> = fake.clone();
        let mut access = access(&grants, &provider);
        // The user said yes.
        access.allowed = Arc::new(|_: &h7_lua::PluginId| true);
        let mut lua = h7_lua::Scripts::load_with(h7_lua::Setup {
            dirs: vec![scripts],
            presence: Some(access),
            ..h7_lua::Setup::default()
        });
        let text = |lua: &mut h7_lua::Scripts| {
            (lua.take_output().into_iter())
                .filter_map(|u| match u.piece {
                    h7_lua::UiPiece::Notice { text, .. } => Some(text),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        assert!(lua.run_command("show", "fake:1x", None));
        assert!(lua.run_command("show", "1234", None));
        let refused = text(&mut lua);
        assert!(
            refused
                .iter()
                .any(|t| t.contains("app_id must start with fake:")),
            "{refused:?}"
        );
        assert!(lua.run_command("show", "", None));
        let card = Activity {
            details: Some("Working".into()),
            app_id: Some("fake:1x".into()),
            ..Activity::default()
        };
        assert_eq!(*fake.shown.lock().unwrap(), [Some(card), None]);
        assert!(lua.run_command("where", "", None));
        assert_eq!(text(&mut lua), ["connected: connected to Fake"]);
        let off: Arc<dyn PresenceProvider> = Arc::new(Off);
        assert_eq!((super::access(&grants, &off).status)().0, "off");
    }

    #[cfg(feature = "discord")]
    #[test]
    fn a_test_interval_has_a_floor_and_a_bad_one_is_discords_own() {
        use std::time::Duration;
        assert_eq!(discord::interval_from(None), None);
        assert_eq!(discord::interval_from(Some("soon".into())), None);
        assert_eq!(
            discord::interval_from(Some(" 250 ".into())),
            Some(Duration::from_millis(250))
        );
        assert_eq!(
            discord::interval_from(Some("0".into())),
            Some(crate::hub::MIN_OVERRIDE)
        );
    }

    #[cfg(feature = "discord")]
    #[test]
    fn discord_connects_with_the_plugins_app_id_and_reads_no_config() {
        let nowhere = std::env::temp_dir().join("h7-test-no-discord-here");
        let discord = discord::Discord::start(Some(vec![nowhere]), None);
        assert_eq!(discord.app_id(), h7_discord::DEFAULT_CLIENT_ID);
        discord.set(Activity {
            details: Some("Working".into()),
            app_id: Some("1234".into()),
            ..Activity::default()
        });
        assert_eq!(discord.app_id(), "1234");
        // A plugin that passes none gets H7's own again.
        discord.set(Activity::default());
        assert_eq!(discord.app_id(), h7_discord::DEFAULT_CLIENT_ID);
        // Discord's app ids are 1 to 20 digits.
        assert_eq!(discord.check_app_id("1234"), Ok(()));
        assert_eq!(
            discord.check_app_id("12a"),
            Err("must be 1 to 20 digits, not \"12a\"".into())
        );
        discord.stop(Duration::from_secs(1));
    }

    // discord 0.3.0 passes no app id: /plugin info discord says to update
    // it, by the version of the plugin that loads. Core reads no setting
    // for it, and other plugins' lines never carry it.
    #[test]
    fn an_old_active_discord_plugin_is_warned_about() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("h7");
        let plugin = home.join("scripts/discord");
        let loose = home.join("scripts/discord.luau");
        std::fs::create_dir_all(&plugin).unwrap();
        let version = |v: &str| {
            let toml = format!(
                "schema = 2\nname = \"discord\"\nversion = \"{v}\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n\n[permissions]\npresence = \"x\"\n"
            );
            std::fs::write(plugin.join("plugin.toml"), toml).unwrap();
            std::fs::write(plugin.join("init.luau"), "return nil\n").unwrap();
        };
        assert_eq!(old_discord(&home), None, "none installed");
        version("0.3.0");
        assert_eq!(old_discord(&home), Some(OLD_DISCORD));
        version("0.3.1");
        assert_eq!(old_discord(&home), None);
        // A loose discord.luau replaces the folder when scripts load, and
        // updating the plugin does not help: it says to remove the file.
        std::fs::write(&loose, "--! permissions: presence\nreturn nil\n").unwrap();
        assert_eq!(
            old_discord(&home),
            Some(LOOSE_DISCORD),
            "the loose script loads"
        );
        // Turned off: nothing to say.
        let config = home.join("config.toml");
        std::fs::write(&config, "[plugins]\ndisabled = [\"discord\"]\n").unwrap();
        assert_eq!(old_discord(&home), None, "disabled");
        std::fs::write(&config, "[plugins]\ndisabled = [\"discord.luau\"]\n").unwrap();
        assert_eq!(old_discord(&home), None, "disabled by file name");
        std::fs::remove_file(&config).unwrap();
        // Without a discord/ folder the loose script is the only one: no
        // advice to remove it.
        let aside = home.join("scripts/aside");
        std::fs::rename(&plugin, &aside).unwrap();
        assert_eq!(old_discord(&home), None, "no folder to load instead");
        std::fs::rename(&aside, &plugin).unwrap();
        std::fs::remove_file(&loose).unwrap();
        // The loader takes only init.luau exactly as the entry: a folder
        // with INIT.LUAU never loads, even where the file system ignores
        // case.
        std::fs::rename(plugin.join("init.luau"), plugin.join("INIT.LUAU")).unwrap();
        assert_eq!(old_discord(&home), None, "INIT.LUAU does not load");
        std::fs::rename(plugin.join("INIT.LUAU"), plugin.join("init.luau")).unwrap();
        // The loader takes only `.luau` exactly: discord.LUAU never loads,
        // even where the file system ignores case.
        let upper = home.join("scripts/discord.LUAU");
        std::fs::write(&upper, "--! permissions: presence\nreturn nil\n").unwrap();
        assert_eq!(old_discord(&home), None, "discord.LUAU does not load");
        std::fs::remove_file(&upper).unwrap();
        // A folder without plugin.toml is from before 0.3.0.
        std::fs::remove_file(plugin.join("plugin.toml")).unwrap();
        assert_eq!(old_discord(&home), Some(OLD_DISCORD));

        version("0.3.0");
        let line = info_line(&home, "discord", || "connected to Discord".into()).unwrap();
        let warned = cfg!(feature = "discord");
        assert_eq!(line.ends_with(OLD_DISCORD), warned, "{line}");
        // Another presence plugin is not told about discord's.
        std::fs::write(
            home.join("scripts/rpc.luau"),
            "--! permissions: presence\nreturn nil\n",
        )
        .unwrap();
        let line = info_line(&home, "rpc", || "connected to Discord".into()).unwrap();
        assert!(!line.contains(OLD_DISCORD), "{line}");
        version("0.3.1");
        let line = info_line(&home, "discord", || "connected to Discord".into()).unwrap();
        assert!(!line.contains(OLD_DISCORD), "{line}");
    }
}
