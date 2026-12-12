//! The commented `config.toml` written on first run.

use std::io::Write;
use std::path::Path;

pub const STARTER_CONFIG: &str = "\
# H7 settings.
#
# Plugins declare settings; each plugin has its own table here:
#
# [plugins.example]
# greeting = \"hello\"
#
# `h7 config get` lists every setting the loaded plugins declare;
# `h7 config set <key> <value>` changes one (and rewrites this file
# without these comments).
#
# With a profile (`h7 profile init`), this file lives in <home>/profile
# and travels with it; approvals and other machine state never do.
";

/// Writes [`STARTER_CONFIG`] at `path` unless a file is already there.
/// Returns whether it wrote.
pub fn write_starter_config(path: &Path) -> std::io::Result<bool> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => {
            file.write_all(STARTER_CONFIG.as_bytes())?;
            Ok(true)
        }
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    #[test]
    fn the_starter_is_comments_only() {
        let table: toml::Table = STARTER_CONFIG.parse().unwrap();
        assert!(table.is_empty());
        assert!(
            STARTER_CONFIG
                .lines()
                .all(|l| l.is_empty() || l.starts_with('#'))
        );
    }

    #[test]
    fn written_once_never_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("config.toml");
        assert!(write_starter_config(&path).unwrap());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), STARTER_CONFIG);
        std::fs::write(&path, "[plugins.x]\na = 1\n").unwrap();
        assert!(!write_starter_config(&path).unwrap());
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "[plugins.x]\na = 1\n"
        );
    }
}
