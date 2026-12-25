#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend_contract::*;
use serde_json::json;

const FULL: &str = include_str!("fixtures/manifest/full.toml");
const API: &str = include_str!("fixtures/manifest/api.toml");

fn err(text: &str) -> ManifestError {
    BackendManifest::parse(text).unwrap_err()
}

#[test]
fn a_full_manifest_loads() {
    let m = BackendManifest::parse(FULL).unwrap();
    assert_eq!(m.backend.id, "claude");
    assert_eq!(m.backend.kind, BackendKind::Cli);
    assert_eq!(m.backend.protocol, "claude-stream-json");
    assert!(m.capabilities.fork && m.capabilities.resume && m.capabilities.images);
    assert_eq!(m.capabilities.subagents, SubagentSupport::Mirrored);
    assert_eq!(m.capabilities.effort, EffortWhen::AtLaunch);
    assert_eq!(m.models.len(), 2);
    assert_eq!(m.default_model().unwrap().id, "opus");
    assert_eq!(m.model("haiku").unwrap().price_input_per_mtok, None);
    assert!(
        m.modes
            .iter()
            .any(|mode| mode.bypass && mode.id == "bypassPermissions")
    );
    assert_eq!(m.install.as_ref().unwrap().version_args, ["--version"]);
    assert_eq!(m.settings["effort"].kind, SettingKind::Enum);
}

#[test]
fn load_reads_a_file_and_names_a_missing_one() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/manifest/api.toml");
    assert_eq!(BackendManifest::load(&path).unwrap().backend.id, "api");
    let missing = BackendManifest::load(Path::new("no/such/backend.toml")).unwrap_err();
    assert!(matches!(missing, ManifestError::Io { .. }));
    assert_eq!(missing.code(), "h7/backend_manifest");
}

#[test]
fn the_first_model_is_the_default_when_none_is_marked() {
    let m = BackendManifest::parse(API).unwrap();
    assert_eq!(m.default_model().unwrap().id, "claude-opus-5-6");
}

#[test]
fn bad_manifests_are_refused_with_a_reason() {
    assert!(matches!(err("not toml ["), ManifestError::Toml(_)));
    assert!(matches!(
        err(&FULL.replace("fork = true", "forks = true")),
        ManifestError::Toml(_)
    ));
    assert!(
        matches!(err(&FULL.replace("id = \"claude\"", "id = \"Claude!\"")), ManifestError::BadId(id) if id == "Claude!")
    );
    assert!(matches!(
        err(&FULL.replace("protocol = \"claude-stream-json\"", "protocol = \"Stream JSON\"")),
        ManifestError::BadProtocol(p) if p == "Stream JSON"
    ));
    let no_models = API.split("[[models]]").next().unwrap().to_string();
    assert!(matches!(err(&no_models), ManifestError::NoModels));
    assert!(
        matches!(err(&FULL.replace("id = \"haiku\"", "id = \"opus\"")), ManifestError::DuplicateModel(id) if id == "opus")
    );
    assert!(matches!(
        err(&FULL.replace(
            "max_output = 128000\n\n[[modes]]",
            "max_output = 128000\ndefault = true\n\n[[modes]]"
        )),
        ManifestError::DefaultModels(2)
    ));
    assert!(matches!(
        err(&FULL.replace(
            "context = 1000000\nmax_output = 128000\nprice",
            "context = 0\nmax_output = 128000\nprice"
        )),
        ManifestError::BadModel { .. }
    ));
    assert!(matches!(
        err(&FULL.replace("price_input_per_mtok = 4.0", "price_input_per_mtok = -1.0")),
        ManifestError::BadModel { .. }
    ));
    let cache = FULL.replace(
        "price_output_per_mtok = 20.0",
        "price_output_per_mtok = 20.0\nprice_cache_read_per_mtok = -0.5",
    );
    assert!(matches!(err(&cache), ManifestError::BadModel { .. }));
    assert!(
        matches!(err(&FULL.replace("id = \"bypassPermissions\"", "id = \"default\"")), ManifestError::DuplicateMode(id) if id == "default")
    );
    // A TOML error keeps its source.
    assert!(std::error::Error::source(&err("not toml [")).is_some());
}

#[test]
fn settings_are_checked() {
    let secret_default = API.replace(
        "secret = true\nrequired = true",
        "secret = true\ndefault = \"sk\"",
    );
    assert!(
        matches!(err(&secret_default), ManifestError::Setting { name, .. } if name == "api_key")
    );
    let required_default = API.replace(
        "secret = true\nrequired = true",
        "required = true\ndefault = \"x\"",
    );
    assert!(matches!(
        err(&required_default),
        ManifestError::Setting { .. }
    ));
    let not_a_choice = FULL.replace("default = \"default\"", "default = \"turbo\"");
    assert!(matches!(err(&not_a_choice), ManifestError::Setting { name, .. } if name == "effort"));
    let no_choices = FULL.replace("choices = [\"default\", \"low\", \"high\"]\n", "");
    assert!(matches!(err(&no_choices), ManifestError::Setting { .. }));
    let wrong_type = API.replace("default = 64000", "default = \"many\"");
    assert!(
        matches!(err(&wrong_type), ManifestError::Setting { name, .. } if name == "max_tokens")
    );
    let bad_name = FULL.replace("[settings.hooks]", "[settings.Hooks]");
    assert!(matches!(err(&bad_name), ManifestError::Setting { .. }));
    let replicated_secret = API.replace(
        "secret = true\nrequired = true",
        "secret = true\nrequired = true\nreplicated = true",
    );
    assert!(
        matches!(err(&replicated_secret), ManifestError::Setting { name, .. } if name == "api_key")
    );
}

#[test]
fn versions_are_checked_against_the_minimum_and_the_last_drift_check() {
    let m = BackendManifest::parse(FULL).unwrap();
    assert_eq!(
        m.check_version("2.1.353 (Claude Code)"),
        VersionCheck::Supported
    );
    assert_eq!(
        m.check_version("2.1.99"),
        VersionCheck::TooOld {
            min: "2.1.346".into()
        }
    );
    assert_eq!(
        m.check_version("2.2.0"),
        VersionCheck::Newer {
            checked: "2.1.356".into()
        }
    );
    assert_eq!(m.check_version("2.1.356"), VersionCheck::Supported);
    assert_eq!(
        m.check_version("Usage: claude [options]"),
        VersionCheck::Unknown
    );
    assert_eq!(
        BackendManifest::parse(API).unwrap().check_version("1.0"),
        VersionCheck::Supported
    );
    assert_eq!(version_parts("codex-cli 0.178.0"), Some(vec![0, 178, 0]));
    assert_eq!(version_parts("v1.2"), None);
}

#[test]
fn the_settings_schema_is_json_schema() {
    let schema = BackendManifest::parse(API).unwrap().settings_schema();
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["properties"]["api_key"]["type"], "string");
    assert_eq!(schema["properties"]["api_key"]["writeOnly"], true);
    assert_eq!(
        schema["properties"]["max_tokens"],
        json!({"type": "integer", "description": "Output cap per request", "default": 64000})
    );
    assert_eq!(schema["required"], json!(["api_key"]));
    let full = BackendManifest::parse(FULL).unwrap().settings_schema();
    assert_eq!(
        full["properties"]["effort"]["enum"],
        json!(["default", "low", "high"])
    );
    assert_eq!(full["properties"]["hooks"]["type"], "boolean");
    assert_eq!(full["properties"]["hooks"]["x-h7-replicated"], true);
    assert!(
        full["properties"]["effort"]
            .get("x-h7-replicated")
            .is_none()
    );
}
