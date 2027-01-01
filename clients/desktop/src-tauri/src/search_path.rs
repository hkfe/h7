//! The PATH of a server this app starts, and what else a terminal would
//! give it. Started from Finder, the Windows start menu or a Linux
//! launcher, the app has a short or an old PATH, on which claude, node and
//! git may be missing, and none of the user's API keys, proxies or
//! `CLAUDE_CONFIG_DIR`: threads opened here run with the server's (see
//! server/h7-core/src/env.rs).
//!
//! macOS and Linux: the user's login shell says them, once for each start
//! of a server. Windows: the system's own settings give the PATH, and the
//! app has the other variables set there already. They go to that server
//! only. There may be secrets among them: they are never written down,
//! logged, or told the page.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// How long the shell may take: some start files take seconds. One that
/// hangs is ended, and the server starts without its answer.
#[cfg(unix)]
const SHELL_LIMIT: Duration = Duration::from_secs(10);

/// How long all of it may take: a folder on a drive that does not answer
/// must not keep the window from connecting.
const LIMIT: Duration = Duration::from_secs(12);

/// The most folders taken from the shell or the system.
const MOST_FOLDERS: usize = 256;

/// The most variables taken from the shell.
const MOST_VARS: usize = 1000;

/// What is the asked shell's own, and what says which H7 this app is of:
/// the server must be the one the app looks for.
const NOT_TAKEN: [&str; 13] = [
    "PATH",
    "PWD",
    "OLDPWD",
    "SHLVL",
    "_",
    "TERM",
    "COLUMNS",
    "LINES",
    "TTY",
    "PS1",
    "PROMPT",
    "H7_HOME",
    "H7_SERVER",
];

/// A variable's name and value.
pub type Var = (OsString, OsString);

/// What the user's login shell says it has.
pub struct Shell {
    pub path: OsString,
    pub vars: Vec<Var>,
}

/// What came of asking the login shell. Windows has none: there only the
/// tests make the last two.
#[cfg_attr(windows, allow(dead_code))]
enum Asked {
    /// There is none to ask, or no need to.
    Nobody,
    /// It gave no answer in time, or none that can be used.
    Silent,
    Said(Shell),
}

/// In [`Found::lacks`]: the login shell did not answer, so the server has
/// none of what it sets, and whether a program is missing is not known.
const SHELL: &str = "shell";

/// What a new server gets, and what it will not find. No `Debug`: a value
/// may be a secret and must not reach a log.
#[derive(Default)]
pub struct Found {
    /// The variables the shell has and the app has not, or otherwise.
    pub vars: Vec<Var>,
    /// The server's PATH; none: the app's own, as it is.
    pub path: Option<OsString>,
    /// Programs that are not on it and that H7 needs, or [`SHELL`].
    pub lacks: Vec<&'static str>,
}

/// Works out the PATH for a server of `home`. It never fails: what cannot
/// be found out is left as it was.
pub async fn find(home: &Path) -> Found {
    let home = home.to_path_buf();
    within(LIMIT, move || look(&home, &App::now(), ask)).await
}

/// What `work` finds, or nothing if it takes longer than `limit`.
async fn within(limit: Duration, work: impl FnOnce() -> Found + Send + 'static) -> Found {
    match tokio::time::timeout(limit, tokio::task::spawn_blocking(work)).await {
        Ok(Ok(found)) => found,
        _ => Found {
            lacks: vec![SHELL],
            ..Found::default()
        },
    }
}

/// What the app was started with, and where programs usually are.
struct App {
    path: Option<OsString>,
    term: Option<OsString>,
    usual: Vec<PathBuf>,
}

impl App {
    fn now() -> App {
        App {
            path: std::env::var_os("PATH"),
            term: std::env::var_os("TERM"),
            usual: usual(),
        }
    }
}

/// `ask` gives the PATH of the user's login shell. The usual folders are
/// always added, last: a terminal may lack them too, and there they put
/// nothing before the folders of an active venv.
fn look(home: &Path, app: &App, ask: impl FnOnce() -> Asked) -> Found {
    let own = app.path.as_deref();
    let asked = if from_terminal(app.term.as_deref()) {
        Asked::Nobody
    } else {
        ask()
    };
    let silent = matches!(asked, Asked::Silent);
    let (asked, vars) = match asked {
        Asked::Said(shell) => (
            Some(shell.path),
            taken(shell.vars, |name| std::env::var_os(name)),
        ),
        Asked::Nobody | Asked::Silent => (None, Vec::new()),
    };
    let path = joined(&folders(asked.as_deref()), own, &app.usual);
    let on = path.as_deref().or(own).unwrap_or_default();
    let missing = program_on("claude", on, cfg!(windows)).is_none() && !names_claude(home);
    let lacks = match (silent, missing) {
        (true, _) => vec![SHELL],
        (false, true) => vec!["claude"],
        (false, false) => Vec::new(),
    };
    Found { vars, lacks, path }
}

/// Of the shell's variables those a server started in a terminal would
/// have and one started here would not. `own` gives the app's.
fn taken(vars: Vec<Var>, own: impl Fn(&OsStr) -> Option<OsString>) -> Vec<Var> {
    (vars.into_iter())
        .filter(|(name, value)| {
            name.to_str().is_some_and(is_var) && own(name).as_ref() != Some(value)
        })
        .take(MOST_VARS)
        .collect()
}

