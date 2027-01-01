//! Why settings could not be loaded. Every variant is `h7/config_invalid`.
//!
//! The TOML errors are boxed: unboxed, `ConfigError` is over clippy's
//! `result_large_err` limit (128 bytes).

use h7_errors::{Code, codes};

use crate::{Level, Source};

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("{at} could not be read")]
    Read {
        at: Source,
        #[source]
        error: std::io::Error,
    },
    #[error("{at} is not valid TOML")]
    Toml {
        at: Source,
        #[source]
        error: Box<toml::de::Error>,
    },
    #[error("{at}: [{section}] is not valid")]
    Shape {
        at: Source,
        section: &'static str,
        #[source]
        error: Box<toml::de::Error>,
    },
    #[error("{at}: {section} must be a table")]
    NotATable { at: Source, section: &'static str },
    #[error("{at}: limits.{key} = {value} must be between {min} and {max}")]
    Range {
        at: Source,
        key: &'static str,
        value: u64,
        min: u64,
        max: u64,
    },
    #[error("{at}: hooks.{key} = {value} must be between {min} and {max}")]
    HooksRange {
        at: Source,
        key: &'static str,
        value: u64,
        min: u64,
        max: u64,
    },
    #[error("{at}: limits.rate.{key:?}: {problem}")]
    Rate {
        at: Source,
        key: String,
        problem: &'static str,
    },
    #[error(
        "{at}: isolation.{key} = {level} is stricter than isolation.max = {max} (set by {max_at})"
    )]
    AboveMax {
        at: Source,
        key: &'static str,
        level: Level,
        max: Level,
        max_at: Source,
    },
    #[error("{at}: isolation.{key} = {level} cannot be enforced yet")]
    Unenforceable {
        at: Source,
        key: &'static str,
        level: Level,
    },
    #[error("environment variable {var} is not valid text")]
    EnvNotText { var: String },
    #[error("{at}: {key}: {problem}")]
    Keys {
        at: Source,
        key: String,
        problem: &'static str,
    },
    #[error("{at}: {key} binds a key, but a folder's [keys] may only unbind")]
    FolderBinds { at: Source, key: String },
}

impl ConfigError {
    pub fn code(&self) -> Code {
        codes::CONFIG_INVALID
    }

    pub fn next_step(&self) -> String {
        match self {
            ConfigError::Read { .. } => "check that the file exists and H7 may read it".to_string(),
            ConfigError::Toml { .. } => {
                "fix the TOML at the line shown; nothing was loaded from it".to_string()
            }
            ConfigError::Shape { section, .. } => format!(
                "check the key names and types in [{section}]; remove a key to use its default"
            ),
            ConfigError::NotATable { section, .. } => format!("write it as a [{section}] table"),
            ConfigError::Range { key, min, max, .. } => {
                format!("set limits.{key} between {min} and {max}, or remove it to use the default")
            }
            ConfigError::HooksRange { key, min, max, .. } => {
                format!("set hooks.{key} between {min} and {max}, or remove it to use the default")
            }
            ConfigError::Rate { key, .. } => format!(
                "write limits.rate.{key:?} as \"<account>/<model>\" = 50 or {{ per_minute = 50, burst = 10 }}"
            ),
            ConfigError::AboveMax { key, .. } => {
                format!("lower isolation.{key} or raise isolation.max")
            }
            ConfigError::Unenforceable { key, .. } => {
                format!("set isolation.{key} to I0, I1 or I2 (I2 runs as I1 until worktrees ship)")
            }
            ConfigError::EnvNotText { var } => format!("set {var} to plain text, or unset it"),
            ConfigError::Keys { key, .. } if key.starts_with("aliases.") => {
                format!("write {key} as in the guide: \"r\" = \"review\", or remove it")
            }
            ConfigError::Keys { key, .. } => format!(
                "write {key} as in the guide: \"git.status\" = [\"ctrl+b\", \"<leader>g s\"], [] to unbind, or remove it"
            ),
            ConfigError::FolderBinds { key, .. } if key == "keys.leader" => {
                "remove keys.leader: only your own config.toml sets the leader".to_string()
            }
            ConfigError::FolderBinds { key, .. } => {
                format!("set {key} to [] to unbind it, or bind it in your own config.toml instead")
            }
        }
    }
}
