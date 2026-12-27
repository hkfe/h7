//! The API backend as the contract sees it.

use h7_backend_contract::{Backend, BackendManifest, ManifestError, ParserOptions, StreamParser};

use crate::Effort;

/// This backend's `backend.toml`.
pub const MANIFEST: &str = include_str!("../backend.toml");

/// The `api` backend: its parsed manifest and the defaults Plan 6B reads.
#[derive(Debug)]
pub struct ApiBackend {
    manifest: BackendManifest,
    default_effort: Effort,
    default_max_tokens: u32,
}

impl ApiBackend {
    /// Parses the embedded `backend.toml`.
    pub fn new() -> Result<ApiBackend, ManifestError> {
        ApiBackend::from_manifest(BackendManifest::parse(MANIFEST)?)
    }

    /// Reads the `effort` and `max_tokens` defaults out of `manifest`. A
    /// missing or unreadable default is an error, never a silent fallback,
    /// so a bad edit to `backend.toml` fails loudly.
    pub(crate) fn from_manifest(manifest: BackendManifest) -> Result<ApiBackend, ManifestError> {
        let default_effort = read_effort(&manifest)?;
        let default_max_tokens = read_max_tokens(&manifest)?;
        Ok(ApiBackend {
            manifest,
            default_effort,
            default_max_tokens,
        })
    }

    /// The `effort` setting's default.
    pub fn default_effort(&self) -> Effort {
        self.default_effort
    }

    /// The `max_tokens` setting's default.
    pub fn default_max_tokens(&self) -> u32 {
        self.default_max_tokens
    }
}

fn setting_error(name: &str, why: &str) -> ManifestError {
    ManifestError::Setting {
        name: name.to_owned(),
        why: why.to_owned(),
    }
}

fn read_effort(manifest: &BackendManifest) -> Result<Effort, ManifestError> {
    let name = manifest
        .settings
        .get("effort")
        .and_then(|field| field.default.as_ref())
        .and_then(|value| value.as_str())
        .ok_or_else(|| setting_error("effort", "needs a string default"))?;
    Effort::parse(name).ok_or_else(|| setting_error("effort", "default is not a known effort"))
}

fn read_max_tokens(manifest: &BackendManifest) -> Result<u32, ManifestError> {
    let n = manifest
        .settings
        .get("max_tokens")
        .and_then(|field| field.default.as_ref())
        .and_then(|value| value.as_integer())
        .ok_or_else(|| setting_error("max_tokens", "needs an integer default"))?;
    let n = u32::try_from(n)
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| setting_error("max_tokens", "default must be between 1 and 4294967295"))?;
    if let Some(model) = manifest
        .models
        .iter()
        .find(|model| u64::from(n) > model.max_output)
    {
        return Err(setting_error(
            "max_tokens",
            &format!("default is above model {}'s max_output", model.id),
        ));
    }
    Ok(n)
}

impl Backend for ApiBackend {
    fn manifest(&self) -> &BackendManifest {
        &self.manifest
    }

    /// No byte stream: Plan 6B maps the SDK's stream events.
    fn parser(&self, _options: &ParserOptions) -> Option<Box<dyn StreamParser>> {
        None
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::*;

    fn with(from: &str, to: &str) -> Result<ApiBackend, ManifestError> {
        with_all(&[(from, to)])
    }

    fn with_all(edits: &[(&str, &str)]) -> Result<ApiBackend, ManifestError> {
        let mut text = MANIFEST.to_owned();
        for (from, to) in edits {
            assert!(text.contains(from), "{from}");
            text = text.replacen(from, to, 1);
        }
        ApiBackend::from_manifest(BackendManifest::parse(&text)?)
    }

    #[test]
    fn defaults_come_from_the_manifest_not_a_fallback() {
        let backend = with("default = \"medium\"", "default = \"high\"").unwrap();
        assert_eq!(backend.default_effort(), Effort::High);
        let backend = with("default = 64000", "default = 32000").unwrap();
        assert_eq!(backend.default_max_tokens(), 32_000);
    }

    #[test]
    fn a_missing_or_unreadable_default_is_an_error() {
        assert!(matches!(
            with("default = 64000", "").unwrap_err(),
            ManifestError::Setting { name, .. } if name == "max_tokens"
        ));
        assert!(matches!(
            with("default = 64000", "default = -1").unwrap_err(),
            ManifestError::Setting { name, .. } if name == "max_tokens"
        ));
        assert!(matches!(
            with("default = 64000", "default = 0").unwrap_err(),
            ManifestError::Setting { name, .. } if name == "max_tokens"
        ));
        assert!(matches!(
            with("default = 64000", "default = 5000000000").unwrap_err(),
            ManifestError::Setting { name, .. } if name == "max_tokens"
        ));
        assert!(matches!(
            with("default = \"medium\"", "").unwrap_err(),
            ManifestError::Setting { name, .. } if name == "effort"
        ));
    }

    #[test]
    fn an_effort_default_outside_the_known_efforts_is_an_error() {
        // Validation accepts any listed choice; the backend must still know it.
        let err = with_all(&[
            (
                "choices = [\"low\", \"medium\", \"high\", \"xhigh\", \"max\"]",
                "choices = [\"low\", \"medium\", \"turbo\"]",
            ),
            ("default = \"medium\"", "default = \"turbo\""),
        ])
        .unwrap_err();
        assert!(matches!(err, ManifestError::Setting { name, .. } if name == "effort"));
    }

    #[test]
    fn a_max_tokens_default_above_a_models_max_output_is_an_error() {
        let err = with("default = 64000", "default = 128001").unwrap_err();
        assert!(matches!(err, ManifestError::Setting { name, .. } if name == "max_tokens"));
    }
}
