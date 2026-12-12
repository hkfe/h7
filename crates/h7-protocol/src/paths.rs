//! The H7 home directory and the files inside it.

use std::path::PathBuf;

const HOME_ENV: &str = "H7_HOME";

/// `$H7_HOME` if set, otherwise `<user home>/.h7`. Always absolute: the
/// auto-started server runs in another working directory than the client
/// that starts it, and both must mean the same home.
pub fn home_dir() -> PathBuf {
    if let Some(dir) = explicit_home() {
        return dir;
    }
    // `std::env::home_dir` only returns None when no home can be determined;
    // fall back to `.h7` in the working directory rather than failing.
    absolute(std::env::home_dir().unwrap_or_default().join(".h7"))
}

/// `$H7_HOME` as an absolute path, or `None` if it is unset or empty (an
/// empty value would otherwise put every file in the working directory).
pub fn explicit_home() -> Option<PathBuf> {
    let dir = std::env::var_os(HOME_ENV).filter(|dir| !dir.is_empty())?;
    Some(absolute(PathBuf::from(dir)))
}

/// `dir` resolved against the working directory, without touching the file
/// system. Left as given if the working directory cannot be read.
fn absolute(dir: PathBuf) -> PathBuf {
    std::path::absolute(&dir).unwrap_or(dir)
}

pub fn logs_dir() -> PathBuf {
    home_dir().join("logs")
}

pub fn sessions_dir() -> PathBuf {
    home_dir().join("sessions")
}

pub fn lock_file() -> PathBuf {
    home_dir().join("server.lock")
}

pub fn plugins_dir() -> PathBuf {
    home_dir().join("plugins")
}

pub fn plugins_file() -> PathBuf {
    home_dir().join("plugins.json")
}

pub fn config_file() -> PathBuf {
    home_dir().join("config.toml")
}

pub fn memory_dir() -> PathBuf {
    home_dir().join("memory")
}

pub fn plugin_data_dir(name: &str) -> PathBuf {
    home_dir().join("plugin-data").join(name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::{TempHome, env_lock};

    #[test]
    fn derived_from_h7_home() {
        let home = TempHome::new();
        assert_eq!(home_dir(), home.path());
        assert_eq!(logs_dir(), home.path().join("logs"));
        assert_eq!(sessions_dir(), home.path().join("sessions"));
        assert_eq!(lock_file(), home.path().join("server.lock"));
        assert_eq!(plugins_dir(), home.path().join("plugins"));
        assert_eq!(plugins_file(), home.path().join("plugins.json"));
        assert_eq!(config_file(), home.path().join("config.toml"));
        assert_eq!(memory_dir(), home.path().join("memory"));
        assert_eq!(
            plugin_data_dir("git-status"),
            home.path().join("plugin-data").join("git-status")
        );
    }

    #[test]
    fn defaults_to_dot_h7_when_unset() {
        let _lock = env_lock();
        // SAFETY: the env lock is held.
        unsafe { std::env::remove_var("H7_HOME") };
        assert!(home_dir().ends_with(".h7"));
    }

    /// The auto-started server runs in another working directory, so a
    /// relative home must not depend on where it is resolved.
    #[test]
    fn a_relative_h7_home_is_made_absolute() {
        let _lock = env_lock();
        // SAFETY: the env lock is held.
        unsafe { std::env::set_var("H7_HOME", "rel-home") };
        let (home, explicit) = (home_dir(), explicit_home());
        // SAFETY: the env lock is held.
        unsafe { std::env::remove_var("H7_HOME") };
        assert!(home.is_absolute(), "{home:?}");
        assert_eq!(home, std::env::current_dir().unwrap().join("rel-home"));
        assert_eq!(explicit, Some(home));
    }

    #[test]
    fn an_empty_h7_home_counts_as_unset() {
        let _lock = env_lock();
        // SAFETY: the env lock is held.
        unsafe { std::env::set_var("H7_HOME", "") };
        let (home, explicit) = (home_dir(), explicit_home());
        // SAFETY: the env lock is held.
        unsafe { std::env::remove_var("H7_HOME") };
        assert!(home.ends_with(".h7"), "{home:?}");
        assert_eq!(explicit, None);
    }
}
