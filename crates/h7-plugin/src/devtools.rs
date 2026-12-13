//! `DevTools` for the plugin manager: logs from the log book (Task 4).

use h7_protocol::devtools::PluginLogLine;
use h7_server::devtools::DevTools;
use h7_server::plugins::PluginError;
use tokio::sync::broadcast;

use crate::manager::PluginManager;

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
}