/// Whether `name` is a plain variable's (bash exports functions too, as
/// `BASH_FUNC_x%%`), and none of [`NOT_TAKEN`].
fn is_var(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
        && !name.starts_with("TERM_")
        && !NOT_TAKEN.contains(&name)
}

/// A terminal's shell gave the app its PATH already, perhaps with a venv
/// or a Node version that asking anew would lose. `linux` is the text
/// console, which shows no windows: a desktop started from it (sway, startx)
/// hands its TERM to all it starts. `dumb` is no terminal either.
fn from_terminal(term: Option<&OsStr>) -> bool {
    term.is_some_and(|term| !["", "linux", "dumb"].iter().any(|none| term == *none))
}

#[cfg(unix)]
fn ask() -> Asked {
    let set = std::env::var_os("SHELL").map(PathBuf::from);
    match login_shell(set, user_shell()) {
        Some(shell) => shell::ask(&shell, SHELL_LIMIT).map_or(Asked::Silent, Asked::Said),
        None => Asked::Nobody,
    }
}

/// Windows has no login shell.
#[cfg(windows)]
fn ask() -> Asked {
    Asked::Nobody
}

/// Where claude and Homebrew install, for a shell that did not answer; then
/// the system's own, for an app that has no PATH at all.
#[cfg(unix)]
fn usual() -> Vec<PathBuf> {
    let local = std::env::home_dir().map(|home| home.join(".local/bin"));
    let usual = ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/bin"];
    (local.into_iter())
        .chain(usual.into_iter().map(PathBuf::from))
        .collect()
}

/// The folders in the system's settings.
#[cfg(windows)]
fn usual() -> Vec<PathBuf> {
    folders(system::path().as_deref())
}

/// The folders of a PATH from outside that can be used: whole paths of
/// folders that are there, with nothing in them that does not show.
fn folders(path: Option<&OsStr>) -> Vec<PathBuf> {
    std::env::split_paths(path.unwrap_or_default())
        .filter(|dir| {
            dir.is_absolute()
                && (dir.to_str()).is_some_and(|text| !text.chars().any(char::is_control))
                && dir.is_dir()
        })
        .take(MOST_FOLDERS)
        .collect()
}

/// One PATH of `first`, the app's `own` folders as they are, and `last`,
/// there or not: the installer of Claude Code makes `~/.local/bin`, and the
/// server that runs by then should find it. Each folder once. None if they make no PATH.
fn joined(first: &[PathBuf], own: Option<&OsStr>, last: &[PathBuf]) -> Option<OsString> {
    let own = own.filter(|own| !own.is_empty());
    let own = own.into_iter().flat_map(std::env::split_paths);
    let last = last.iter().cloned();
    let mut seen = HashSet::new();
    let all: Vec<PathBuf> = (first.iter().cloned().chain(own).chain(last))
        .filter(|dir| seen.insert(same(dir)))
        .collect();
    (std::env::join_paths(all).ok()).filter(|path| !path.is_empty())
}

/// What two spellings of one folder have in common.
fn same(dir: &Path) -> PathBuf {
    if cfg!(windows) {
        let text = dir.to_string_lossy().to_lowercase().replace('/', "\\");
        return PathBuf::from(text.trim_end_matches('\\'));
    }
    dir.components().collect()
}

/// Where `name` is on `path`, as the server looks for it
/// (server/h7-backend/src/proc.rs, `find`): on Windows only an `.exe` or
/// npm's `.cmd`.
pub(crate) fn program_on(name: &str, path: &OsStr, windows: bool) -> Option<PathBuf> {
    let names = match windows {
        true => vec![format!("{name}.exe"), format!("{name}.cmd")],
        false => vec![name.to_string()],
    };
    std::env::split_paths(path)
        .filter(|dir| dir.is_absolute())
        .flat_map(|dir| names.iter().map(move |name| dir.join(name)))
        .find(|file| file.is_file() && (windows || executable(file)))
}

#[cfg(unix)]
fn executable(file: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let Ok(name) = std::ffi::CString::new(file.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: `name` is a valid C string that outlives the call.
    unsafe { libc::access(name.as_ptr(), libc::X_OK) == 0 }
}

#[cfg(not(unix))]
fn executable(_file: &Path) -> bool {
    true
}

/// Whether config.toml may name the `claude` to run (docs/backends.md). In
/// doubt it does: better no warning than a wrong one.
fn names_claude(home: &Path) -> bool {
    match fs::read_to_string(home.join("config.toml")) {
        Ok(text) => text.lines().any(line_names_claude),
        Err(e) => e.kind() != io::ErrorKind::NotFound,
    }
}

/// A line whose key or table has `claude` in it. Not its value: a model is
/// called claude too. `backends = { claude = ... }` has all in one line,
/// and a key with an escape may spell anything.
fn line_names_claude(line: &str) -> bool {
    let line = line.trim_start_matches('\u{feff}').trim();
    if line.starts_with('#') {
        return false;
    }
    let key = match line.split_once('=') {
        Some((key, _)) if !key.contains("backends") => key,
        _ => line,
    };
    key.contains("claude") || key.contains('\\')
}

/// The shell to ask: `$SHELL`, else the one in the user's record.
#[cfg(unix)]
fn login_shell(set: Option<PathBuf>, recorded: Option<PathBuf>) -> Option<PathBuf> {
    (set.into_iter().chain(recorded)).find(|shell| shell.is_absolute() && shell.is_file())
}

#[cfg(unix)]
fn user_shell() -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt;
    let shell = user_record(|user| user.pw_shell)?;
    Some(PathBuf::from(std::ffi::OsString::from_vec(shell)))
}

