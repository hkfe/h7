#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::Path;

use h7_backend_contract::*;
use serde_json::json;

const FULL: &str = include_str!("../fixtures/manifest/full.toml");
const API: &str = include_str!("../fixtures/manifest/api.toml");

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
    assert_eq!(
        h7_errors::Coded::code(&missing).as_str(),
        "h7/backend_manifest"
    );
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
    // Draft-04 refuses an empty `required`: it is left out.
    assert!(full.get("required").is_none());
}

#[test]
fn bad_install_versions_are_refused_so_the_check_cannot_fail_open() {
    for bad in ["v2.1.346", "2.1.x", "", "2..1", "2.1.346 "] {
        let text = FULL.replace(
            "min_version = \"2.1.346\"",
            &format!("min_version = {bad:?}"),
        );
        assert!(
            matches!(err(&text), ManifestError::BadInstall { .. }),
            "min_version {bad:?} was accepted"
        );
    }
    let checked = FULL.replace(
        "checked_version = \"2.1.356\"",
        "checked_version = \"latest\"",
    );
    assert!(matches!(err(&checked), ManifestError::BadInstall { .. }));
    assert_eq!(
        h7_errors::Coded::code(&err(&checked)).as_str(),
        "h7/backend_manifest"
    );
    let inverted = FULL.replace("min_version = \"2.1.346\"", "min_version = \"2.2.0\"");
    assert!(matches!(err(&inverted), ManifestError::BadInstall { why } if why.contains("above")));
    let no_program = FULL.replace("program = \"claude\"", "program = \" \"");
    assert!(matches!(err(&no_program), ManifestError::BadInstall { .. }));
    let no_args = FULL.replace(
        "program = \"claude\"",
        "program = \"claude\"\nversion_args = []",
    );
    assert!(matches!(err(&no_args), ManifestError::BadInstall { .. }));
}

#[test]
fn a_manifest_with_no_install_takes_any_version() {
    let m = BackendManifest::parse(API).unwrap();
    assert!(m.install.is_none());
    assert_eq!(m.check_version("0.0.1"), VersionCheck::Supported);
    assert_eq!(m.check_version("999.0"), VersionCheck::Supported);
}

#[test]
fn default_effort_is_checked_against_the_backend_and_model_efforts() {
    // `high` comes from capabilities.efforts; the model adds `xhigh`.
    let from_backend = FULL.replace(
        "price_input_per_mtok = 4.0",
        "efforts = [\"xhigh\"]\ndefault_effort = \"high\"\nprice_input_per_mtok = 4.0",
    );
    let m = BackendManifest::parse(&from_backend).unwrap();
    let opus = m.model("opus").unwrap();
    assert_eq!(opus.default_effort.as_deref(), Some("high"));
    assert_eq!(opus.efforts, ["xhigh"]);
    let own = from_backend.replace("default_effort = \"high\"", "default_effort = \"xhigh\"");
    assert!(BackendManifest::parse(&own).is_ok());
    let unknown = from_backend.replace("default_effort = \"high\"", "default_effort = \"turbo\"");
    assert!(matches!(err(&unknown), ManifestError::BadModel { id, .. } if id == "opus"));
    // With no efforts listed anywhere, any default_effort is unknown.
    let no_lists = API.replace(
        "max_output = 128000",
        "max_output = 128000\ndefault_effort = \"turbo\"",
    );
    assert!(matches!(err(&no_lists), ManifestError::BadModel { .. }));
}

#[test]
fn bypass_modes_need_the_bypass_flag() {
    let m = BackendManifest::parse(FULL).unwrap();
    let bypass = m
        .modes
        .iter()
        .find(|mode| mode.id == "bypassPermissions")
        .unwrap();
    assert_eq!(bypass.h7.as_deref(), Some("bypassPermissions"));
    let no_flag = FULL.replace(
        "h7 = \"bypassPermissions\"\nbypass = true",
        "h7 = \"bypassPermissions\"",
    );
    assert!(
        matches!(err(&no_flag), ManifestError::BadMode { id, .. } if id == "bypassPermissions")
    );
}

