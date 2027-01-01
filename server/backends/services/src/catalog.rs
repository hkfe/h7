//! The backend catalog the backends service serves, from backend.toml manifests.

use h7_backend_contract::{BackendKind, BackendManifest, SubagentSupport};
use h7_services_api::pb::backends as b;
use h7_svc_backends::{Catalog, StaticCatalog};

/// What clients see of one backend. Cache prices, sandbox modes, H7 mode
/// aliases and settings are not in the `backends` schema and are left out.
pub fn backend_info(m: &BackendManifest) -> b::BackendInfo {
    let c = &m.capabilities;
    b::BackendInfo {
        id: m.backend.id.clone(),
        name: m.backend.name.clone(),
        kind: match m.backend.kind {
            BackendKind::Cli => "cli",
            BackendKind::Api => "api",
        }
        .into(),
        fork: c.fork,
        resume: c.resume,
        subagents: match c.subagents {
            SubagentSupport::None => "none",
            SubagentSupport::Opaque => "opaque",
            SubagentSupport::Mirrored => "mirrored",
        }
        .into(),
        images: c.images,
        steer: c.steer,
        models: m
            .models
            .iter()
            .map(|x| b::ModelInfo {
                id: x.id.clone(),
                name: x.name.clone(),
                description: x.description.clone(),
                context: x.context,
                max_output: x.max_output,
                // The backend's efforts first, then the model's own.
                efforts: c.efforts.iter().chain(&x.efforts).fold(
                    Vec::new(),
                    |mut all: Vec<String>, e| {
                        if !all.contains(e) {
                            all.push(e.clone());
                        }
                        all
                    },
                ),
                default_effort: x.default_effort.clone(),
                images: x.images,
                default: x.default,
                hidden: x.hidden,
                price_input_per_mtok: x.price_input_per_mtok,
                price_output_per_mtok: x.price_output_per_mtok,
                source: Some(BUILTIN_SOURCE.into()),
            })
            .collect(),
        modes: m
            .modes
            .iter()
            .map(|x| b::ModeInfo {
                id: x.id.clone(),
                name: x.name.clone(),
                description: x.description.clone(),
                bypass: x.bypass,
            })
            .collect(),
        install_hint: m
            .install
            .as_ref()
            .map(|i| i.hint.clone())
            .unwrap_or_default(),
        // The server's config.toml switches fill these in.
        enabled: None,
        experimental: None,
        why: None,
        source: Some(BUILTIN_SOURCE.into()),
    }
}

/// The `source` of a backend this build ships.
pub const BUILTIN_SOURCE: &str = "builtin";

/// The `source` of a backend or model the plugin `plugin` ships.
pub fn plugin_source(plugin: &str) -> String {
    format!("plugin:{plugin}")
}

/// What clients see of a preset the plugin `plugin` ships: its `source`,
/// and each of its models', is `plugin:<name>`.
pub fn plugin_info(m: &BackendManifest, plugin: &str) -> b::BackendInfo {
    let mut info = backend_info(m);
    info.source = Some(plugin_source(plugin));
    for model in &mut info.models {
        model.source = Some(plugin_source(plugin));
    }
    info
}

/// Marks the models `ids` of `info` as added by the plugin `plugin`'s
/// model list.
pub fn mark_models(info: &mut b::BackendInfo, plugin: &str, ids: &[String]) {
    for model in &mut info.models {
        if ids.contains(&model.id) {
            model.source = Some(plugin_source(plugin));
        }
    }
}

/// The catalog fixed when the server starts, in manifest order.
pub fn catalog(manifests: &[BackendManifest]) -> ManifestCatalog {
    ManifestCatalog(StaticCatalog(manifests.iter().map(backend_info).collect()))
}

/// A [`StaticCatalog`] that also knows the backends' own model id rules:
/// Claude's long ids get short labels ([`claude_model_label`]).
pub struct ManifestCatalog(pub StaticCatalog);

impl Catalog for ManifestCatalog {
    fn backends(&self) -> Vec<b::BackendInfo> {
        self.0.backends()
    }

    fn model_label(&self, backend: &str, model: &str) -> Option<String> {
        if model.trim().is_empty() {
            return None;
        }
        match backend {
            "claude" => Some(claude_model_label(model)),
            _ => None,
        }
    }
}

/// A short label for a Claude model id or alias: `claude-opus-5-5[1m]`
/// -> `opus 5.5`, `claude-3-5-haiku-20241022` -> `haiku 3.5`, `opus`
/// -> `opus`. Anything else is lower-cased with its `[...]` cut. Ported
/// from 0.5 `h7_claude::model_label`.
pub fn claude_model_label(model: &str) -> String {
    let lower = model.trim().to_lowercase();
    let name = without_suffix(&lower);
    let name = name.strip_prefix("claude-").unwrap_or(name);
    // A trailing `-20241022` date.
    let name = match name.rsplit_once('-') {
        Some((head, date)) if date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) => head,
        _ => name,
    };
    let version = |v: &str| {
        !v.is_empty()
            && v.split('-')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    };
    let family = |f: &str| !f.is_empty() && f.bytes().all(|b| b.is_ascii_alphabetic());
    // `opus-5-5`, else `3-5-haiku`.
    if let Some((f, v)) = name.split_once('-')
        && family(f)
        && version(v)
    {
        return format!("{f} {}", v.replace('-', "."));
    }
    if let Some((v, f)) = name.rsplit_once('-')
        && family(f)
        && version(v)
    {
        return format!("{f} {}", v.replace('-', "."));
    }
    name.to_string()
}

/// `model` without a trailing `[...]` (`opus[1m]` -> `opus`). A model
/// that is all suffix (`[x]`) is kept, as the backends service does.
fn without_suffix(model: &str) -> &str {
    match model.strip_suffix(']').and_then(|m| m.rfind('[')) {
        Some(at) if at > 0 => &model[..at],
        _ => model,
    }
}

#[cfg(test)]
mod tests {
    use super::without_suffix;

    #[test]
    fn suffixes_are_cut() {
        assert_eq!(without_suffix("opus[1m]"), "opus");
        assert_eq!(without_suffix("opus"), "opus");
        assert_eq!(without_suffix("a[b]c"), "a[b]c");
        assert_eq!(without_suffix("[x]"), "[x]");
    }
}
