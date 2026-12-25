//! `/plugin <command>`: runs the Python install handler (`tools/h7pkg`),
//! the same engine as `h7 plugin <command>`. Both find Python the same
//! way: `py -3`, then `python3`, then `python` on `PATH`, trying the
//! `WindowsApps` aliases last (Microsoft Store Python and the Python
//! install manager live there, next to the stubs that only point to the
//! Store and fail when run), and taking the first that runs and is
//! Python 3.9 or later.
//!
//! `reset-defaults` needs no Python: the default plugins ship in this
//! binary, so it runs [`seed::reset`] here.
//!
//! `install` and `update` do not run the handler: they run the Rust
//! engine ([`engine`]) from the signed index, as `/plugins` does, through
//! [`commands`] (the same code as `h7 plugin install` and `update`).

use std::env;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;

use crate::seed;

pub mod commands;
#[cfg_attr(not(test), allow(dead_code))]
pub mod engine;
#[cfg_attr(not(test), allow(dead_code))]
pub mod index;
#[cfg_attr(not(test), allow(dead_code))]
pub mod job;
#[cfg_attr(not(test), allow(dead_code))]
pub mod keys;
#[cfg_attr(not(test), allow(dead_code))]
pub mod prompt;
#[cfg_attr(not(test), allow(dead_code))]
pub mod resolve;
#[cfg_attr(not(test), allow(dead_code))]
pub mod tarball;

/// The ways to start Python, in the order they are tried.
pub const CANDIDATES: &[(&str, &[&str])] = &[("py", &["-3"]), ("python3", &[]), ("python", &[])];

pub const NO_PYTHON: &str = "/plugin needs Python 3.9 or later, and none was found (tried py -3, \
     python3 and python). Install it from https://www.python.org/downloads/ or the Microsoft \
     Store and try again; if it is installed, check that it is on PATH or that its app \
     execution aliases are turned on in Windows settings. The default plugins work without it, and so does /plugin reset-defaults.";

/// What a command printed, and whether it failed.
pub struct Output {
    pub lines: Vec<String>,
    pub failed: bool,
}

impl Output {
    fn failed(text: impl Into<String>) -> Output {
        Output {
            lines: vec![text.into()],
            failed: true,
        }
    }
}

/// The branch this binary was built from: where the handler looks for the
/// registry unless told otherwise (`build.rs`; `master` without one).
pub const REGISTRY_REF: &str = env!("H7_REGISTRY_REF");

/// Held while a `/plugin` command runs: each reads the whole lockfile
/// first and writes it back last, so two at once would lose one's change.
static RUNNING: Mutex<()> = Mutex::new(());

/// The `/plugin` subcommands the app may run. Anything else (granting a
/// plugin a permission, say: `h7-server plugin allow`, in a shell) is
/// refused before Python runs.
pub const ALLOWED: &[&str] = &[
    "search",
    "available",
    "info",
    "install",
    "update",
    "remove",
    "list",
    "reset-defaults",
    "help",
];

/// What `/plugin` with no command (or `help`) shows in a window: one
/// notice, with only the commands a window runs. `h7 plugin --help` has
/// the rest (new, check, test, dev, publish...), which run in a shell.
pub const IN_APP_HELP: &str = "\
/plugin <command>   (/plugins opens the plugin manager)

  search [text]             List registry plugins, or those matching text
  info <name>               Show a plugin's details
  install <name>...         Install plugins from the signed index
  update [name...]          Update plugins, all without names
  remove <name>...          Remove plugins; their data is kept
  list                      List installed plugins
  reset-defaults [name...]  Bring the default plugins back as H7 ships them
  settings <name>           Edit a plugin's settings

`h7 plugin --help` in a shell lists every command and option.";

/// Runs `/plugin <args>` for the H7 home `home`, after any other running.
/// The text is split like a shell would split it: `"C:\My Plugins"` or
/// `'>=1.0, <2.0'` is one argument.
pub fn run(home: &Path, args: &str) -> Output {
    match split(args) {
        Ok(words) => run_argv(home, &words),
        Err(e) => Output::failed(format!("error: {e}")),
    }
}