#[test]
fn shape_gaps_are_refused() {
    let empty_model_id = FULL.replace("id = \"haiku\"", "id = \"\"");
    assert!(matches!(
        err(&empty_model_id),
        ManifestError::BadModel { .. }
    ));
    let empty_model_name = FULL.replace("name = \"Haiku\"", "name = \"\"");
    assert!(matches!(err(&empty_model_name), ManifestError::BadModel { id, .. } if id == "haiku"));
    let empty_mode_name = FULL.replace("name = \"Default\"", "name = \"\"");
    assert!(matches!(err(&empty_mode_name), ManifestError::BadMode { id, .. } if id == "default"));
    let empty_mode_id = FULL.replace("id = \"default\"\nname", "id = \"\"\nname");
    assert!(matches!(err(&empty_mode_id), ManifestError::BadMode { .. }));
    let output_over_context = FULL.replace(
        "context = 1000000\nmax_output = 128000\n\n[[modes]]",
        "context = 1000\nmax_output = 128000\n\n[[modes]]",
    );
    assert!(
        matches!(err(&output_over_context), ManifestError::BadModel { id, .. } if id == "haiku")
    );
    let choices_on_bool = FULL.replace("type = \"bool\"", "type = \"bool\"\nchoices = [\"a\"]");
    assert!(
        matches!(err(&choices_on_bool), ManifestError::Setting { name, .. } if name == "hooks")
    );
    let duplicate_choice = FULL.replace(
        "choices = [\"default\", \"low\", \"high\"]",
        "choices = [\"default\", \"low\", \"low\"]",
    );
    assert!(
        matches!(err(&duplicate_choice), ManifestError::Setting { name, .. } if name == "effort")
    );
    let secret_integer = API
        .replace("type = \"integer\"", "type = \"integer\"\nsecret = true")
        .replace("default = 64000\n", "");
    assert!(
        matches!(err(&secret_integer), ManifestError::Setting { name, .. } if name == "max_tokens")
    );
}

#[test]
fn model_and_settings_defaults_load() {
    let m = BackendManifest::parse(FULL).unwrap();
    assert_eq!(m.capabilities.efforts, ["low", "medium", "high"]);
    let haiku = m.model("haiku").unwrap();
    assert!(haiku.images, "images defaults to true");
    assert!(!haiku.hidden);
    let hidden = FULL.replace(
        "id = \"haiku\"",
        "id = \"haiku\"\nhidden = true\nimages = false",
    );
    let parsed = BackendManifest::parse(&hidden).unwrap();
    let haiku = parsed.model("haiku").unwrap();
    assert!(haiku.hidden && !haiku.images);
    assert!(m.settings["hooks"].replicated);
    assert!(!m.settings["effort"].replicated);
}

