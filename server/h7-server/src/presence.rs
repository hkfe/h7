//! The `presence` permission: one Discord Rich Presence connection for the
//! server ([`h7_discord::Presence`]), shown through plugins that declare
//! `--! permissions: presence` once the user lets them.
//!
//! The app id is `[discord] client_id` in config.toml, else
//! [`h7_discord::DEFAULT_CLIENT_ID`]; it is read again before each
//! connection, so setting it needs no restart.

use std::path::Path;
use std::sync::Arc;

use h7_core::Core;
use h7_discord::{Options, Presence};
use h7_lua::{PluginId, PresenceAccess};

use crate::plugins::Grants;

/// Where to look for Discord instead of its own pipes or sockets: paths
/// separated as in `PATH`. For tests, which must never reach a real
/// Discord.
pub const IPC_ENV: &str = "H7_DISCORD_IPC";

/// The app id config.toml sets, else H7's.
fn client_id(core: &Core) -> String {
    let configured = core.setting("discord.client_id");
    let text = configured.as_ref().and_then(|v| {
        (v.as_str().map(String::from)).or_else(|| v.as_integer().map(|n| n.to_string()))
    });
    h7_discord::client_id(text.as_deref())
}

/// Starts the connection's thread; it connects once a plugin shows
/// something.
pub fn start(core: &Arc<Core>) -> Arc<Presence> {
    let c = Arc::clone(core);
    let mut options = Options::new(Arc::new(move || client_id(&c)));
    if let Some(paths) = std::env::var_os(IPC_ENV).filter(|v| !v.is_empty()) {
        options.endpoints = std::env::split_paths(&paths).collect();
    }
    Arc::new(Presence::start(options))
}

/// What plugins get: H7's default plugins may show an activity; others
/// once the user said so.
pub fn access(grants: &Grants, presence: &Arc<Presence>) -> PresenceAccess {
    let (a, b) = (grants.clone(), grants.clone());
    let allowed = move |id: &PluginId| a.allowed(id, "presence");
    let allow = move |id: &PluginId| b.allow(id, "presence", "show a Discord activity");
    let p = Arc::clone(presence);
    let set = move |activity: Option<h7_discord::Activity>| match activity {
        Some(activity) => p.set(activity),
        None => p.clear(),
    };
    let p = Arc::clone(presence);
    let status = move || (p.status().word().to_string(), p.describe());
    PresenceAccess {
        allowed: Arc::new(allowed),
        allow: Arc::new(allow),
        set: Arc::new(set),
        status: Arc::new(status),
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

    #[test]
    fn the_app_id_is_read_from_config_toml_each_time() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("h7");
        std::fs::create_dir_all(&home).unwrap();
        let core = Core::new(home.clone(), dir.path().join("claude")).unwrap();
        assert_eq!(client_id(&core), h7_discord::DEFAULT_CLIENT_ID);
        std::fs::write(
            home.join("config.toml"),
            "[discord]\nclient_id = \"1234\"\n",
        )
        .unwrap();
        assert_eq!(client_id(&core), "1234");
        std::fs::write(home.join("config.toml"), "[discord]\nclient_id = 5678\n").unwrap();
        assert_eq!(client_id(&core), "5678");
    }
}
