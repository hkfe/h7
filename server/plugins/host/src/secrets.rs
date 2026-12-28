//! A plugin's secret settings, for its `Secrets` and `Net` tables
//! (`h7_plugins_runtime::secrets`): which keys are secret settings,
//! whether each is set in `<home>/secrets.toml` (`[plugins.<name>]`, read
//! by name only), and which hosts each may go to. The value is never read
//! here: the net service reads it for the calling plugin when it sends.

use std::path::PathBuf;
use std::sync::Arc;

use h7_plugins_runtime::secrets::SecretSettings;

use crate::manifest::Manifest;
use crate::manifest::hosts::{host_covered, normalize_host};

/// One `secret = true` setting.
#[derive(Debug, Clone)]
struct Secret {
    renamed_from: Option<String>,
    hosts: Vec<String>,
}

/// The secret settings of `m`. `file` is `<home>/secrets.toml`; `None`
/// (no home, or a plugin that gets no secrets, such as a dev folder's)
/// makes every one unset.
pub fn settings_for(m: &Manifest, file: Option<PathBuf>) -> SecretSettings {
    let secrets: Arc<Vec<(String, Secret)>> = Arc::new(
        m.settings
            .iter()
            .filter(|s| s.secret)
            .map(|s| {
                (
                    s.key.clone(),
                    Secret {
                        renamed_from: s.renamed_from.clone(),
                        hosts: s.hosts.clone(),
                    },
                )
            })
            .collect(),
    );
    let plugin = m.name.clone();
    let find = {
        let secrets = Arc::clone(&secrets);
        move |key: &str| {
            secrets
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, s)| s.clone())
        }
    };
    let find_stored = find.clone();
    let stored = move |key: &str| -> Result<Option<String>, String> {
        let Some(s) = find_stored(key) else {
            return Err(format!(
                "{plugin} has no secret setting {key:?}: declare it with secret = true in plugin.toml"
            ));
        };
        let Some(file) = &file else {
            return Ok(None);
        };
        // An unreadable file reads as unset, as in 0.5; the person sees
        // why when the secrets service reads it.
        let keys = h7_svc_secrets::plugin_keys(file, &plugin).unwrap_or_default();
        if keys.iter().any(|k| k == key) {
            return Ok(Some(key.to_string()));
        }
        Ok(s.renamed_from.filter(|old| keys.contains(old)))
    };
    let allows = move |key: &str, url: &str| -> bool {
        let Some(s) = find(key) else {
            return false;
        };
        origin_of(url).is_some_and(|entry| host_covered(&entry, &s.hosts))
    };
    SecretSettings {
        stored: Arc::new(stored),
        allows: Arc::new(allows),
    }
}

/// A URL's origin as a normalized `hosts` entry (`scheme://host[:port]`),
/// or `None` when it is not an http(s) URL with a host and no user part.
pub fn origin_of(url: &str) -> Option<String> {
    let (scheme, rest) = url.trim().split_once("://")?;
    let scheme = scheme.to_ascii_lowercase();
    if scheme != "http" && scheme != "https" {
        return None;
    }
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let authority = &rest[..end];
    if authority.is_empty() || authority.contains('@') {
        return None;
    }
    normalize_host(&format!("{scheme}://{authority}")).ok()
}