/// Runs `/plugin` with its arguments as given.
pub fn run_argv(home: &Path, words: &[String]) -> Output {
    // `available` only reads (a plugin manager's Browse, which may wait
    // on the network): it never holds back a command that writes, and
    // takes back no rules, which needs the lock.
    let writes = command_of(words) != Some("available");
    let _one_at_a_time = writes.then(|| RUNNING.lock().unwrap_or_else(|p| p.into_inner()));
    match command_of(words) {
        None | Some("help") => {
            return Output {
                lines: vec![IN_APP_HELP.to_string()],
                failed: false,
            };
        }
        Some("reset-defaults") => return reset_defaults(home, &reset_words(words)),
        Some("allow") => {
            return Output::failed(
                "error: /plugin cannot grant permissions; a plugin asks when it needs one \
                 (or run `h7-server plugin allow <name> <permission>` in a shell)",
            );
        }
        Some(command) if command.starts_with('-') || !ALLOWED.contains(&command) => {
            return Output::failed(format!(
                "error: unknown /plugin command: {command} (they are {})",
                ALLOWED.join(", ")
            ));
        }
        Some("install" | "update") => {
            return match commands::parse(words) {
                Some(Ok(request)) => {
                    let mut stale = Vec::new();
                    prune_install_rules(home, &mut stale);
                    let mut out = commands::run_in_app(home, &request);
                    prune_install_rules(home, &mut stale);
                    if !stale.is_empty() {
                        out.lines.extend(stale);
                        out.failed = true;
                    }
                    out
                }
                Some(Err(problem)) => Output::failed(format!("error: {problem}")),
                None => Output::failed(format!("error: {}", commands::USAGE)),
            };
        }
        _ => {}
    }
    let Some(python) = find_python(env::var_os("PATH")) else {
        return Output::failed(NO_PYTHON);
    };
    let Some(handler) = find_handler() else {
        return Output::failed(
            "the plugin handler (h7pkg) is missing: it belongs next to h7-server, \
             or set H7_PKG to its folder",
        );
    };
    let mut command = python.command();
    command.args(["-I", "-B"]).arg(&handler).arg("--json");
    command
        .env("H7_HOME", home)
        .env("H7_VERSION", env!("CARGO_PKG_VERSION"))
        .env("H7_DEFAULT_REF", REGISTRY_REF)
        .env("PYTHONIOENCODING", "utf-8")
        .env("PYTHONDONTWRITEBYTECODE", "1");
    if let Ok(exe) = env::current_exe() {
        command.env("H7_SERVER", exe);
    }
    // `list` marks the v1 plugins this H7 does not load: every one, while
    // the gate is on (spec 20.1). Unset: no gate.
    if crate::plugins::v1_gate_on() {
        command.env("H7_V1_GATE", "on");
    } else {
        command.env_remove("H7_V1_GATE");
    }
    let argv = serde_json::to_string(words).unwrap_or_else(|_| "[]".into());
    // Before, so a plugin installed under a gone one's name starts with
    // none of its rules; after, for what this command removed or updated.
    let mut stale = Vec::new();
    if writes {
        prune_install_rules(home, &mut stale);
    }
    match exchange(command, &argv) {
        Ok(out) => {
            let mut out = read_result(&out);
            if writes {
                prune_install_rules(home, &mut stale);
            }
            if !stale.is_empty() {
                out.lines.extend(stale);
                out.failed = true;
            }
            out
        }
        Err(e) => Output::failed(format!("could not run {}: {e}", python.describe())),
    }
}

/// Takes back the rules written when the user allowed a plugin's
/// read-only tools at install, for a plugin that is gone (removed, here
/// or from a shell) or a tool an update made no longer read-only, so a
/// later install asks again. A plugin whose remove was refused keeps
/// them. A failure is added to `errors`.
fn prune_install_rules(home: &Path, errors: &mut Vec<String>) {
    if let Err(e) = h7_core::config::prune_install_rules(home) {
        errors.push(format!(
            "error: install rules of removed or updated plugins could not be taken back: {e}"
        ));
    }
}

/// [`h7_core::config::prune_install_rules`] after any running `/plugin`
/// command, never during one: for the server's start.
pub fn prune_install_rules_now(home: &Path) -> Result<Vec<String>, h7_core::config::ConfigError> {
    let _one_at_a_time = RUNNING.lock().unwrap_or_else(|p| p.into_inner());
    h7_core::config::prune_install_rules(home)
}