/// A text of the user's record in the system's list of accounts.
#[cfg(unix)]
pub(crate) fn user_record(field: fn(&libc::passwd) -> *mut libc::c_char) -> Option<Vec<u8>> {
    let mut text = vec![0 as libc::c_char; 16 * 1024];
    let mut found = std::ptr::null_mut();
    // SAFETY: `passwd` is numbers and pointers, for which zero is a value.
    let mut user: libc::passwd = unsafe { std::mem::zeroed() };
    // SAFETY: every pointer is to something that lives past the call, and
    // `text` is as long as it says.
    let code = unsafe {
        libc::getpwuid_r(
            libc::getuid(),
            &mut user,
            text.as_mut_ptr(),
            text.len(),
            &mut found,
        )
    };
    if code != 0 || found.is_null() || field(&user).is_null() {
        return None;
    }
    // SAFETY: the call succeeded, so it is a C string within `text`.
    let said = unsafe { std::ffi::CStr::from_ptr(field(&user)) };
    Some(said.to_bytes().to_vec())
}

#[cfg(unix)]
mod shell {
    use std::ffi::{OsStr, OsString};
    use std::hash::{BuildHasher, Hasher, RandomState};
    use std::io::Read;
    use std::os::fd::{AsRawFd, RawFd};
    use std::os::unix::ffi::OsStringExt;
    use std::os::unix::process::CommandExt;
    use std::path::Path;
    use std::process::{Child, Command, Stdio};
    use std::time::{Duration, Instant};

    use super::{Shell, Var};
    use crate::start::own_session;

    /// The most read of what the shell prints: its start files may print too.
    const MOST_OUTPUT: usize = 1024 * 1024;
    /// How often it is seen whether the shell has ended.
    const STEP: Duration = Duration::from_millis(20);

    /// What `shell` has as the user's login shell; none if it says no PATH
    /// within `limit`.
    pub fn ask(shell: &Path, limit: Duration) -> Option<Shell> {
        let deadline = Instant::now() + limit;
        // New each time, so no start file prints it by chance.
        let mark = format!("{:016x}", RandomState::new().build_hasher().finish());
        let mut command = command(shell, &mark);
        if let Some(dir) = std::env::home_dir().filter(|dir| dir.is_dir()) {
            command.current_dir(dir);
        }
        // Without a terminal it cannot stop to ask there, and all it starts
        // can be ended with it.
        own_session(&mut command);
        let mut child = command.spawn().ok()?;
        let (said, ended) = read(&mut child, &mark, deadline);
        let path = between(&said, &mark, PATH);
        if !ended {
            // One that answered may finish: zsh writes its history last.
            let until = path.as_ref().map_or_else(Instant::now, |_| deadline);
            end(child, until);
        }
        Some(Shell {
            path: OsString::from_vec(path?),
            vars: vars(&between(&said, &mark, VARS).unwrap_or_default()),
        })
    }

    /// `env -0`: each variable with a zero after it, as a value may have
    /// more lines.
    fn vars(said: &[u8]) -> Vec<Var> {
        (said.split(|byte| *byte == 0))
            .filter_map(|var| {
                let at = var.iter().position(|byte| *byte == b'=')?;
                let text = |bytes: &[u8]| OsString::from_vec(bytes.to_vec());
                Some((text(&var[..at]), text(&var[at + 1..])))
            })
            .collect()
    }

    /// What stands around the PATH, and around the variables.
    pub const PATH: (char, char) = ('[', ']');
    pub const VARS: (char, char) = ('{', '}');

    /// Runs `shell` as a login shell that says its PATH between two marks,
    /// then all its variables. Apart, as a system's `env` may not know `-0`.
    pub fn command(shell: &Path, mark: &str) -> Command {
        let mut command = Command::new(shell);
        match shell.file_name().and_then(OsStr::to_str) {
            // These take -l only alone, and are login shells by their name.
            Some(name @ ("csh" | "tcsh")) => command.arg0(format!("-{name}")),
            _ => command.arg("-l"),
        };
        // Interactive too: many set their PATH in .bashrc or .zshrc. By way
        // of sh, as fish has its own form of $PATH.
        command
            .args(["-i", "-c"])
            .arg(format!(
                r#"/bin/sh -c 'printf "h7-%s[%s]%s-h7" {mark} "$PATH" {mark}; printf "h7-%s{{" {mark}; /usr/bin/env -0; printf "}}%s-h7" {mark}'"#
            ))
            .env("TERM", "dumb")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command
    }

