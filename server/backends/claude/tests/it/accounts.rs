//! What Claude Code's `backend.toml` says about its environment.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use h7_backend_claude::ClaudeBackend;
use h7_backend_contract::{Backend, EnvChanges};

#[test]
fn an_added_account_takes_no_login_provider_or_model_from_the_server() {
    let backend = ClaudeBackend::new().unwrap();
    let gone = [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "ANTHROPIC_BASE_URL",
        "ANTHROPIC_CUSTOM_HEADERS",
        "ANTHROPIC_MODEL",
        "ANTHROPIC_NEW_THING",
        "ANTHROPIC_PROFILE",
        "CLAUDE_CODE_API_KEY_FILE_DESCRIPTOR",
        "CLAUDE_CODE_ATTRIBUTION_PROJECT",
        "CLAUDE_CODE_DISABLE_ACCOUNT_DIALOG",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_SESSION_ACCESS_TOKEN",
        "CLAUDE_CODE_SKIP_BEDROCK_AUTH",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_NEW_CLOUD",
        "CLAUDE_CODE_WEBSOCKET_AUTH_FILE_DESCRIPTOR",
        "CLAUDE_SECURESTORAGE_CONFIG_DIR",
    ];
    let kept = [
        "PATH",
        "CLAUDE_CODE_CLIENT_CERT",
        "CLAUDE_CODE_MAX_OUTPUT_TOKENS",
        "CLAUDE_CODE_SKIP_PROMPT_HISTORY",
        "CLAUDE_CODE_USE_POWERSHELL_TOOL",
    ];
    let folder = std::env::temp_dir().join("claude.k7fm2q9x");
    let inherited = gone.iter().chain(&kept);
    let made = backend
        .manifest()
        .account_env(&folder, inherited, &EnvChanges::new())
        .unwrap();
    assert_eq!(made.left_out, gone);
    for name in kept {
        assert!(!made.env.contains_key(name), "{name}");
    }
    let path = |p: std::path::PathBuf| Some(p.to_str().unwrap().to_owned());
    assert_eq!(
        made.env["ANTHROPIC_CONFIG_DIR"],
        path(folder.join("anthropic"))
    );
    assert_eq!(made.env["CLAUDE_CONFIG_DIR"], path(folder));
}

// The variables of the 0.5 list of markers:
// with them a claude acts as part of the session H7 was started from.
#[test]
fn a_parent_sessions_variables_go_and_a_persons_settings_stay() {
    let backend = ClaudeBackend::new().unwrap();
    let env = backend.manifest().without_nested(&EnvChanges::new());
    assert!(env.values().all(Option::is_none));
    for name in [
        "CLAUDECODE",
        "CLAUDE_CODE_ENTRYPOINT",
        "CLAUDE_CODE_SSE_PORT",
        "CLAUDE_CODE_SESSION_ID",
        "CLAUDE_CODE_CHILD_SESSION",
        "CLAUDE_CODE_BRIDGE_SESSION_ID",
        "CLAUDE_CODE_REMOTE",
        "CLAUDE_CODE_REMOTE_SESSION_ID",
        "CLAUDE_CODE_MESSAGING_SOCKET",
        "CLAUDE_CODE_MESSAGING_TOKEN",
        "CLAUDE_CODE_CHILD_NOTES_DIR",
        "CLAUDE_CODE_EXECPATH",
        "CLAUDE_CODE_SESSION_ATTENDED",
        "CLAUDE_CODE_STARTER_READS_FOLDER_SETTINGS",
        "CLAUDE_CODE_FORWARD_SUBAGENT_TEXT",
        "CLAUDE_PID",
        "CLAUDE_EFFORT",
    ] {
        assert!(env.contains_key(name), "{name} stays");
    }
    for name in [
        "ANTHROPIC_API_KEY",
        "CLAUDE_CONFIG_DIR",
        "CLAUDE_CODE_OAUTH_TOKEN",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_EFFORT_LEVEL",
        "CLAUDE_CODE_CLIENT_CERT",
    ] {
        assert!(!env.contains_key(name), "{name} goes");
    }
}

#[test]
fn a_key_or_an_address_in_its_settings_outranks_the_login() {
    let backend = ClaudeBackend::new().unwrap();
    let accounts = backend.manifest().accounts.clone().unwrap();
    for (name, diverts) in [
        ("ANTHROPIC_API_KEY", true),
        ("ANTHROPIC_AUTH_TOKEN", true),
        ("ANTHROPIC_BASE_URL", true),
        ("ANTHROPIC_CUSTOM_HEADERS", true),
        ("CLAUDE_CODE_USE_BEDROCK", true),
        ("CLAUDE_CONFIG_DIR", true),
        ("ANTHROPIC_MODEL", false),
        ("ANTHROPIC_DEFAULT_OPUS_MODEL", false),
        ("CLAUDE_CODE_MAX_OUTPUT_TOKENS", false),
    ] {
        assert_eq!(accounts.diverts(name), diverts, "{name}");
    }
    assert_eq!(accounts.settings.unwrap().keys, ["apiKeyHelper"]);
    assert!(
        accounts
            .model_env
            .contains_key("CLAUDE_CODE_DISABLE_MODEL_ACCESS_FALLBACK")
    );
}