/// The subcommand in `words`: the first word that is not an option
/// (`--registry` and `--ref` take the word after them). `None`: help.
fn command_of(words: &[String]) -> Option<&str> {
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--registry" | "--ref" => {
                words.next();
            }
            "--force" | "-h" | "--help" => {}
            w if w.starts_with("--registry=") || w.starts_with("--ref=") => {}
            w => return Some(w),
        }
    }
    None
}

/// The words of `/plugin reset-defaults` after its command, wherever the
/// options came (`--force reset-defaults saver`): the command and the
/// registry options, which it does not use, left out.
fn reset_words(words: &[String]) -> Vec<String> {
    let mut kept = Vec::new();
    let mut command = false;
    let mut words = words.iter();
    while let Some(word) = words.next() {
        match word.as_str() {
            "--registry" | "--ref" => {
                words.next();
            }
            w if w.starts_with("--registry=") || w.starts_with("--ref=") => {}
            w if !command && !w.starts_with('-') => command = true,
            _ => kept.push(word.clone()),
        }
    }
    kept
}

/// Runs `command` with `input` on its stdin; what it wrote to stdout and
/// stderr, and its status.
fn exchange(mut command: Command, input: &str) -> std::io::Result<std::process::Output> {
    use std::io::Write;
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = child.stdin.take() {
        // A handler that exits without reading is reported by its output.
        let _ = stdin.write_all(input.as_bytes());
    }
    child.wait_with_output()
}

/// The handler's result: its JSON on stdout. Without it (an older handler,
/// or a crash), its exit and the last lines it wrote to stderr.
fn read_result(out: &std::process::Output) -> Output {
    #[derive(serde::Deserialize)]
    struct Result {
        code: i32,
        lines: Vec<String>,
    }
    let stdout = String::from_utf8_lossy(&out.stdout);
    let parsed = (stdout.lines().rev())
        .find(|l| l.trim_start().starts_with('{'))
        .and_then(|l| serde_json::from_str::<Result>(l).ok());
    if let Some(result) = parsed {
        return Output {
            // One notice per line the handler gives: a line of many
            // (a usage) stays one notice, not one per row.
            lines: (result.lines.iter())
                .map(|l| l.trim_end().trim_start_matches(['\r', '\n']))
                .filter(|l| !l.trim().is_empty())
                .map(String::from)
                .collect(),
            failed: result.code != 0 || !out.status.success(),
        };
    }
    let stderr = String::from_utf8_lossy(&out.stderr);
    let mut lines: Vec<String> = (stderr.lines().rev())
        .filter(|l| !l.trim().is_empty())
        .take(5)
        .map(String::from)
        .collect();
    lines.reverse();
    lines.insert(
        0,
        format!("error: the plugin handler failed ({})", out.status),
    );
    Output {
        lines,
        failed: true,
    }
}

/// Splits `/plugin` text into arguments: on whitespace, except inside
/// `"..."` or `'...'`; a backslash is an ordinary character (Windows
/// paths).
pub fn split(text: &str) -> std::result::Result<Vec<String>, String> {
    let mut words = Vec::new();
    let mut word = String::new();
    let mut in_word = false;
    let mut quote: Option<char> = None;
    for c in text.chars() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => word.push(c),
            None if c == '"' || c == '\'' => {
                quote = Some(c);
                in_word = true;
            }
            None if c.is_whitespace() => {
                if in_word {
                    words.push(std::mem::take(&mut word));
                    in_word = false;
                }
            }
            None => {
                word.push(c);
                in_word = true;
            }
        }
    }
    if let Some(q) = quote {
        return Err(format!("a {q} is not closed"));
    }
    if in_word {
        words.push(word);
    }
    Ok(words)
}

/// `/plugin reset-defaults [--force] [name...]`, without Python.
fn reset_defaults(home: &Path, words: &[String]) -> Output {
    let force = words.iter().any(|w| w == "--force");
    let names: Vec<String> = words.iter().filter(|w| *w != "--force").cloned().collect();
    match seed::reset(home, &names, force) {
        Ok(lines) => Output {
            lines,
            failed: false,
        },
        Err(e) => Output::failed(format!("error: {e}")),
    }
}

/// A way to start Python: a program and the arguments before the script.
#[derive(Debug, Clone, PartialEq)]
pub struct Python {
    pub program: PathBuf,
    pub args: Vec<String>,
}

