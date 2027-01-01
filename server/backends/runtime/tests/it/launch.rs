#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use h7_backend_runtime::launch::{
    SpawnError, command, effective_path, parse_version, resolve_program, version_cmp,
};
use h7_backend_runtime::{LaunchSpec, codes};
use h7_warden::{SecretName, SecretValue, Vault};
// Only the Unix tests (scripts, process groups) use these.
#[cfg(unix)]
use h7_backend_runtime::SecretEnv;
#[cfg(unix)]
use h7_backend_runtime::launch::{DetectError, detect};
#[cfg(unix)]
use h7_warden::VaultError;

/// Held while a test writes a script it runs or starts a process: a fork
/// in another test thread could otherwise hold the script open for writing
/// when it is run (ETXTBSY).
static SPAWN_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn vault() -> Vault {
    let mut v = Vault::new();
    v.insert(
        SecretName::new("CLAUDE_KEY").unwrap(),
        SecretValue::new("sk-test-1".into()),
    );
    v
}

fn touch(dir: &Path, name: &str) -> PathBuf {
    let file = dir.join(name);
    std::fs::write(&file, "").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    file
}

fn path_of(dirs: &[&Path]) -> std::ffi::OsString {
    std::env::join_paths(dirs).unwrap()
}

#[test]
fn a_bare_name_is_found_in_absolute_path_folders_only() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let found = touch(b.path(), "agent");
    let path = std::env::join_paths([Path::new("relative/bin"), a.path(), b.path()]).unwrap();
    assert_eq!(
        resolve_program(Path::new("agent"), Some(&path), false).unwrap(),
        found
    );
    let err = resolve_program(Path::new("missing"), Some(&path), false).unwrap_err();
    assert!(matches!(&err, SpawnError::NotFound { program, hint: None } if program == "missing"));
    assert_eq!(err.code(), codes::SPAWN_FAILED);
    assert!(resolve_program(Path::new("agent"), None, false).is_err());
    // A path is taken as it is.
    assert_eq!(
        resolve_program(Path::new("/opt/x/agent"), None, false).unwrap(),
        PathBuf::from("/opt/x/agent")
    );
}

#[test]
fn windows_finds_exe_before_cmd_and_takes_a_named_extension() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let shim = touch(a.path(), "claude.cmd");
    let exe = touch(b.path(), "claude.exe");
    // The first folder with either wins, as Windows' own lookup does.
    assert_eq!(
        resolve_program(
            Path::new("claude"),
            Some(&path_of(&[a.path(), b.path()])),
            true
        )
        .unwrap(),
        shim
    );
    assert_eq!(
        resolve_program(
            Path::new("claude"),
            Some(&path_of(&[b.path(), a.path()])),
            true
        )
        .unwrap(),
        exe
    );
    assert_eq!(
        resolve_program(
            Path::new("claude.exe"),
            Some(&path_of(&[a.path(), b.path()])),
            true
        )
        .unwrap(),
        exe
    );
}

#[cfg(unix)]
#[test]
fn a_file_that_is_not_executable_is_skipped() {
    use std::os::unix::fs::PermissionsExt;
    let a = tempfile::tempdir().unwrap();
    let file = a.path().join("agent");
    std::fs::write(&file, "").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(resolve_program(Path::new("agent"), Some(&path_of(&[a.path()])), false).is_err());
}

#[test]
fn the_launch_path_comes_from_its_env_first() {
    let mut env = std::collections::BTreeMap::new();
    env.insert("PATH".to_owned(), Some("/only/here".to_owned()));
    assert_eq!(
        effective_path(&env).as_deref(),
        Some(OsStr::new("/only/here"))
    );
    env.insert("PATH".to_owned(), None);
    assert_eq!(effective_path(&env), None);
}

#[cfg(unix)]
#[test]
fn a_command_gets_env_changes_and_its_secrets() {
    let mut spec = LaunchSpec::new("sh", "/");
    spec.env.insert("SET_ME".into(), Some("1".into()));
    spec.env.insert("REMOVE_ME".into(), None);
    spec.secrets.push(SecretEnv {
        env: "ANTHROPIC_API_KEY".into(),
        secret: "CLAUDE_KEY".into(),
    });
    let cmd = command(&spec, &vault()).unwrap();
    let envs: Vec<(String, Option<String>)> = cmd
        .as_std()
        .get_envs()
        .map(|(k, v)| {
            (
                k.to_string_lossy().into_owned(),
                v.map(|v| v.to_string_lossy().into_owned()),
            )
        })
        .collect();
    assert!(envs.contains(&("SET_ME".into(), Some("1".into()))));
    assert!(envs.contains(&("REMOVE_ME".into(), None)));
    assert!(envs.contains(&("ANTHROPIC_API_KEY".into(), Some("sk-test-1".into()))));
}

