//! `h7 config`: read and change the settings of the loaded plugins (`config.toml`).

use std::process::ExitCode;

use h7_client::ClientError;
use h7_protocol::methods::{Empty, capability, method};
use h7_protocol::plugin::{ConfigEntry, ConfigGetParams, ConfigListResult, ConfigSetParams};
use h7_protocol::rpc::code;

use super::connect;
use crate::render::printable;

#[derive(Debug, clap::Subcommand)]
pub enum ConfigCommand {
    /// Show one setting, or every setting of the loaded plugins.
    Get { key: Option<String> },
    /// Set a setting in config.toml.
    Set { key: String, value: String },
    /// Remove a setting from config.toml (back to its default).
    Unset { key: String },
}

/// One line for a setting: `key = value  (default X) - description` for a value the
/// user set, `key = value  (default)` while the default applies.
pub fn entry_line(entry: &ConfigEntry) -> String {
    let mut line = format!("{} = {}", entry.key, entry.value);
    if entry.is_set {
        line.push_str(&format!("  (default {})", entry.setting.default));
    } else {
        line.push_str("  (default)");
    }
    if !entry.setting.description.is_empty() {
        line.push_str(" \u{2014} ");
        line.push_str(&entry.setting.description);
    }
    printable(&line)
}

pub fn run(command: ConfigCommand) -> anyhow::Result<ExitCode> {
    super::runtime()?.block_on(async {
        let client = connect(true).await?;
        if !client.has_capability(capability::CONFIG) {
            eprintln!("h7: the server runs without plugins (H7_DISABLE_PLUGINS=1?)");
            return Ok(ExitCode::FAILURE);
        }
        let outcome = match command {
            ConfigCommand::Get { key: None } => {
                let list: Result<ConfigListResult, _> =
                    client.request(method::CONFIG_LIST, Empty {}).await;
                list.map(|list| {
                    if list.entries.is_empty() {
                        println!("no settings (no loaded plugin declares one)");
                    }
                    for entry in &list.entries {
                        println!("{}", entry_line(entry));
                    }
                })
            }
            ConfigCommand::Get { key: Some(key) } => show(&client, key).await,
            ConfigCommand::Set { key, value } => {
                let params = ConfigSetParams {
                    key: key.clone(),
                    value: Some(value),
                };
                match client.request::<_, Empty>(method::CONFIG_SET, params).await {
                    Ok(_) => show(&client, key).await,
                    Err(error) => Err(error),
                }
            }
            ConfigCommand::Unset { key } => {
                let params = ConfigSetParams {
                    key: key.clone(),
                    value: None,
                };
                match client.request::<_, Empty>(method::CONFIG_SET, params).await {
                    Ok(_) => show(&client, key).await,
                    Err(error) => Err(error),
                }
            }
        };
        match outcome {
            Ok(()) => Ok(ExitCode::SUCCESS),
            Err(ClientError::Rpc(error)) if error.code == code::INVALID_SETTING => {
                eprintln!("h7: {}", printable(&error.message));
                Ok(ExitCode::FAILURE)
            }
            Err(other) => Err(other.into()),
        }
    })
}

async fn show(client: &h7_client::Client, key: String) -> Result<(), ClientError> {
    let entry: ConfigEntry = client
        .request(method::CONFIG_GET, ConfigGetParams { key })
        .await?;
    println!("{}", entry_line(&entry));
    Ok(())
}

#[cfg(test)]
mod tests {
    use h7_protocol::plugin::{SettingInfo, SettingKind};
    use serde_json::json;

    use super::*;

    fn entry(value: serde_json::Value, is_set: bool, description: &str) -> ConfigEntry {
        let default = if value == json!(true) {
            json!(false)
        } else {
            value.clone()
        };
        ConfigEntry {
            key: "plugins.configurable.loud".into(),
            value,
            is_set,
            setting: SettingInfo {
                plugin: "configurable".into(),
                key: "loud".into(),
                kind: SettingKind::Boolean,
                default,
                description: description.into(),
                values: Vec::new(),
            },
        }
    }

    #[test]
    fn entry_line_for_a_set_value() {
        assert_eq!(
            entry_line(&entry(json!(true), true, "Shout")),
            "plugins.configurable.loud = true  (default false) \u{2014} Shout"
        );
        assert_eq!(
            entry_line(&entry(json!(true), true, "")),
            "plugins.configurable.loud = true  (default false)"
        );
    }

    #[test]
    fn entry_line_for_a_default() {
        let mut greeting = entry(json!("hello"), false, "");
        greeting.key = "plugins.configurable.greeting".into();
        assert_eq!(
            entry_line(&greeting),
            "plugins.configurable.greeting = \"hello\"  (default)"
        );
    }
}