impl Python {
    fn command(&self) -> Command {
        let mut command = Command::new(&self.program);
        command.args(&self.args);
        no_window(&mut command);
        command
    }

    fn describe(&self) -> String {
        let mut text = self.program.display().to_string();
        for arg in &self.args {
            text.push(' ');
            text.push_str(arg);
        }
        text
    }

    /// It runs, and is Python 3.9 or later.
    fn works(&self) -> bool {
        let check = "import sys; sys.exit(0 if sys.version_info >= (3, 9) else 1)";
        self.command()
            .args(["-c", check])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    }
}

/// The first of [`CANDIDATES`] on `path` that works.
pub fn find_python(path: Option<OsString>) -> Option<Python> {
    candidates(path).into_iter().find(Python::works)
}

/// Every candidate found on `path`, in order, with the `WindowsApps`
/// aliases after all the others: they may be real installs (Microsoft
/// Store Python, the Python install manager) or stubs, which
/// [`Python::works`] turns down because they exit with an error.
pub fn candidates(path: Option<OsString>) -> Vec<Python> {
    let dirs: Vec<PathBuf> = path
        .map(|p| env::split_paths(&p).collect())
        .unwrap_or_default();
    let mut found = Vec::new();
    let mut aliases = Vec::new();
    for (name, args) in CANDIDATES {
        let file = format!("{name}{}", env::consts::EXE_SUFFIX);
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        let hits: Vec<PathBuf> = dirs
            .iter()
            .map(|d| d.join(&file))
            .filter(|p| present(p))
            .collect();
        if let Some(program) = hits.iter().find(|p| !windows_apps(p)) {
            found.push(Python {
                program: program.clone(),
                args,
            });
        } else if let Some(program) = hits.into_iter().next() {
            aliases.push(Python { program, args });
        }
    }
    found.extend(aliases);
    found
}

/// A file, or an app execution alias (a reparse point that a plain
/// `is_file` may fail to open).
fn present(path: &Path) -> bool {
    path.is_file() || path.symlink_metadata().is_ok_and(|m| !m.is_dir())
}

/// In a `WindowsApps` folder, where Windows keeps app execution aliases.
fn windows_apps(path: &Path) -> bool {
    path.components().any(|c| {
        c.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case("WindowsApps")
    })
}

/// The handler's folder: `$H7_PKG`, else `h7pkg` next to this executable,
/// else, in a development build only, the repo's `tools/h7pkg`. A release
/// build never looks there: that is a folder of the machine it was built
/// on (`D:\a\h7\h7\tools\h7pkg` on CI).
fn find_handler() -> Option<PathBuf> {
    let set = env::var_os("H7_PKG")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from);
    let beside = env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|d| d.join("h7pkg")));
    let repo = cfg!(debug_assertions)
        .then(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tools/h7pkg"));
    [set, beside, repo]
        .into_iter()
        .flatten()
        .find(|dir| dir.join("__main__.py").is_file())
}

