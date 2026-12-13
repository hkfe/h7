//! The H7 home directory and the files inside it: shareable files (in the profile folder when there is one) and machine-only state.

use std::path::{Path, PathBuf};

const HOME_ENV: &str = "H7_HOME";

/// `$H7_HOME` if set, otherwise `<user home>/.h7`. Always absolute: the
/// auto-started server runs in another working directory than the client
/// that starts it, and both must mean the same home.
pub fn home_dir() -> PathBuf {
    if let Some(dir) = explicit_home() {
        return dir;
    }
    default_home()
}

/// `<user home>/.h7`, the home when `H7_HOME` is not set.
fn default_home() -> PathBuf {
    // `std::env::home_dir` only returns None when no home can be determined;
    // fall back to `.h7` in the working directory rather than failing.
    absolute(std::env::home_dir().unwrap_or_default().join(".h7"))
}

/// `$H7_HOME` when it names another folder than the default home, else
/// `None`. What names the server's address: `H7_HOME` set to the default
/// home is the same home as `H7_HOME` unset, and must reach the same
/// server. The server hands sessions' bridges `H7_HOME` explicitly even
/// when it runs on the default home.
pub fn non_default_home() -> Option<PathBuf> {
    explicit_home().filter(|dir| !same_dir(dir, &default_home()))
}

/// The same folder written two ways: a trailing separator, and on Windows
/// letter case and `/` for `\`, do not make another folder.
fn same_dir(a: &Path, b: &Path) -> bool {
    fn key(p: &Path) -> String {
        let s = p.to_string_lossy();
        let s = if cfg!(windows) {
            s.replace('/', "\\").to_lowercase()
        } else {
            s.into_owned()
        };
        s.trim_end_matches(['\\', '/']).to_owned()
    }
    key(a) == key(b)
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

pub fn plugins_file() -> PathBuf {
    home_dir().join("plugins.json")
}

/// The profile folder inside the home: the shareable files, usually a git repository.
pub const PROFILE_DIR: &str = "profile";

/// The shareable files and folders, by name. They live in the profile folder
/// when there is one, otherwise directly in the home. Everything else in the
/// home is machine-only and never shared.
pub const SHAREABLE: [&str; 4] = ["config.toml", "plugins", "plugins.lock", "registries.toml"];

pub fn profile_dir() -> PathBuf {
    home_dir().join(PROFILE_DIR)
}

/// Where the shareable files of `home` are read: `<home>/profile` if it is a
/// directory, otherwise `home` itself. Never a mix of both.
pub fn shareable_root_of(home: &Path) -> PathBuf {
    let profile = home.join(PROFILE_DIR);
    if profile.is_dir() {
        profile
    } else {
        home.to_path_buf()
    }
}

/// [`shareable_root_of`] the current home. The server resolves it once, at start.
pub fn shareable_root() -> PathBuf {
    shareable_root_of(&home_dir())
}

/// Shareable files directly under `home` that are ignored because a profile
/// folder is in use, in [`SHAREABLE`] order.
pub fn ignored_legacy_of(home: &Path) -> Vec<PathBuf> {
    if !home.join(PROFILE_DIR).is_dir() {
        return Vec::new();
    }
    SHAREABLE
        .iter()
        .map(|name| home.join(name))
        .filter(|path| path.exists())
        .collect()
}

pub fn plugins_dir() -> PathBuf {
    shareable_root().join("plugins")
}

pub fn config_file() -> PathBuf {
    shareable_root().join("config.toml")
}

pub fn plugins_lock_file() -> PathBuf {
    shareable_root().join("plugins.lock")
}

pub fn registries_file() -> PathBuf {
    shareable_root().join("registries.toml")
}

/// Machine-only: registry checkouts and plugin source repositories.
pub fn cache_dir() -> PathBuf {
    home_dir().join("cache")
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

    /// A session's bridge is handed `H7_HOME` even by a server on the
    /// default home: the default home given explicitly names the same server
    /// as no `H7_HOME` at all (the address is chosen from this).
    #[test]
    fn h7_home_set_to_the_default_home_counts_as_unset() {
        let _lock = env_lock();
        let default = default_home();
        let mut spelled = vec![default.clone()];
        let mut trailing = default.clone().into_os_string();
        trailing.push(std::path::MAIN_SEPARATOR_STR);
        spelled.push(PathBuf::from(trailing));
        if cfg!(windows) {
            spelled.push(PathBuf::from(default.to_string_lossy().to_uppercase()));
        }
        let mut seen = Vec::new();
        for dir in &spelled {
            // SAFETY: the env lock is held.
            unsafe { std::env::set_var("H7_HOME", dir) };
            seen.push((dir.clone(), non_default_home()));
        }
        let other = default.with_file_name(".h7-other");
        // SAFETY: the env lock is held.
        unsafe { std::env::set_var("H7_HOME", &other) };
        let elsewhere = non_default_home();
        // SAFETY: the env lock is held.
        unsafe { std::env::remove_var("H7_HOME") };
        let unset = non_default_home();
        for (dir, home) in seen {
            assert_eq!(home, None, "H7_HOME={dir:?}");
        }
        assert_eq!(elsewhere, Some(other));
        assert_eq!(unset, None);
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

    #[test]
    fn a_profile_folder_holds_the_shareable_files() {
        let home = TempHome::new();
        let profile = home.path().join("profile");
        std::fs::create_dir(&profile).unwrap();
        assert_eq!(profile_dir(), profile);
        assert_eq!(shareable_root(), profile);
        assert_eq!(config_file(), profile.join("config.toml"));
        assert_eq!(plugins_dir(), profile.join("plugins"));
        assert_eq!(plugins_lock_file(), profile.join("plugins.lock"));
        assert_eq!(registries_file(), profile.join("registries.toml"));
        // Machine-only state stays in the home.
        assert_eq!(plugins_file(), home.path().join("plugins.json"));
        assert_eq!(sessions_dir(), home.path().join("sessions"));
        assert_eq!(logs_dir(), home.path().join("logs"));
        assert_eq!(memory_dir(), home.path().join("memory"));
        assert_eq!(lock_file(), home.path().join("server.lock"));
        assert_eq!(cache_dir(), home.path().join("cache"));
        assert_eq!(
            plugin_data_dir("p"),
            home.path().join("plugin-data").join("p")
        );
    }

    #[test]
    fn without_a_profile_folder_the_home_holds_them() {
        let home = TempHome::new();
        // A file named `profile` is not a profile.
        std::fs::write(home.path().join("profile"), "").unwrap();
        assert_eq!(shareable_root(), home.path());
        assert_eq!(plugins_lock_file(), home.path().join("plugins.lock"));
        assert_eq!(registries_file(), home.path().join("registries.toml"));
    }

    #[test]
    fn legacy_files_are_ignored_only_beside_a_profile() {
        let home = TempHome::new();
        std::fs::write(home.path().join("config.toml"), "").unwrap();
        std::fs::create_dir(home.path().join("plugins")).unwrap();
        std::fs::write(home.path().join("plugins.json"), "{}").unwrap();
        assert!(ignored_legacy_of(home.path()).is_empty());
        std::fs::create_dir(home.path().join("profile")).unwrap();
        assert_eq!(
            ignored_legacy_of(home.path()),
            vec![home.path().join("config.toml"), home.path().join("plugins")]
        );
    }

    #[test]
    fn shareable_names_are_fixed() {
        assert_eq!(
            SHAREABLE,
            ["config.toml", "plugins", "plugins.lock", "registries.toml"]
        );
    }
}