    /// What it said, up to the end of the answer; true with it if the shell
    /// was seen to end.
    /// Not to the end of the output: what a start file left running may hold
    /// that open for good.
    fn read(child: &mut Child, mark: &str, deadline: Instant) -> (Vec<u8>, bool) {
        let mut ended = false;
        let Some(mut stdout) = child.stdout.take() else {
            return (Vec::new(), ended);
        };
        let mut said = Vec::new();
        let mut piece = [0; 4096];
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || said.len() >= MOST_OUTPUT {
                return (said, ended);
            }
            // Before the read, so that nothing it wrote is missed.
            ended = ended || matches!(child.try_wait(), Ok(Some(_)));
            let wait = if ended {
                Duration::ZERO
            } else {
                left.min(STEP)
            };
            if !readable(stdout.as_raw_fd(), wait) {
                if ended {
                    return (said, ended);
                }
                continue;
            }
            match stdout.read(&mut piece) {
                Ok(0) | Err(_) => return (said, ended),
                Ok(n) => said.extend_from_slice(&piece[..n]),
            }
            if between(&said, mark, VARS).is_some() {
                return (said, ended);
            }
        }
    }

    fn readable(fd: RawFd, wait: Duration) -> bool {
        let mut poll = libc::pollfd {
            fd,
            events: libc::POLLIN,
            revents: 0,
        };
        let wait = libc::c_int::try_from(wait.as_millis()).unwrap_or(libc::c_int::MAX);
        // SAFETY: one pollfd, which lives past the call.
        unsafe { libc::poll(&mut poll, 1, wait) > 0 }
    }

    /// What is between the two marks, whatever was printed around them.
    pub fn between(said: &[u8], mark: &str, (open, close): (char, char)) -> Option<Vec<u8>> {
        let (open, close) = (format!("h7-{mark}{open}"), format!("{close}{mark}-h7"));
        let find = |in_: &[u8], what: &str| {
            (in_.windows(what.len())).position(|window| window == what.as_bytes())
        };
        let rest = &said[find(said, &open)? + open.len()..];
        Some(rest[..find(rest, &close)?].to_vec())
    }

    /// Waits for the shell until `until`, then ends it and what it started.
    fn end(mut child: Child, until: Instant) {
        loop {
            if !matches!(child.try_wait(), Ok(None)) {
                return;
            }
            if Instant::now() >= until {
                break;
            }
            std::thread::sleep(STEP);
        }
        if let Ok(pid) = libc::pid_t::try_from(child.id()) {
            // SAFETY: only a signal. The group is the shell's own (its
            // session is), and its number is not reused: the shell has not
            // been waited for.
            unsafe { libc::kill(-pid, libc::SIGKILL) };
        }
        // On a thread, as one stuck in the system may take its time to go.
        let _ = std::thread::Builder::new()
            .name("shell exit".into())
            .spawn(move || child.wait());
    }
}

/// The value of `name` in a Windows environment block: `NAME=value` texts,
/// each with a zero after it.
#[cfg(any(windows, test))]
fn in_block<'a>(block: &'a [u16], name: &str) -> Option<&'a [u16]> {
    block.split(|unit| *unit == 0).find_map(|entry| {
        let at = entry.iter().position(|unit| *unit == u16::from(b'='))?;
        String::from_utf16_lossy(&entry[..at])
            .eq_ignore_ascii_case(name)
            .then_some(&entry[at + 1..])
    })
}

#[cfg(windows)]
mod system {
    use std::ffi::{OsString, c_void};
    use std::os::windows::ffi::OsStringExt;
    use std::ptr::null_mut;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{TOKEN_DUPLICATE, TOKEN_QUERY};
    use windows_sys::Win32::System::Environment::{
        CreateEnvironmentBlock, DestroyEnvironmentBlock,
    };
    use windows_sys::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