#[cfg(windows)]
pub(crate) fn no_window(command: &mut Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    command.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(crate) fn no_window(_: &mut Command) {}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::fs;

    use super::*;

    fn touch(path: &Path) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, "").unwrap();
    }

    fn exe(name: &str) -> String {
        format!("{name}{}", env::consts::EXE_SUFFIX)
    }

    #[test]
    fn candidates_come_in_order_with_the_windows_apps_aliases_last() {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path().join("Microsoft").join("WindowsApps");
        let a = temp.path().join("a");
        let b = temp.path().join("b");
        touch(&store.join(exe("python3")));
        touch(&a.join(exe("python")));
        touch(&b.join(exe("py")));
        touch(&b.join(exe("python")));
        let path = env::join_paths([&store, &a, &b]).unwrap();
        let found = candidates(Some(path));
        assert_eq!(
            found,
            [
                Python {
                    program: b.join(exe("py")),
                    args: vec!["-3".into()]
                },
                Python {
                    program: a.join(exe("python")),
                    args: vec![]
                },
                Python {
                    program: store.join(exe("python3")),
                    args: vec![]
                },
            ]
        );
        assert_eq!(candidates(None), []);
    }

    #[test]
    fn store_python_alone_is_a_candidate() {
        let temp = tempfile::tempdir().unwrap();
        let store = temp.path().join("Microsoft").join("WindowsApps");
        touch(&store.join(exe("python3")));
        touch(&store.join(exe("python")));
        let found = candidates(Some(store.clone().into()));
        assert_eq!(
            found,
            [
                Python {
                    program: store.join(exe("python3")),
                    args: vec![]
                },
                Python {
                    program: store.join(exe("python")),
                    args: vec![]
                },
            ]
        );
    }

    #[test]
    fn without_python_the_message_is_clear() {
        let temp = tempfile::tempdir().unwrap();
        assert_eq!(find_python(Some(temp.path().into())), None);
        assert!(NO_PYTHON.contains("python.org"));
    }

    #[test]
    fn reset_defaults_needs_no_python() {
        let home = tempfile::tempdir().unwrap();
        seed::seed(home.path()).unwrap();
        fs::remove_dir_all(home.path().join("scripts/saver")).unwrap();
        seed::seed(home.path()).unwrap();
        let out = run(home.path(), "reset-defaults saver");
        assert!(!out.failed);
        assert_eq!(out.lines, ["restored saver"]);
        // Options before the command, as Python takes them.
        fs::remove_dir_all(home.path().join("scripts/saver")).unwrap();
        let out = run(home.path(), "--force reset-defaults saver");
        assert!(!out.failed, "{:?}", out.lines);
        // --force counted: what saver needs is put back as shipped too.
        assert_eq!(out.lines[0], "restored saver");
        let out = run(home.path(), "reset-defaults nope");
        assert!(out.failed);
        assert!(out.lines[0].starts_with("error: nope is not a default plugin"));
    }

    #[test]
    fn a_removed_plugin_loses_its_install_rules() {
        let home = tempfile::tempdir().unwrap();
        let home = home.path();
        touch(&home.join("scripts/kept/plugin.toml"));
        fs::write(
            home.join("scripts/kept/plugin.toml"),
            "[tools.status]\nread_only = true\n",
        )
        .unwrap();
        for plugin in ["gone", "kept"] {
            h7_core::config::allow_install_rules(home, plugin, &["status"]).unwrap();
        }
        // As the remove leaves it: one folder gone, the other refused.
        let mut errors = vec![];
        prune_install_rules(home, &mut errors);
        assert!(errors.is_empty(), "{errors:?}");
        assert!(h7_core::config::install_rules(home, "gone").is_empty());
        assert_eq!(
            h7_core::config::install_rules(home, "kept"),
            ["mcp__h7__kept_status"]
        );
    }

    // Each `/plugin` ran on its own thread with no lock: two that overlapped
    // each wrote back the lockfile they had read.
    #[test]
    fn one_plugin_command_runs_at_a_time() {
        let home = tempfile::tempdir().unwrap();
        seed::seed(home.path()).unwrap();
        fs::remove_dir_all(home.path().join("scripts/saver")).unwrap();
        seed::seed(home.path()).unwrap();
        let running = RUNNING.lock().unwrap();
        let path = home.path().to_path_buf();
        let second = std::thread::spawn(move || run(&path, "reset-defaults saver"));
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!second.is_finished());
        assert!(!home.path().join("scripts/saver").exists());
        drop(running);
        assert_eq!(second.join().unwrap().lines, ["restored saver"]);
    }

    // The server's start took back rules while a `/plugin update` had the
    // plugin's folder moved aside.
    #[test]
    fn the_start_prune_waits_for_a_running_plugin_command() {
        let home = tempfile::tempdir().unwrap();
        h7_core::config::allow_install_rules(home.path(), "gone", &["status"]).unwrap();
        let running = RUNNING.lock().unwrap();
        let path = home.path().to_path_buf();
        let start = std::thread::spawn(move || prune_install_rules_now(&path).unwrap());
        std::thread::sleep(std::time::Duration::from_millis(300));
        assert!(!start.is_finished());
        drop(running);
        assert_eq!(start.join().unwrap(), ["mcp__h7__gone_status"]);
    }

    #[test]
    fn arguments_split_like_a_shell_keeping_backslashes() {
        let words = split(r#"install "C:\My Plugins\x" '>=1.0, <2.0'  a"b c"d"#).unwrap();
        assert_eq!(
            words,
            ["install", r"C:\My Plugins\x", ">=1.0, <2.0", "ab cd"]
        );
        assert_eq!(split("  ").unwrap(), Vec::<String>::new());
        assert_eq!(split("''").unwrap(), [""]);
        assert!(split("info \"open").is_err());
    }

    #[test]
    fn only_the_listed_commands_run() {
        let home = tempfile::tempdir().unwrap();
        let out = run(home.path(), "allow discord manage");
        assert!(out.failed);
        assert!(
            out.lines[0].contains("cannot grant permissions"),
            "{:?}",
            out.lines
        );
        let out = run(home.path(), "frobnicate");
        assert!(out.failed);
        assert!(
            out.lines[0].contains("unknown /plugin command"),
            "{:?}",
            out.lines
        );
    }

    #[test]
    fn the_result_is_read_from_stdout_and_stderr_stays_out() {
        let mut out = std::process::Output {
            status: ok_status(),
            stdout: Vec::new(),
            stderr: Vec::new(),
        };
        out.stdout = b"noise\n{\"code\": 0, \"lines\": [\"installed a 1.0.0\", \"\"]}\n".to_vec();
        out.stderr = b"Traceback: a warning\n".to_vec();
        let result = read_result(&out);
        assert!(!result.failed);
        assert_eq!(result.lines, ["installed a 1.0.0"]);
        out.stdout = b"{\"code\": 1, \"lines\": [\"error: nope\"]}\n".to_vec();
        assert!(read_result(&out).failed);
        // No result: a failure, with the end of stderr.
        out.stdout = Vec::new();
        out.stderr = b"Traceback\n  boom\nValueError: x\n".to_vec();
        let result = read_result(&out);
        assert!(result.failed);
        assert!(result.lines[0].starts_with("error: the plugin handler failed"));
        assert_eq!(result.lines.last().unwrap(), "ValueError: x");
    }

    fn ok_status() -> std::process::ExitStatus {
        std::process::ExitStatus::default()
    }

    // The owner's `/plugin` printed h7 plugin's whole usage as ~55
    // notices, one per row.
    #[test]
    fn help_in_a_window_is_one_short_notice() {
        let home = tempfile::tempdir().unwrap();
        for args in ["", "help", "--help", "-h", "--registry x"] {
            let out = run(home.path(), args);
            assert!(!out.failed, "{args:?}: {:?}", out.lines);
            assert_eq!(out.lines, [IN_APP_HELP], "{args:?}");
        }
        assert!(IN_APP_HELP.lines().count() <= 15);
        assert!(IN_APP_HELP.contains("h7 plugin --help"));
        for command in ALLOWED
            .iter()
            .filter(|c| !matches!(**c, "available" | "help"))
        {
            assert!(IN_APP_HELP.contains(&format!("  {command}")), "{command}");
        }
    }

    #[test]
    fn options_before_the_command_and_help_are_fine() {
        let words = |t: &str| split(t).unwrap();
        assert_eq!(
            command_of(&words("--registry 'C:\\a b' install x")),
            Some("install")
        );
        assert_eq!(command_of(&words("--force remove x")), Some("remove"));
        assert_eq!(command_of(&words("--help")), None);
        assert_eq!(command_of(&words("")), None);
        assert_eq!(command_of(&words("--ref=main allow x y")), Some("allow"));
        let home = tempfile::tempdir().unwrap();
        let out = run(home.path(), "--registry x allow a manage");
        assert!(
            out.lines[0].contains("cannot grant permissions"),
            "{:?}",
            out.lines
        );
        let out = run(home.path(), "--bogus");
        assert!(out.failed);
    }

    #[test]
    fn a_line_of_many_stays_one_notice_and_a_failed_exit_is_a_failure() {
        let mut out = std::process::Output {
            status: ok_status(),
            stdout: b"{\"code\": 0, \"lines\": [\"usage\\n\\n  search\\n  info\\n\", \"next\"]}\n"
                .to_vec(),
            stderr: Vec::new(),
        };
        assert_eq!(
            read_result(&out).lines,
            ["usage\n\n  search\n  info", "next"]
        );
        #[cfg(unix)]
        {
            use std::os::unix::process::ExitStatusExt;
            out.status = std::process::ExitStatus::from_raw(1 << 8);
        }
        #[cfg(windows)]
        {
            use std::os::windows::process::ExitStatusExt;
            out.status = std::process::ExitStatus::from_raw(1);
        }
        assert!(read_result(&out).failed);
    }
}
