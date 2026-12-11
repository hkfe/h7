//! The H7 home directory and the files inside it.

use std::path::PathBuf;

const HOME_ENV: &str = "H7_HOME";

/// `$H7_HOME` if set, otherwise `<user home>/.h7`.
pub fn home_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os(HOME_ENV) {
        return PathBuf::from(dir);
    }
    // `std::env::home_dir` only returns None when no home can be determined;
    // fall back to a relative `.h7` rather than failing.
    std::env::home_dir().unwrap_or_default().join(".h7")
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
    }

    #[test]
    fn defaults_to_dot_h7_when_unset() {
        let _lock = env_lock();
        // SAFETY: the env lock is held.
        unsafe { std::env::remove_var("H7_HOME") };
        assert!(home_dir().ends_with(".h7"));
    }
}