#[test]
fn a_missing_program_carries_the_install_hint() {
    let empty = tempfile::tempdir().unwrap();
    let mut spec = LaunchSpec::new("missing-agent", "/")
        .with_hint(Some("npm install -g missing-agent".into()));
    spec.env
        .insert("PATH".into(), Some(empty.path().display().to_string()));
    let err = command(&spec, &vault()).err().unwrap();
    assert!(
        matches!(&err, SpawnError::NotFound { hint: Some(h), .. } if h == "npm install -g missing-agent"),
        "{err:?}"
    );
}

#[test]
fn versions_are_read_and_compared_by_number() {
    assert_eq!(
        parse_version("claude 2.1.14 (Claude Code)").as_deref(),
        Some("2.1.14")
    );
    assert_eq!(
        parse_version("codex-cli 0.178.0").as_deref(),
        Some("0.178.0")
    );
    assert_eq!(parse_version("v1.2").as_deref(), Some("1.2"));
    assert_eq!(parse_version("no version here"), None);
    assert_eq!(version_cmp("0.10.0", "0.9.9"), std::cmp::Ordering::Greater);
    assert_eq!(version_cmp("1.2", "1.2.0"), std::cmp::Ordering::Equal);
    assert_eq!(version_cmp("2.0.1", "2.1"), std::cmp::Ordering::Less);
}

#[cfg(unix)]
fn install(min: &str, checked: &str) -> h7_backend_contract::Install {
    h7_backend_contract::Install {
        program: "agent".into(),
        min_version: Some(min.into()),
        checked_version: Some(checked.into()),
        version_args: vec!["--version".into()],
        hint: "npm install -g agent".into(),
        nested_env: Vec::new(),
        args: Vec::new(),
    }
}

#[cfg(unix)]
fn path_env(dir: &Path) -> std::collections::BTreeMap<String, Option<String>> {
    std::collections::BTreeMap::from([("PATH".to_owned(), Some(dir.display().to_string()))])
}

#[cfg(unix)]
#[tokio::test]
async fn detect_reads_the_version_and_flags_drift() {
    let _lock = SPAWN_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let file = touch(dir.path(), "agent");
    std::fs::write(&file, "#!/bin/sh\necho \"agent 1.2.3\"\n").unwrap();
    let found = detect(
        Path::new("agent"),
        &install("1.0.0", "1.2.0"),
        &path_env(dir.path()),
        std::time::Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert_eq!((found.version.as_str(), found.drifted), ("1.2.3", true));
    let same = detect(
        Path::new("agent"),
        &install("1.0.0", "1.2.3"),
        &path_env(dir.path()),
        std::time::Duration::from_secs(5),
    )
    .await
    .unwrap();
    assert!(!same.drifted);
}

#[cfg(unix)]
#[tokio::test]
async fn detect_refuses_a_cli_older_than_the_minimum_with_the_install_hint() {
    let _lock = SPAWN_LOCK.lock().await;
    let dir = tempfile::tempdir().unwrap();
    let file = touch(dir.path(), "agent");
    std::fs::write(&file, "#!/bin/sh\necho \"agent 0.9.0\" >&2\n").unwrap();
    let err = detect(
        Path::new("agent"),
        &install("1.0.0", "1.2.0"),
        &path_env(dir.path()),
        std::time::Duration::from_secs(5),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, DetectError::TooOld { found, min, hint, .. } if found == "0.9.0" && min == "1.0.0" && hint == "npm install -g agent"),
        "{err:?}"
    );
    assert_eq!(err.code(), codes::VERSION);
}

