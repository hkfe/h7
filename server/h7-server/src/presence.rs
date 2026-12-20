//! The `presence` permission: one [`PresenceProvider`] for the server
//! (Discord today), shown through plugins that declare
//! `--! permissions: presence` once the user lets them.
//!
//! Plugins and h7-lua see only the provider-neutral trait; h7-discord is
//! wired here and nowhere else (check-deps R11). The app id is the
//! plugin's (`app_id` in `h7.presence.set`), else the provider's own: core
//! reads no plugin setting for it. It reads `[plugins.discord] client_id`
//! only to warn when the installed discord plugin is older than 0.3.1,
//! which does not pass it: the user's own app would silently become H7's.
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
    let core = Arc::clone(core);
    let old_plugin: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || old_discord(&core));
    if old_plugin() {
        crate::log::write(format!("presence: {}", discord::OLD_PLUGIN));
    }
    Arc::new(discord::Discord::start(endpoints, old_plugin))
}

/// `[plugins.discord] client_id` (or the old `[discord] client_id`) when
/// it is an app id: only for [`old_discord`], never used as the app id.
#[cfg(feature = "discord")]
fn configured_client_id(core: &Core) -> Option<String> {
    let configured =
        (core.setting("plugins.discord.client_id")).or_else(|| core.setting("discord.client_id"));
    let text = configured.as_ref().and_then(|v| {
        (v.as_str().map(String::from)).or_else(|| v.as_integer().map(|n| n.to_string()))
    })?;
    let text = text.trim();
    h7_discord::valid_app_id(text).then(|| text.to_string())
}

