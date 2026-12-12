//! Where the profile, the shareable files and the machine-only files are, for one home.

use std::path::{Path, PathBuf};

use h7_protocol::paths;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layout {
    home: PathBuf,
}

impl Layout {
    /// The current home (`$H7_HOME` or `~/.h7`).
    pub fn current() -> Self {
        Self::at(paths::home_dir())
    }

    pub fn at(home: impl Into<PathBuf>) -> Self {
        Self { home: home.into() }
    }

    pub fn home(&self) -> &Path {
        &self.home
    }

    pub fn profile_dir(&self) -> PathBuf {
        self.home.join(paths::PROFILE_DIR)
    }

    pub fn profile_in_use(&self) -> bool {
        self.profile_dir().is_dir()
    }

    pub fn shareable_root(&self) -> PathBuf {
        paths::shareable_root_of(&self.home)
    }

    pub fn config_file(&self) -> PathBuf {
        self.shareable_root().join("config.toml")
    }

    pub fn plugins_dir(&self) -> PathBuf {
        self.shareable_root().join("plugins")
    }

    pub fn lock_file(&self) -> PathBuf {
        self.shareable_root().join("plugins.lock")
    }

    pub fn registries_file(&self) -> PathBuf {
        self.shareable_root().join("registries.toml")
    }

    /// Machine-only.
    pub fn cache_dir(&self) -> PathBuf {
        self.home.join("cache")
    }

    /// Machine-only: held while plugins are installed, updated, removed or synced.
    pub fn install_lock_file(&self) -> PathBuf {
        self.home.join("install.lock")
    }

    pub fn ignored_legacy(&self) -> Vec<PathBuf> {
        paths::ignored_legacy_of(&self.home)
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use h7_protocol::paths;
    use h7_protocol::test_support::TempHome;

    use super::*;

    /// The CLI's layout and the server's paths must never disagree.
    #[test]
    fn agrees_with_protocol_paths_with_and_without_a_profile() {
        let home = TempHome::new();
        for with_profile in [false, true] {
            if with_profile {
                std::fs::create_dir(home.path().join("profile")).unwrap();
            }
            let layout = Layout::current();
            assert_eq!(layout.home(), home.path());
            assert_eq!(layout.profile_in_use(), with_profile);
            assert_eq!(layout.config_file(), paths::config_file());
            assert_eq!(layout.plugins_dir(), paths::plugins_dir());
            assert_eq!(layout.lock_file(), paths::plugins_lock_file());
            assert_eq!(layout.registries_file(), paths::registries_file());
            assert_eq!(layout.cache_dir(), paths::cache_dir());
        }
    }
}
