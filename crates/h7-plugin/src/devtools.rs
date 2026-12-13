//! `DevTools` for the plugin manager: logs from the log book (Task 4) and plugins loaded from
//! any folder by `h7 plugin dev` (Task 5).

use std::path::{Path, PathBuf};
use std::sync::PoisonError;

use h7_protocol::devtools::PluginLogLine;
use h7_protocol::plugin::PluginInfo;
use h7_server::devtools::DevTools;
use h7_server::plugins::PluginError;
use h7_server::plugins::PluginHost;
use tokio::sync::broadcast;

use crate::manager::PluginManager;

#[async_trait::async_trait]
impl DevTools for PluginManager {
    fn logs(&self, name: &str, last: Option<usize>) -> Result<Vec<PluginLogLine>, PluginError> {
        if !self.logbook.has(name) && self.info(name).is_none() {
            return Err(PluginError::NotFound(name.to_owned()));
        }
        Ok(self.logbook.last(name, last))
    }

    fn follow(&self) -> broadcast::Receiver<PluginLogLine> {
        self.logbook.subscribe()
    }

    fn note(&self, plugin: &str, level: &str, text: &str) {
        self.logbook.push(plugin, level, text);
    }

    async fn dev_load(&self, name: &str, dir: PathBuf) -> Result<PluginInfo, PluginError> {
        {
            let mut dirs = self.dev_dirs.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(other) = dirs.get(name) {
                return Err(PluginError::Failed(format!(
                    "{name} is already in dev mode from {}",
                    other.display()
                )));
            }
            dirs.insert(name.to_owned(), dir.clone());
        }
        // Claimed: if this future is dropped while it loads (the client went), the claim goes too.
        let mut claim = Claim {
            manager: self,
            name,
            dir: &dir,
            kept: false,
        };
        match PluginHost::reload(self, Some(name)).await {
            // A plugin that fails to load is `failed`, with its detail in the info.
            Ok(_) | Err(PluginError::Failed(_)) => {}
            Err(other) => return Err(other),
        }
        let info = self
            .info(name)
            .ok_or_else(|| PluginError::NotFound(name.to_owned()))?;
        claim.kept = true;
        Ok(info)
    }

    async fn dev_unload(&self, name: &str, dir: &Path) {
        let removed = {
            let mut dirs = self.dev_dirs.lock().unwrap_or_else(PoisonError::into_inner);
            if dirs.get(name).is_some_and(|d| d == dir) {
                dirs.remove(name);
                true
            } else {
                false
            }
        };
        if removed {
            // The folder is no longer wanted: the reload drops the plugin (and answers NotFound).
            let _ = PluginHost::reload(self, Some(name)).await;
        }
    }

    fn installed(&self, name: &str) -> bool {
        self.installed_dirs().iter().any(|(n, _)| n == name)
    }
}

/// A dev name claimed by `dev_load` and not yet handed to its caller: released when dropped
/// unless kept.
struct Claim<'a> {
    manager: &'a PluginManager,
    name: &'a str,
    dir: &'a Path,
    kept: bool,
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if self.kept {
            return;
        }
        let (Some(manager), Ok(runtime)) = (
            self.manager.me.upgrade(),
            tokio::runtime::Handle::try_current(),
        ) else {
            return;
        };
        let (name, dir) = (self.name.to_owned(), self.dir.to_path_buf());
        runtime.spawn(async move { manager.dev_unload(&name, &dir).await });
    }
}