/// Whether config.toml sets an app id and the installed discord plugin is
/// older than 0.3.1, which passes it with each update: H7 would show its
/// own app instead of the user's.
#[cfg(feature = "discord")]
fn old_discord(core: &Core) -> bool {
    if configured_client_id(core).is_none() {
        return false;
    }
    let scripts = core.h7_home().join("scripts");
    match h7_manifest::parse_dir(&scripts.join("discord")) {
        Ok(m) if m.schema >= 2 => (m.version.major, m.version.minor, m.version.patch) < (0, 3, 1),
        // A plugin without plugin.toml is older still.
        _ => scripts.join("discord/init.luau").is_file() || scripts.join("discord.luau").is_file(),
    }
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
    PresenceAccess {
        allowed: Arc::new(allowed),
        allow: Arc::new(allow),
        set: Arc::new(set),
        status: Arc::new(status),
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

    /// Said when config.toml sets an app id and the discord plugin is
    /// older than 0.3.1, so nothing passes it: H7 no longer reads it.
    pub const OLD_PLUGIN: &str = "config.toml sets [plugins.discord] client_id, but the \
         discord plugin does not pass it, so H7's own app shows; update the plugin \
         (h7 plugin update discord) to use yours";

    pub struct Discord {
        presence: Presence,
        /// Whether [`OLD_PLUGIN`] applies, asked for `/plugin info`.
        old_plugin: Arc<dyn Fn() -> bool + Send + Sync>,
    }

    impl Discord {
        /// `endpoints`: where to look for Discord; `None`: its own places.
        /// `old_plugin`: whether [`OLD_PLUGIN`] applies.
        pub fn start(
            endpoints: Option<Vec<PathBuf>>,
            old_plugin: Arc<dyn Fn() -> bool + Send + Sync>,
        ) -> Discord {
            // H7's own app, for an activity that names none.
            let mut options = Options::new(Arc::new(|| h7_discord::client_id(None)));
            if let Some(endpoints) = endpoints {
                options.endpoints = endpoints;
            }
            Discord {
                presence: Presence::start(options),
                old_plugin,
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
            let line = self.presence.describe();
            if (self.old_plugin)() {
                format!("{line}; {OLD_PLUGIN}")
            } else {
                line
            }
        }

        fn stop(&self, wait: Duration) {
            self.presence.stop(wait);
        }
    }
}

/// The extra line `/plugin info <name>` shows for an installed plugin that
/// declares `presence`: how the Discord connection is, or how to set the
/// app id.
pub fn info_line(home: &Path, name: &str, describe: impl FnOnce() -> String) -> Option<String> {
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
        std::fs::create_dir_all(scripts.join("discord")).unwrap();
        std::fs::write(
            scripts.join("discord/init.luau"),
            "--! permissions: presence\nreturn nil\n",
        )
        .unwrap();
        std::fs::write(scripts.join("plain.luau"), "return nil\n").unwrap();
        assert_eq!(
            info_line(home.path(), "discord", || "connected to Discord".into()),
            Some("  presence:    connected to Discord".into())
        );
        assert_eq!(info_line(home.path(), "plain", || unreachable!()), None);
        assert_eq!(info_line(home.path(), "missing", || unreachable!()), None);
        // A schema-2 plugin: its plugin.toml says, not its --! lines.
        let manifest = |permissions: &str| {
            format!(
                "schema = 2\nname = \"discord\"\nversion = \"1.0.0\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n\n[permissions]\n{permissions}\n"
            )
        };
        let toml = scripts.join("discord/plugin.toml");
        std::fs::write(&toml, manifest("presence = \"shows your work\"")).unwrap();
        std::fs::write(scripts.join("discord/init.luau"), "return nil\n").unwrap();
        assert_eq!(
            info_line(home.path(), "discord", || "connected to Discord".into()),
            Some("  presence:    connected to Discord".into())
        );
        std::fs::write(&toml, manifest("model = true")).unwrap();
        std::fs::write(
            scripts.join("discord/init.luau"),
            "--! permissions: presence\nreturn nil\n",
        )
        .unwrap();
        assert_eq!(info_line(home.path(), "discord", || unreachable!()), None);
    }

    /// A stand-in provider: what was shown, and whether it stopped.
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

        fn stop(&self, _wait: Duration) {}
    }

    #[test]
    fn plugins_reach_any_provider_through_the_neutral_trait() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("h7");
        std::fs::create_dir_all(&home).unwrap();
        let core = Arc::new(Core::new(home, dir.path().join("claude")).unwrap());
        let grants = Grants::new(&core, &crate::plugins::DefaultCache::default());
        let fake = Arc::new(Fake::default());
        let provider: Arc<dyn PresenceProvider> = fake.clone();
        let access = access(&grants, &provider);
        let card = Activity {
            details: Some("Working".into()),
            app_id: Some("42".into()),
            ..Activity::default()
        };
        (access.set)(Some(card.clone()));
        (access.set)(None);
        assert_eq!(*fake.shown.lock().unwrap(), [Some(card), None]);
        assert_eq!(
            (access.status)(),
            ("connected".to_string(), "connected to Fake".to_string())
        );
        let off: Arc<dyn PresenceProvider> = Arc::new(Off);
        assert_eq!((super::access(&grants, &off).status)().0, "off");
    }

    #[cfg(feature = "discord")]
    #[test]
    fn discord_connects_with_the_plugins_app_id_and_reads_no_config() {
        let nowhere = std::env::temp_dir().join("h7-test-no-discord-here");
        let discord = discord::Discord::start(Some(vec![nowhere]), Arc::new(|| false));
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
        discord.stop(Duration::from_secs(1));
    }

    // discord 0.3.0 passes no app id: with client_id in config.toml, H7
    // shows its own app, and /plugin info says how to fix it.
    #[cfg(feature = "discord")]
    #[test]
    fn an_old_discord_plugin_with_a_configured_client_id_is_warned_about() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("h7");
        let plugin = home.join("scripts/discord");
        std::fs::create_dir_all(&plugin).unwrap();
        let core = Arc::new(Core::new(home.clone(), dir.path().join("claude")).unwrap());
        let config = |text: &str| std::fs::write(home.join("config.toml"), text).unwrap();
        let version = |v: &str| {
            let toml = format!(
                "schema = 2\nname = \"discord\"\nversion = \"{v}\"\ndescription = \"x\"\n\n[h7]\napi = \"^1\"\n\n[permissions]\npresence = \"x\"\n"
            );
            std::fs::write(plugin.join("plugin.toml"), toml).unwrap();
            std::fs::write(plugin.join("init.luau"), "return nil\n").unwrap();
        };
        version("0.3.0");
        // No client_id, or not an app id: nothing to warn about.
        assert!(!old_discord(&core));
        config("[plugins.discord]\nclient_id = \"12a\"\n");
        assert!(!old_discord(&core));
        config("[plugins.discord]\nclient_id = 1234\n");
        assert!(old_discord(&core));
        config("[discord]\nclient_id = \" 1234 \"\n");
        assert!(old_discord(&core));
        // 0.3.1 passes it itself.
        version("0.3.1");
        assert!(!old_discord(&core));

        version("0.3.0");
        let c = Arc::clone(&core);
        let nowhere = std::env::temp_dir().join("h7-test-no-discord-here");
        let discord =
            discord::Discord::start(Some(vec![nowhere]), Arc::new(move || old_discord(&c)));
        discord.set(Activity {
            details: Some("Working".into()),
            ..Activity::default()
        });
        assert_eq!(discord.app_id(), h7_discord::DEFAULT_CLIENT_ID);
        assert!(
            discord.describe().ends_with(discord::OLD_PLUGIN),
            "{}",
            discord.describe()
        );
        version("0.3.1");
        assert!(!discord.describe().contains(discord::OLD_PLUGIN));
        discord.stop(Duration::from_secs(1));
    }
}