/// `[seed]` sizes the history a moved thread sends (routes spec 7.3), and
/// a backend with one takes a thread over (spec 12, T3). Without one,
/// `capabilities.takes_over` decides.
#[test]
fn the_seed_table_parses_and_says_the_backend_takes_over() {
    let m = BackendManifest::parse(FULL).unwrap();
    assert_eq!(m.seed, None);
    assert!(!m.takes_over());
    let said = FULL.replace("[capabilities]\n", "[capabilities]\ntakes_over = true\n");
    assert!(BackendManifest::parse(&said).unwrap().takes_over());

    let seeded = format!(
        "{FULL}\n[seed]\nreserve_tokens = 16000\nmax_bytes = 900000\n\n[seed.windows]\n\"gpt-x\" = 272000\n"
    );
    let m = BackendManifest::parse(&seeded).unwrap();
    let seed = m.seed.clone().unwrap();
    assert_eq!(seed.reserve_tokens, 16_000);
    assert_eq!(seed.max_bytes, Some(900_000));
    assert!(m.takes_over());
    // A listed model's window is its context; another comes from the table.
    assert_eq!(m.window("opus"), Some(m.model("opus").unwrap().context));
    assert_eq!(m.window("gpt-x"), Some(272_000));
    assert_eq!(m.window("other"), None);

    let only_reserve = format!("{FULL}\n[seed]\nreserve_tokens = 12000\n");
    let seed = BackendManifest::parse(&only_reserve).unwrap().seed.unwrap();
    assert_eq!((seed.max_bytes, seed.windows.len()), (None, 0));

    for bad in [
        format!("{FULL}\n[seed]\nmax_bytes = 10\n"),
        format!("{FULL}\n[seed]\nreserve_tokens = 1\nunknown = 2\n"),
    ] {
        assert!(matches!(err(&bad), ManifestError::Toml(_)), "{bad}");
    }
    for bad in [
        format!("{FULL}\n[seed]\nreserve_tokens = 1\nmax_bytes = 0\n"),
        format!("{FULL}\n[seed]\nreserve_tokens = 1\n\n[seed.windows]\nm = 0\n"),
        format!("{FULL}\n[seed]\nreserve_tokens = 1\n\n[seed.windows]\n\"\" = 5\n"),
    ] {
        assert!(matches!(err(&bad), ManifestError::BadSeed { .. }), "{bad}");
    }
}

const PRESET: &str = r#"
[backend]
id = "kiro"
name = "Kiro"
kind = "cli"
protocol = "acp"

[install]
program = "kiro-cli"
args = ["acp", "--quiet"]
hint = "Install Kiro"
"#;

#[test]
fn a_preset_is_an_acp_agent_with_a_program_and_no_settings() {
    let m = BackendManifest::parse_preset(PRESET).unwrap();
    let install = m.install.as_ref().unwrap();
    assert_eq!(install.program, "kiro-cli");
    assert_eq!(install.args, ["acp", "--quiet"]);
    let preset = |text: String| BackendManifest::parse_preset(&text).unwrap_err();
    for (text, why) in [
        (
            format!(
                "{}\n[[models]]\nid = \"m\"\nname = \"M\"\ncontext = 10\nmax_output = 5\n",
                PRESET.replace("kind = \"cli\"", "kind = \"api\"")
            ),
            "kind",
        ),
        (
            PRESET.replace("protocol = \"acp\"", "protocol = \"other\""),
            "protocol",
        ),
        (
            PRESET.split("[install]").next().unwrap().to_owned(),
            "[install]",
        ),
        (
            format!("{PRESET}\n[settings.command]\ntype = \"string\"\n"),
            "[settings]",
        ),
        (
            format!(
                "{PRESET}\n[accounts]\nfolder_env = \"KIRO_HOME\"\nlogin = [\"in\"]\n\
                 logout = [\"out\"]\nstatus = [\"status\"]\nlogin_files = [\"auth.json\"]\n"
            ),
            "[accounts]",
        ),
        (
            PRESET.replace("hint = ", "version_args = [\"-c\", \"touch x\"]\nhint = "),
            "version_args",
        ),
    ] {
        let e = preset(text);
        assert!(
            matches!(&e, ManifestError::BadPreset { why: w } if w.contains(why)),
            "{why}: {e}"
        );
    }
    // A preset is still a backend.toml: its own checks come first.
    assert!(matches!(
        preset(PRESET.replace("program = \"kiro-cli\"", "program = \" \"")),
        ManifestError::BadInstall { .. }
    ));
    // A backend.toml without args starts its program bare.
    let full = BackendManifest::parse(FULL).unwrap();
    assert!(full.install.unwrap().args.is_empty());
}

const MODELS: &str = r#"
[[models]]
id = "sonnet"
name = "Sonnet"
context = 200000
max_output = 64000
default_effort = "high"

[[models]]
id = "opus"
name = "Opus again"
context = 10
max_output = 5
"#;