    /// The machine's and the user's PATH as they are set now: Explorer may
    /// still hand out the ones from before claude was installed.
    pub fn path() -> Option<OsString> {
        let mut token: HANDLE = null_mut();
        let mut block: *mut c_void = null_mut();
        // SAFETY: both calls write to a variable that lives past them, and
        // the token is closed once.
        let made = unsafe {
            if OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_QUERY | TOKEN_DUPLICATE,
                &mut token,
            ) == 0
            {
                return None;
            }
            // 0: without the variables this app has itself.
            let made = CreateEnvironmentBlock(&mut block, token, 0);
            CloseHandle(token);
            made
        };
        if made == 0 || block.is_null() {
            return None;
        }
        let units = block.cast::<u16>();
        let mut length = 0;
        // SAFETY: the block is texts that each end with a zero, with one
        // more zero after the last: nothing past that one is read. It is
        // destroyed once, after its last use.
        unsafe {
            while *units.add(length) != 0 || *units.add(length + 1) != 0 {
                length += 1;
            }
            let all = std::slice::from_raw_parts(units, length);
            let path = super::in_block(all, "PATH").map(OsString::from_wide);
            DestroyEnvironmentBlock(block);
            path
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn dir(temp: &Path, name: &str) -> PathBuf {
        let dir = temp.join(name);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn path_of(dirs: &[&Path]) -> OsString {
        std::env::join_paths(dirs).unwrap()
    }

    #[test]
    fn only_an_app_with_a_terminal_keeps_its_own_path() {
        assert!(from_terminal(Some(OsStr::new("xterm-256color"))));
        for none in ["", "linux", "dumb"] {
            assert!(!from_terminal(Some(OsStr::new(none))), "{none}");
        }
        assert!(!from_terminal(None));
    }

    /// What `look` finds for an app with this TERM, whose PATH, shell and
    /// usual folders are `own`, `shell` and `usual` in `temp`.
    fn found(temp: &Path, term: Option<&str>) -> (Vec<PathBuf>, Vec<&'static str>) {
        let [own, shell, usual] = ["own", "shell", "usual"].map(|name| dir(temp, name));
        let app = App {
            path: Some(own.into()),
            term: term.map(Into::into),
            usual: vec![usual],
        };
        let found = look(&dir(temp, "home"), &app, || {
            Asked::Said(Shell {
                path: shell.into(),
                vars: vec![("H7_TEST_KEY".into(), "k".into())],
            })
        });
        let from_shell = !from_terminal(app.term.as_deref());
        assert_eq!(found.vars.len(), usize::from(from_shell));
        let path = found.path.unwrap();
        (std::env::split_paths(&path).collect(), found.lacks)
    }

    #[test]
    fn a_launcher_s_app_asks_the_shell_and_a_terminal_s_only_adds_the_usual() {
        let temp = tempfile::tempdir().unwrap();
        let at = |names: &[&str]| -> Vec<PathBuf> {
            names.iter().map(|name| temp.path().join(name)).collect()
        };
        // A desktop started from the text console hands on its TERM.
        for term in [None, Some("linux")] {
            let (path, _) = found(temp.path(), term);
            assert_eq!(path, at(&["shell", "own", "usual"]), "{term:?}");
        }
        let (path, _) = found(temp.path(), Some("xterm-256color"));
        assert_eq!(path, at(&["own", "usual"]));
    }

    #[test]
    fn what_a_terminal_s_server_would_have_is_taken_and_nothing_of_the_shell_s_own() {
        let var = |name: &str, value: &str| (OsString::from(name), OsString::from(value));
        let own = |name: &OsStr| {
            let value = match name.to_str()? {
                "HOME" => "/home/me",
                "LANG" => "C",
                _ => return None,
            };
            Some(OsString::from(value))
        };
        let new = [
            var("ANTHROPIC_API_KEY", "k"),
            var("https_proxy", "p"),
            var("CLAUDE_CONFIG_DIR", "/c"),
            var("H7_ENV_ALLOW", "AWS_PROFILE"),
            var("EMPTY", ""),
            // Another value than the app's.
            var("LANG", "en"),
        ];
        let mut vars = new.to_vec();
        vars.push(var("HOME", "/home/me"));
        for name in NOT_TAKEN {
            vars.push(var(name, "x"));
        }
        for name in ["", "BASH_FUNC_x%%", "1A", "A B", "TERM_PROGRAM", "\u{e9}"] {
            vars.push(var(name, "x"));
        }
        assert_eq!(taken(vars, own), new);
        let many = (0..MOST_VARS + 5).map(|n| var(&format!("V{n}"), "x"));
        assert_eq!(taken(many.collect(), own).len(), MOST_VARS);
    }

    #[test]
    fn claude_is_missing_only_if_it_is_on_no_folder_and_in_no_config() {
        let temp = tempfile::tempdir().unwrap();
        let lacks = |term| found(temp.path(), term).1;
        let terminal = Some("xterm-256color");
        assert_eq!(lacks(None), ["claude"]);
        assert_eq!(lacks(terminal), ["claude"]);

        let config = temp.path().join("home/config.toml");
        fs::write(&config, "claude = '/opt/claude'\n").unwrap();
        assert!(lacks(None).is_empty());
        fs::remove_file(&config).unwrap();

        // The terminal's app does not know the shell's folders.
        let put = |folder: &str| {
            let name = if cfg!(windows) {
                "claude.exe"
            } else {
                "claude"
            };
            let file = temp.path().join(folder).join(name);
            fs::write(&file, "").unwrap();
            #[cfg(unix)]
            fake::allow(&file);
        };
        put("shell");
        assert!(lacks(None).is_empty());
        assert_eq!(lacks(terminal), ["claude"]);
        put("usual");
        assert!(lacks(terminal).is_empty());
    }

    // Not "claude is missing": the shell may have known where it is.
    #[test]
    fn a_shell_that_does_not_answer_is_said_and_one_there_is_none_of_is_not() {
        let temp = tempfile::tempdir().unwrap();
        let app = |term: Option<&str>| App {
            path: Some(dir(temp.path(), "own").into()),
            term: term.map(Into::into),
            usual: Vec::new(),
        };
        let lacks = |term, asked: Asked| look(temp.path(), &app(term), || asked).lacks;
        assert_eq!(lacks(None, Asked::Silent), [SHELL]);
        assert_eq!(lacks(None, Asked::Nobody), ["claude"]);
        // A terminal gave the app all of it: nobody is asked.
        assert_eq!(lacks(Some("xterm"), Asked::Silent), ["claude"]);
    }

    #[tokio::test]
    async fn what_takes_too_long_to_find_is_not_waited_for() {
        let (tell, told) = std::sync::mpsc::channel::<()>();
        let stuck = move || {
            let _ = told.recv();
            Found {
                path: Some("/late".into()),
                vars: Vec::new(),
                lacks: vec!["claude"],
            }
        };
        let begun = std::time::Instant::now();
        let found = within(Duration::from_millis(50), stuck).await;
        assert!(begun.elapsed() < Duration::from_secs(20));
        assert!(found.path.is_none());
        assert_eq!(found.lacks, [SHELL]);
        // Lets the thread end: the runtime waits for it.
        drop(tell);
    }

    // The page waits this long at most before a server is even started.
    #[test]
    fn the_limits_are_a_few_seconds() {
        assert_eq!(LIMIT, Duration::from_secs(12));
        // As the README says.
        #[cfg(unix)]
        assert_eq!(SHELL_LIMIT, Duration::from_secs(10));
    }

    #[test]
    fn only_whole_paths_of_folders_that_are_there_are_taken() {
        let temp = tempfile::tempdir().unwrap();
        let good = dir(temp.path(), "good");
        let file = temp.path().join("file");
        fs::write(&file, "").unwrap();
        let given = path_of(&[
            Path::new("src"),
            Path::new(""),
            &file,
            &temp.path().join("gone"),
            &good,
        ]);
        assert_eq!(folders(Some(&given)), [good]);
        assert!(folders(None).is_empty());
    }

    // Windows makes no such folder.
    #[cfg(unix)]
    #[test]
    fn a_folder_with_a_control_character_is_not_taken() {
        let temp = tempfile::tempdir().unwrap();
        let odd = dir(temp.path(), "a\u{1b}[2Jb");
        let line = dir(temp.path(), "a\nb");
        assert!(folders(Some(&path_of(&[&odd, &line]))).is_empty());
    }

    #[test]
    fn no_more_than_the_most_folders_are_taken() {
        let temp = tempfile::tempdir().unwrap();
        let many = vec![temp.path(); MOST_FOLDERS + 1];
        assert_eq!(folders(Some(&path_of(&many))).len(), MOST_FOLDERS);
    }

    #[test]
    fn the_shell_s_folders_come_first_then_the_app_s_then_the_usual_each_once() {
        let temp = tempfile::tempdir().unwrap();
        let [a, b, c] = ["a", "b", "c"].map(|name| dir(temp.path(), name));
        // The app's own stay as they are: a drive may only be away.
        let away = temp.path().join("away");
        let own = path_of(&[&b, &away, &a]);
        // Not there yet: what is installed later is found all the same.
        let later = temp.path().join("later");
        let last = [c.clone(), later.clone(), b.clone()];
        let path = joined(std::slice::from_ref(&a), Some(&own), &last).unwrap();
        let all: Vec<PathBuf> = std::env::split_paths(&path).collect();
        assert_eq!(all, [a, b, away, c, later]);
    }

    #[test]
    fn without_any_folder_the_path_is_left_alone() {
        assert_eq!(joined(&[], None, &[]), None);
        assert_eq!(joined(&[], Some(OsStr::new("")), &[]), None);
    }

    #[cfg(windows)]
    #[test]
    fn a_folder_in_another_case_or_with_a_slash_at_its_end_is_the_same() {
        let own = OsStr::new(r"C:\Tools;c:\tools\;C:/TOOLS");
        assert_eq!(joined(&[], Some(own), &[]).unwrap(), r"C:\Tools");
    }

    #[test]
    fn claude_is_looked_for_as_the_server_does() {
        let temp = tempfile::tempdir().unwrap();
        let bin = dir(temp.path(), "bin");
        let path = path_of(&[Path::new("src"), &bin]);
        assert_eq!(program_on("claude", &path, true), None);
        // The server starts neither, so having one of them is no help.
        fs::write(bin.join("claude.ps1"), "").unwrap();
        fs::write(bin.join("claude"), "").unwrap();
        assert_eq!(program_on("claude", &path, true), None);
        fs::write(bin.join("claude.cmd"), "").unwrap();
        let found = program_on("claude", &path, true);
        assert_eq!(found, Some(bin.join("claude.cmd")));
        fs::write(bin.join("claude.exe"), "").unwrap();
        let found = program_on("claude", &path, true);
        assert_eq!(found, Some(bin.join("claude.exe")));
    }

    #[cfg(unix)]
    #[test]
    fn a_claude_that_cannot_be_run_is_none() {
        let temp = tempfile::tempdir().unwrap();
        let file = temp.path().join("claude");
        let path = temp.path().as_os_str();
        fs::write(&file, "").unwrap();
        assert_eq!(program_on("claude", path, false), None);
        fake::allow(&file);
        assert_eq!(program_on("claude", path, false), Some(file));
    }

    #[test]
    fn a_config_that_names_a_claude_or_cannot_be_read_gives_no_warning() {
        let temp = tempfile::tempdir().unwrap();
        let config = temp.path().join("config.toml");
        assert!(!names_claude(temp.path()));
        for (text, names) in [
            ("", false),
            ("model = \"claude-opus-5-5\"\n", false),
            ("# claude = '/opt/claude'\n", false),
            ("[backends.codex]\nenabled = true\n", false),
            ("model = 'opus'\nclaude = '/opt/claude'\n", true),
            ("\u{feff}\"claude\"='/opt/claude'\r\n", true),
            ("[backends.claude]\nprogram = '/opt/claude'\n", true),
            ("[backends]\nclaude.program = '/opt/claude'\n", true),
            ("backends = { claude = { program = '/c' } }\n", true),
            ("\"\\u0063laude\" = '/opt/claude'\n", true),
        ] {
            fs::write(&config, text).unwrap();
            assert_eq!(names_claude(temp.path()), names, "{text}");
        }
        fs::write(&config, [0xff, 0xfe]).unwrap();
        assert!(names_claude(temp.path()));
    }

    #[test]
    fn the_path_is_read_from_a_windows_environment_block() {
        let block: Vec<u16> = "=C:=C:\\x\0PATHEXT=.EXE\0Path=C:\\a;C:\\b=c\0Z=1\0"
            .encode_utf16()
            .collect();
        let value = in_block(&block, "PATH").map(String::from_utf16_lossy);
        assert_eq!(value.as_deref(), Some("C:\\a;C:\\b=c"));
        assert_eq!(in_block(&block, "HOME"), None);
    }

    #[cfg(windows)]
    #[test]
    fn windows_says_the_path_it_has_now() {
        let path = system::path().unwrap();
        assert!(!folders(Some(&path)).is_empty());
    }

    /// Fake shells: scripts that are called as the user's shell would be.
    #[cfg(unix)]
    pub(crate) mod fake {
        use std::os::unix::fs::PermissionsExt;
        use std::time::Instant;

        use super::*;

        const LONG: Duration = Duration::from_secs(20);
        /// Runs the command it was given, as `shell -l -i -c COMMAND`.
        const RUN: &str = r#"[ "$1 $2 $3" = "-l -i -c" ] && eval "$4""#;

        pub fn allow(file: &Path) {
            fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
        }

        /// A script at `file`. Another process writes it: were it open in
        /// this one while another test starts a program, that program would
        /// hold it for a moment, and Linux runs no file open for writing.
        pub fn script(file: &Path, body: &str) {
            let done = std::process::Command::new("/bin/sh")
                .args([
                    "-c",
                    r##"printf '#!/bin/sh\n%s\n' "$1" > "$2""##,
                    "sh",
                    body,
                ])
                .arg(file)
                .status();
            assert!(done.unwrap().success());
            allow(file);
        }

        fn shell(temp: &Path, body: &str) -> PathBuf {
            let file = temp.join("shell");
            script(&file, body);
            file
        }

        fn gone(pid_file: &Path) -> bool {
            let pid: i32 = fs::read_to_string(pid_file)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let until = Instant::now() + LONG;
            // SAFETY: signal 0 only asks whether the process is there.
            while unsafe { libc::kill(pid, 0) } == 0 {
                if Instant::now() > until {
                    return false;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            true
        }

        #[test]
        fn the_shell_s_path_is_found_among_what_its_start_files_print() {
            let temp = tempfile::tempdir().unwrap();
            let body = format!(
                "echo 'Welcome [/evil]'; echo oops >&2\n\
                 echo \"$4\"\n\
                 PATH='/a b:/ü:/usr/bin:/bin'; export PATH\n{RUN}\necho bye"
            );
            let said = shell::ask(&shell(temp.path(), &body), LONG);
            assert_eq!(said.unwrap().path, "/a b:/ü:/usr/bin:/bin");
        }

        #[test]
        fn the_shell_says_its_variables_whatever_is_in_them() {
            let temp = tempfile::tempdir().unwrap();
            let body = format!(
                "KEY='a=b [x] {{y}} \"q\"\nand a line'; export KEY\n\
                 HTTPS_PROXY=http://u:p@proxy:1; export HTTPS_PROXY\nMINE=not-exported\n{RUN}"
            );
            let said = shell::ask(&shell(temp.path(), &body), LONG).unwrap();
            let value = |name: &str| {
                let of = said.vars.iter().find(|(known, _)| known == name);
                of.map(|(_, value)| value.to_str().unwrap())
            };
            assert_eq!(value("KEY"), Some("a=b [x] {y} \"q\"\nand a line"));
            assert_eq!(value("HTTPS_PROXY"), Some("http://u:p@proxy:1"));
            assert_eq!(value("MINE"), None);
        }

        #[test]
        fn a_path_is_heard_also_without_the_variables() {
            let temp = tempfile::tempdir().unwrap();
            // As if `env` did not know -0, or hung.
            for instead in ["/usr/bin/false", "sleep 300"] {
                let run = RUN.replace(
                    r#""$4""#,
                    &format!(r#""$(echo "$4" | sed 's|/usr/bin/env -0|{instead}|')""#),
                );
                let body = format!("PATH=/usr/bin:/bin; export PATH\n{run}");
                let limit = Duration::from_secs(1);
                let said = shell::ask(&shell(temp.path(), &body), limit).unwrap();
                assert_eq!(said.path, "/usr/bin:/bin", "{instead}");
                assert!(said.vars.is_empty(), "{instead}");
            }
        }

        #[test]
        fn the_shell_has_no_terminal_and_a_session_of_its_own() {
            let temp = tempfile::tempdir().unwrap();
            let body = format!(
                "[ \"$TERM\" = dumb ] || exit 1\n\
                 [ \"$(ps -o pgid= -p $$ | tr -d ' ')\" = $$ ] || exit 1\n\
                 read line && exit 1\n{RUN}"
            );
            assert!(shell::ask(&shell(temp.path(), &body), LONG).is_some());
        }

        /// As tcsh does: -l is an error unless it stands alone.
        #[test]
        fn csh_and_tcsh_are_asked_without_the_option_they_refuse() {
            let temp = tempfile::tempdir().unwrap();
            for name in ["csh", "tcsh"] {
                let file = temp.path().join(name);
                let body = r#"[ "$1 $2" = "-i -c" ] || exit 1; PATH=/from-tcsh; eval "$3""#;
                script(&file, body);
                let said = shell::ask(&file, LONG).unwrap();
                assert_eq!(said.path, "/from-tcsh", "{name}");
            }
        }

        // macOS has the real one; elsewhere it is seldom installed.
        #[test]
        fn the_real_tcsh_reads_its_login_file_too() {
            let tcsh = Path::new("/bin/tcsh");
            if !tcsh.is_file() {
                eprintln!("skipped: no {}", tcsh.display());
                return;
            }
            let temp = tempfile::tempdir().unwrap();
            for (file, folder) in [(".cshrc", "/from-cshrc"), (".login", "/from-login")] {
                let text = format!("setenv PATH {folder}:$PATH\n");
                fs::write(temp.path().join(file), text).unwrap();
            }
            let mut command = shell::command(tcsh, "mark");
            let said = command.env("HOME", temp.path()).output().unwrap();
            let path = shell::between(&said.stdout, "mark", shell::PATH).unwrap();
            let path = String::from_utf8(path).unwrap();
            assert!(path.starts_with("/from-login:/from-cshrc:"), "{path}");
        }

        #[test]
        fn a_shell_that_hangs_is_ended_with_what_it_started() {
            let temp = tempfile::tempdir().unwrap();
            let pid = temp.path().join("pid");
            let body = format!("sleep 300 &\necho $! > '{}'\nwait", pid.display());
            let begun = Instant::now();
            let limit = Duration::from_secs(1);
            assert!(shell::ask(&shell(temp.path(), &body), limit).is_none());
            assert!(begun.elapsed() < LONG);
            assert!(gone(&pid));
        }

        #[test]
        fn a_shell_that_answers_and_then_hangs_is_heard() {
            let temp = tempfile::tempdir().unwrap();
            let body = format!("{RUN}\nexec sleep 300");
            let limit = Duration::from_secs(1);
            assert!(shell::ask(&shell(temp.path(), &body), limit).is_some());
        }

        // An agent started in .profile holds the output open for good.
        #[test]
        fn what_the_shell_leaves_running_does_not_keep_the_app_waiting() {
            let temp = tempfile::tempdir().unwrap();
            let begun = Instant::now();
            let body = format!("sleep 30 &\n{RUN}");
            assert!(shell::ask(&shell(temp.path(), &body), LONG).is_some());
            let silent = shell(temp.path(), "sleep 30 &\nexit 1");
            assert!(shell::ask(&silent, LONG).is_none());
            assert!(begun.elapsed() < LONG);
        }

        #[test]
        fn a_shell_that_prints_without_end_fails_or_is_missing_says_nothing() {
            let temp = tempfile::tempdir().unwrap();
            let begun = Instant::now();
            for body in ["exec yes", "exit 1", "echo /usr/bin", "echo 'h7-[/a]-h7'"] {
                assert!(
                    shell::ask(&shell(temp.path(), body), LONG).is_none(),
                    "{body}"
                );
            }
            assert!(begun.elapsed() < LONG);
            assert!(shell::ask(&temp.path().join("gone"), LONG).is_none());
        }

        #[test]
        fn the_shell_is_the_one_set_else_the_user_s_and_must_be_a_whole_path() {
            let temp = tempfile::tempdir().unwrap();
            let set = shell(temp.path(), "");
            let user = PathBuf::from("/bin/sh");
            let pick = |set: &Path| login_shell(Some(set.into()), Some(user.clone()));
            assert_eq!(pick(&set), Some(set.clone()));
            for bad in [Path::new("sh"), temp.path(), &temp.path().join("gone")] {
                assert_eq!(pick(bad), Some(user.clone()));
            }
            assert_eq!(login_shell(None, None), None);
        }
    }

    // The user's record is read, whatever it says; no shell is run.
    #[cfg(unix)]
    #[test]
    fn the_user_s_record_names_a_whole_path_or_nothing() {
        assert!(
            user_shell()
                .is_none_or(|shell| { shell.as_os_str().is_empty() || shell.is_absolute() })
        );
    }
}
