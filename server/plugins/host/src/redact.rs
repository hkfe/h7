//! A plugin's log lines hide every known vault value before they are
//! stored (spec 8.2, decision 11): no line is ever kept unredacted.
//!
//! The runtime has already scrubbed the line (home paths, user names,
//! tokens) in the VM. Here every value in `secrets.toml`, the vault's and
//! each plugin's, becomes `[secret]`, with the secrets service's own
//! matching ([`h7_svc_secrets::hide_with`]). The values are read for each
//! line and dropped (zeroed) once it is hidden, as the secrets service
//! holds them: the plugin host never keeps them. A file that cannot be
//! read hides the whole line.

use std::path::PathBuf;

use h7_plugins_runtime::scrub::NOT_REDACTED;

/// Hides vault values in a plugin's log lines.
#[derive(Clone, Debug, Default)]
pub struct LogRedact {
    /// `<home>/secrets.toml`; `None` (no home) has no values to hide.
    file: Option<PathBuf>,
}

impl LogRedact {
    /// Hides the values in `file`, normally `<home>/secrets.toml`.
    pub fn new(file: Option<PathBuf>) -> LogRedact {
        LogRedact { file }
    }

    /// `text` with every known vault value as `[secret]`, or
    /// [`NOT_REDACTED`] when the file cannot be read.
    pub fn line(&self, text: &str) -> String {
        let Some(file) = &self.file else {
            return text.to_string();
        };
        match h7_svc_secrets::known_values(file) {
            Ok(values) => h7_svc_secrets::hide_with(text, &values),
            Err(_) => NOT_REDACTED.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn file(text: &str) -> (tempfile::TempDir, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("secrets.toml");
        h7_store::atomic::write(&file, text.as_bytes()).unwrap();
        (dir, file)
    }

    #[test]
    fn vault_and_plugin_values_are_hidden() {
        let (_dir, file) = file(
            "[secrets]\nVAULT = \"fake-vault-value\"\n[plugins.w]\nkey = \"fake-plugin-key\"\n",
        );
        let r = LogRedact::new(Some(file));
        assert_eq!(
            r.line("a fake-vault-value b fake-plugin-key c"),
            "a [secret] b [secret] c"
        );
    }

    #[test]
    fn a_missing_file_or_no_home_hides_nothing() {
        let dir = tempfile::tempdir().unwrap();
        let r = LogRedact::new(Some(dir.path().join("secrets.toml")));
        assert_eq!(r.line("plain"), "plain");
        assert_eq!(LogRedact::new(None).line("plain"), "plain");
    }
}