#[cfg(unix)]
#[tokio::test]
async fn detect_names_the_hint_for_a_missing_cli_and_times_out_a_stuck_one() {
    let _lock = SPAWN_LOCK.lock().await;
    let empty = tempfile::tempdir().unwrap();
    let err = detect(
        Path::new("agent"),
        &install("1.0.0", "1.0.0"),
        &path_env(empty.path()),
        std::time::Duration::from_secs(5),
    )
    .await
    .unwrap_err();
    assert!(
        matches!(&err, DetectError::Spawn(SpawnError::NotFound { hint: Some(h), .. }) if h == "npm install -g agent"),
        "{err:?}"
    );
    assert_eq!(err.code(), codes::SPAWN_FAILED);
    let dir = tempfile::tempdir().unwrap();
    let file = touch(dir.path(), "agent");
    std::fs::write(&file, "#!/bin/sh\nexec /bin/sleep 30\n").unwrap();
    let err = detect(
        Path::new("agent"),
        &install("1.0.0", "1.0.0"),
        &path_env(dir.path()),
        std::time::Duration::from_millis(300),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, DetectError::TimedOut { .. }), "{err:?}");
}

#[cfg(unix)]
#[test]
fn a_missing_or_badly_named_secret_names_what_is_missing_and_never_a_value() {
    let mut spec = LaunchSpec::new("sh", "/");
    spec.secrets.push(SecretEnv {
        env: "K".into(),
        secret: "NOPE".into(),
    });
    let err = command(&spec, &vault()).err().unwrap();
    match &err {
        SpawnError::Secret {
            env,
            secret,
            source,
        } => {
            assert_eq!((env.as_str(), secret.as_str()), ("K", "NOPE"));
            assert_eq!(source, &VaultError::Missing("NOPE".into()));
        }
        other => panic!("{other:?}"),
    }
    spec.secrets[0].secret = "bad name!".into();
    assert!(matches!(
        command(&spec, &vault()),
        Err(SpawnError::Secret { .. })
    ));
}

#[cfg(unix)]
#[tokio::test]
async fn a_spawned_child_reads_its_secret_from_its_environment() {
    let _lock = SPAWN_LOCK.lock().await;
    use tokio::io::AsyncReadExt;
    let mut spec = LaunchSpec::new("sh", "/");
    spec.args = vec!["-c".into(), "printf %s \"$ANTHROPIC_API_KEY\"".into()];
    spec.secrets.push(SecretEnv {
        env: "ANTHROPIC_API_KEY".into(),
        secret: "CLAUDE_KEY".into(),
    });
    let mut spawned = h7_backend_runtime::launch::spawn(&spec, &vault()).unwrap();
    assert!(spawned.pid.is_some());
    let mut out = String::new();
    spawned.stdout.read_to_string(&mut out).await.unwrap();
    assert_eq!(out, "sk-test-1");
    assert!(spawned.child.wait().await.unwrap().success());
}

/// Gone or a zombie. `ps` rather than /proc, which macOS does not have.
#[cfg(unix)]
fn dead(pid: u32) -> bool {
    let out = std::process::Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let stat = String::from_utf8_lossy(&out.stdout);
    let stat = stat.trim();
    stat.is_empty() || stat.starts_with('Z')
}

#[cfg(unix)]
#[tokio::test]
async fn killing_the_tree_kills_what_the_cli_started() {
    let _lock = SPAWN_LOCK.lock().await;
    use tokio::io::AsyncBufReadExt;
    let mut spec = LaunchSpec::new("sh", "/");
    spec.args = vec!["-c".into(), "sleep 30 & echo $!; wait".into()];
    let spawned = h7_backend_runtime::launch::spawn(&spec, &Vault::new()).unwrap();
    let mut lines = tokio::io::BufReader::new(spawned.stdout).lines();
    let grandchild: u32 = lines
        .next_line()
        .await
        .unwrap()
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert!(!dead(grandchild));
    spawned.tree.kill();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while !dead(grandchild) {
        assert!(
            std::time::Instant::now() < deadline,
            "the background sleep outlived its tree"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn a_program_that_is_not_there_fails_to_spawn_with_a_code() {
    let _lock = SPAWN_LOCK.lock().await;
    let spec = LaunchSpec::new("/definitely/not/here/agent", "/");
    let err = h7_backend_runtime::launch::spawn(&spec, &Vault::new())
        .err()
        .unwrap();
    assert!(matches!(err, SpawnError::Io { .. }));
    assert_eq!(err.code(), codes::SPAWN_FAILED);
}