#[test]
fn a_model_list_adds_models_a_backend_does_not_list_yet() {
    let list = ModelList::parse(MODELS).unwrap();
    assert_eq!(list.models.len(), 2);
    let mut m = BackendManifest::parse(FULL).unwrap();
    let skipped = m.add_models(&list).unwrap();
    assert_eq!(skipped, ["opus"], "the backend's own entry wins");
    assert_eq!(m.model("opus").unwrap().name, "Opus");
    assert_eq!(m.model("sonnet").unwrap().context, 200_000);
    assert_eq!(m.default_model().unwrap().id, "opus");
    assert_eq!(m.windows().get("sonnet"), Some(&200_000));

    // An effort the backend does not take adds nothing.
    let mut m = BackendManifest::parse(FULL).unwrap();
    let odd = ModelList::parse(&MODELS.replace("\"high\"", "\"max\"")).unwrap();
    assert!(matches!(
        m.add_models(&odd),
        Err(ManifestError::BadModel { .. })
    ));
    assert!(m.model("sonnet").is_none());
}

#[test]
fn a_bad_model_list_is_refused() {
    let list = |text: &str| ModelList::parse(text).unwrap_err();
    assert!(matches!(list(""), ManifestError::Toml(_)));
    assert!(matches!(
        list("models = []"),
        ManifestError::BadModelList { .. }
    ));
    assert!(matches!(
        list(&MODELS.replace("id = \"opus\"", "id = \"sonnet\"")),
        ManifestError::DuplicateModel(id) if id == "sonnet"
    ));
    assert!(matches!(
        list(&format!("{MODELS}default = true\n")),
        ManifestError::BadModelList { .. }
    ));
    assert!(matches!(
        list(&MODELS.replace("context = 10", "context = 0")),
        ManifestError::BadModel { .. }
    ));
    assert!(matches!(
        list(&format!("{MODELS}\n[backend]\nid = \"x\"\n")),
        ManifestError::Toml(_)
    ));
}

#[test]
fn windows_join_the_seed_table_and_the_listed_models() {
    let seeded = format!("{FULL}\n[seed]\nreserve_tokens = 1\n\n[seed.windows]\nopus = 5\nx = 7\n");
    let w = BackendManifest::parse(&seeded).unwrap().windows();
    assert_eq!(w.get("x"), Some(&7));
    assert_eq!(
        w.get("opus"),
        Some(&1_000_000),
        "a listed model's context wins"
    );
}

/// `[tools]` says how the agent gets plugin tools (plugin API v3 14.1).
/// Without it a backend offers none; only an `api` backend runs them
/// natively.
#[test]
fn the_tools_table_says_how_plugin_tools_reach_the_agent() {
    let m = BackendManifest::parse(FULL).unwrap();
    assert_eq!(m.tools.plugin_tools, PluginTools::None);
    assert_eq!(m.tools.transport, McpTransport::Http);

    let mcp = format!("{FULL}\n[tools]\nplugin_tools = \"mcp\"\ntransport = \"stdio\"\n");
    let tools = BackendManifest::parse(&mcp).unwrap().tools;
    assert_eq!(tools.plugin_tools, PluginTools::Mcp);
    assert_eq!(tools.transport, McpTransport::Stdio);
    assert_eq!(tools.plugin_tools.name(), "mcp");

    let native = format!("{API}\n[tools]\nplugin_tools = \"native\"\n");
    let tools = BackendManifest::parse(&native).unwrap().tools;
    assert_eq!(tools.plugin_tools, PluginTools::Native);

    let cli_native = format!("{FULL}\n[tools]\nplugin_tools = \"native\"\n");
    assert!(matches!(err(&cli_native), ManifestError::BadTools { .. }));
    for bad in [
        format!("{FULL}\n[tools]\nplugin_tools = \"some\"\n"),
        format!("{FULL}\n[tools]\ntransport = \"pipe\"\n"),
        format!("{FULL}\n[tools]\nunknown = 1\n"),
    ] {
        assert!(matches!(err(&bad), ManifestError::Toml(_)), "{bad}");
    }
}
