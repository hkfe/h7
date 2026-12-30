//! A computer with fake `claude` and `codex` programs, for `h7 account`.
//! Each fake appends its arguments and whole environment to a file, and
//! keeps its "login" as a file in the folder its variable names, as the
//! real programs do. A mode makes it fail, lie or hang.
#![allow(clippy::expect_used, clippy::unwrap_used, dead_code)]

use std::collections::BTreeMap;
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};

/// The person the fakes say is signed in.
pub const EMAIL: &str = "person@example.test";
/// What the fakes' login file holds.
pub const LOGIN: &str = "login-file-marker";

/// Held while a program is written or a process starts: a fork in another
/// test's thread could keep a script open for writing (ETXTBSY).
static SPAWN: Mutex<()> = Mutex::new(());

fn spawn_lock() -> MutexGuard<'static, ()> {
    SPAWN.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Provider {
    program: &'static str,
    version: &'static str,
    folder_env: &'static str,
    default_folder: &'static str,
    file: &'static str,
    login: &'static str,
    logout: &'static str,
    status: &'static str,
    yes: &'static str,
    no: &'static str,
}

const PROVIDERS: [Provider; 2] = [
    Provider {
        program: "claude",
        version: "2.1.350 (Claude Code)",
        folder_env: "CLAUDE_CONFIG_DIR",
        default_folder: ".claude",
        file: ".credentials.json",
        login: "auth login",
        logout: "auth logout",
        status: "auth status",
        yes: r#"{"loggedIn": true, "authMethod": "claude.ai", "email": "person@example.test"}"#,
        no: r#"{"loggedIn": false, "authMethod": "none"}"#,
    },
    Provider {
        program: "codex",
        version: "codex-cli 0.178.0",
        folder_env: "CODEX_HOME",
        default_folder: ".codex",
        file: "auth.json",
        login: "login",
        logout: "logout",
        status: "login status",
        yes: "Logged in using ChatGPT",
        no: "Not logged in",
    },
];

#[cfg(unix)]
const SCRIPT: &str = r#"#!/bin/sh
here=$(dirname "$0")
mode=$(cat "$here/@PROGRAM.mode" 2>/dev/null)
folder=${@ENV:-$HOME/@DEFAULT}
{ echo "run $*"; env; } >> "$here/@PROGRAM.calls"
case "$*" in
--version)
  if [ "$mode" = old ]; then echo 0.0.1; else echo "@VERSION"; fi ;;
"@STATUS")
  case "$mode" in
  status-hangs) if [ -n "$@ENV" ]; then exec sleep 60; fi ;;
  status-unclear) if [ -n "$@ENV" ]; then echo "all is well"; exit 0; fi ;;
  status-gone) if [ -n "$@ENV" ]; then echo "cannot read the login" >&2; exit 1; fi ;;
  esac
  if [ -f "$folder/@FILE" ]; then echo '@YES'; else echo '@NO'; exit 1; fi ;;
"@LOGIN"*)
  cp "$HOME/h7/accounts.toml" "$here/during"
  case "$mode" in
  login-fails) echo "no login" >&2; exit 1 ;;
  login-lies) echo "Login successful."; exit 0 ;;
  login-waits) echo "waiting for the browser"; exec sleep 60 ;;
  login-takes-main) rm "$HOME/@DEFAULT/@FILE" ;;
  esac
  mkdir -p "$folder" && echo "@MARKER" > "$folder/@FILE"
  case "$mode" in status-gone) exit 1 ;; esac
  echo "Login successful." ;;
"@LOGOUT")
  if [ "$mode" = logout-fails ]; then exit 1; fi
  rm -f "$folder/@FILE" ;;
"-p "*) if [ -f "$here/chat" ]; then exec "$here/chat" "$@"; fi; exit 2 ;;
*) echo "unknown: $*" >&2; exit 2 ;;
esac
"#;

#[cfg(windows)]
const SCRIPT: &str = r#"@echo off
setlocal
set "here=%~dp0"
set "mode="
if exist "%here%@PROGRAM.mode" set /p mode=<"%here%@PROGRAM.mode"
set "folder=%@ENV%"
if not defined folder set "folder=%USERPROFILE%\@DEFAULT"
>>"%here%@PROGRAM.calls" echo run %*
>>"%here%@PROGRAM.calls" set
if "%~1"=="-p" goto chat
if "%~1"=="--version" goto version
if "%*"=="@STATUS" goto status
if "%*"=="@LOGOUT" goto logout
goto login
:version
rem Not in a block: a version with a `)` would end it.
if "%mode%"=="old" goto old
echo @VERSION
exit /b 0
:old
echo 0.0.1
exit /b 0
:status
if not defined @ENV goto answer
if "%mode%"=="status-hangs" "%SystemRoot%\System32\ping.exe" -n 60 127.0.0.1 >nul
if "%mode%"=="status-unclear" (
  echo all is well
  exit /b 0
)
if "%mode%"=="status-gone" (
  echo cannot read the login 1>&2
  exit /b 1
)
:answer
if exist "%folder%\@FILE" goto yes
echo @NO
exit /b 1
:yes
echo @YES
exit /b 0
:login
copy /y "%USERPROFILE%\h7\accounts.toml" "%here%during" >nul
if "%mode%"=="login-fails" exit /b 1
if "%mode%"=="login-lies" (
  echo Login successful.
  exit /b 0
)
if "%mode%"=="login-takes-main" del "%USERPROFILE%\@DEFAULT\@FILE"
if not exist "%folder%" mkdir "%folder%"
>"%folder%\@FILE" echo @MARKER
if "%mode%"=="status-gone" exit /b 1
echo Login successful.
exit /b 0
:chat
if not exist "%here%chat.exe" exit /b 2
"%here%chat.exe" %*
exit /b %errorlevel%
:logout
if "%mode%"=="logout-fails" exit /b 1
if exist "%folder%\@FILE" del "%folder%\@FILE"
exit /b 0
"#;

/// One run of a fake program.
pub struct Call {
    pub args: String,
    pub env: BTreeMap<String, String>,
}

pub struct Machine {
    dir: tempfile::TempDir,
    env: BTreeMap<String, String>,
}

impl Machine {
    pub fn new() -> Machine {
        let dir = tempfile::tempdir().unwrap();
        let mut m = Machine {
            dir,
            env: BTreeMap::new(),
        };
        fs::create_dir_all(m.user()).unwrap();
        fs::create_dir_all(m.programs()).unwrap();
        for p in &PROVIDERS {
            let text = SCRIPT
                .replace("@PROGRAM", p.program)
                .replace("@VERSION", p.version)
                .replace("@ENV", p.folder_env)
                .replace("@DEFAULT", p.default_folder)
                .replace("@FILE", p.file)
                .replace("@STATUS", p.status)
                .replace("@LOGIN", p.login)
                .replace("@LOGOUT", p.logout)
                .replace("@YES", p.yes)
                .replace("@NO", p.no)
                .replace("@MARKER", LOGIN);
            write_program(&m.programs(), p.program, &text);
        }
        let user = m.user().to_str().unwrap().to_owned();
        m.set("HOME", &user);
        m.set("USERPROFILE", &user);
        for name in ["SystemRoot", "ComSpec", "PATHEXT", "TEMP", "TMP"] {
            if let Ok(value) = std::env::var(name) {
                m.set(name, &value);
            }
        }
        let system = if cfg!(windows) {
            Vec::new()
        } else {
            vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")]
        };
        m.path(std::iter::once(m.programs()).chain(system).collect());
        m
    }

    fn path(&mut self, dirs: Vec<PathBuf>) {
        let path = std::env::join_paths(dirs).unwrap();
        self.set("PATH", path.to_str().unwrap());
    }

    /// Only an empty folder is on the PATH from now on.
    pub fn without_programs(&mut self) {
        let empty = self.dir.path().join("empty");
        fs::create_dir_all(&empty).unwrap();
        self.path(vec![empty]);
    }

    /// The person's home folder.
    pub fn user(&self) -> PathBuf {
        self.dir.path().join("user")
    }

    /// `H7_HOME`.
    pub fn home(&self) -> PathBuf {
        self.user().join("h7")
    }

    pub fn programs(&self) -> PathBuf {
        self.dir.path().join("programs")
    }

    pub fn set(&mut self, name: &str, value: &str) {
        self.env.insert(name.to_owned(), value.to_owned());
    }

    pub fn mode(&self, program: &str, mode: &str) {
        let file = self.programs().join(format!("{program}.mode"));
        fs::write(file, format!("{mode}\n")).unwrap();
    }

    /// Main of `program` is signed in already.
    pub fn sign_in_main(&self, program: &str) {
        let p = PROVIDERS.iter().find(|p| p.program == program).unwrap();
        let folder = self.user().join(p.default_folder);
        fs::create_dir_all(&folder).unwrap();
        fs::write(folder.join(p.file), LOGIN).unwrap();
    }

    fn calls_file(&self, program: &str) -> PathBuf {
        self.programs().join(format!("{program}.calls"))
    }

    pub fn calls(&self, program: &str) -> Vec<Call> {
        let bytes = fs::read(self.calls_file(program)).unwrap_or_default();
        let text = String::from_utf8_lossy(&bytes);
        let mut calls: Vec<Call> = Vec::new();
        for line in text.lines() {
            if let Some(args) = line.strip_prefix("run ") {
                calls.push(Call {
                    args: args.trim().to_owned(),
                    env: BTreeMap::new(),
                });
            } else if let (Some(call), Some((name, value))) =
                (calls.last_mut(), line.split_once('='))
            {
                call.env.insert(name.to_owned(), value.to_owned());
            }
        }
        calls
    }

    /// The arguments of every run, in order.
    pub fn commands(&self, program: &str) -> Vec<String> {
        self.calls(program).into_iter().map(|c| c.args).collect()
    }

    pub fn forget_calls(&self, program: &str) {
        let _ = fs::remove_file(self.calls_file(program));
    }

    /// The fake `claude` answers messages from now on: it hands them to
    /// fake-claude, which replays its script in the thread's folder.
    /// `cargo build -p fake-claude` makes that one, before the tests in CI.
    pub fn claude_talks(&self) {
        let suffix = std::env::consts::EXE_SUFFIX;
        let exe = std::env::current_exe().unwrap();
        let built = exe
            .ancestors()
            .map(|dir| dir.join(format!("fake-claude{suffix}")))
            .find(|file| file.is_file())
            .expect("fake-claude is not built: run `cargo build -p fake-claude`");
        let _lock = spawn_lock();
        fs::copy(built, self.programs().join(format!("chat{suffix}"))).unwrap();
    }

    /// `h7-server pair <args>`, as a window pairs itself.
    pub fn pair(&self, args: &[&str]) {
        let mut cmd = self.server();
        cmd.arg("pair").args(args);
        let lock = spawn_lock();
        let child = cmd.stdout(Stdio::null()).spawn().unwrap();
        drop(lock);
        assert!(child.wait_with_output().unwrap().status.success());
    }

    /// Runs `h7-server account <args>` with these answers typed in.
    pub fn run(&self, args: &[&str], answers: &str) -> Ran {
        self.start(args).answer(answers)
    }

    fn server(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_h7-server"));
        cmd.env_clear()
            .envs(&self.env)
            .env("H7_HOME", self.home())
            .current_dir(self.user());
        cmd
    }

    /// Runs `h7-server serve` on `endpoint` until the answer is dropped.
    pub fn serve(&self, endpoint: &str) -> Serving {
        let mut cmd = self.server();
        cmd.args(["serve", "--listen", endpoint])
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        let lock = spawn_lock();
        let mut serving = Serving(cmd.spawn().unwrap());
        drop(lock);
        let mut line = String::new();
        let out = serving.0.stdout.take().unwrap();
        BufReader::new(out).read_line(&mut line).unwrap();
        assert!(line.starts_with("listening on "), "{line:?}");
        serving
    }

    pub fn start(&self, args: &[&str]) -> Running {
        let mut cmd = self.server();
        cmd.arg("account")
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        // A Ctrl-C of a test must reach this command only.
        #[cfg(unix)]
        std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
        let lock = spawn_lock();
        let child = cmd.spawn().unwrap();
        drop(lock);
        Running {
            child,
            said: Vec::new(),
        }
    }
}

fn write_program(dir: &Path, name: &str, text: &str) {
    let _lock = spawn_lock();
    #[cfg(windows)]
    fs::write(dir.join(format!("{name}.cmd")), text.replace('\n', "\r\n")).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let file = dir.join(name);
        fs::write(&file, text).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

/// A server process, killed when dropped.
pub struct Serving(Child);

impl Drop for Serving {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

pub struct Running {
    child: Child,
    said: Vec<u8>,
}

impl Running {
    /// Types something and leaves the terminal open.
    pub fn also_answer(mut self, text: &str) -> Running {
        let stdin = self.child.stdin.as_mut().unwrap();
        stdin.write_all(text.as_bytes()).unwrap();
        self
    }

    /// Reads until the command has said `text`.
    pub fn wait_for(&mut self, text: &str) {
        let out = self.child.stdout.as_mut().unwrap();
        let mut byte = [0];
        while !String::from_utf8_lossy(&self.said).contains(text) {
            let n = out.read(&mut byte).unwrap();
            assert!(n > 0, "it ended without {text:?}: {}", self.text());
            self.said.push(byte[0]);
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.said).into_owned()
    }

    /// A signal to this command only.
    #[cfg(unix)]
    pub fn signal(&self, signal: &str) {
        let sent = Command::new("/bin/kill")
            .args([signal, &self.child.id().to_string()])
            .status()
            .unwrap();
        assert!(sent.success());
    }

    /// Ctrl-C: the signal goes to every program in the terminal.
    #[cfg(unix)]
    pub fn interrupt(&self) {
        let group = format!("-{}", self.child.id());
        let sent = Command::new("/bin/kill")
            .args(["-INT", "--", &group])
            .status()
            .unwrap();
        assert!(sent.success());
    }

    /// Types the rest of the answers, closes the terminal and waits.
    pub fn answer(mut self, text: &str) -> Ran {
        // It may end without reading them all.
        let _ = self
            .child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(text.as_bytes());
        drop(self.child.stdin.take());
        self.end()
    }

    pub fn end(mut self) -> Ran {
        let stdin = self.child.stdin.take();
        let out = self.child.wait_with_output().unwrap();
        drop(stdin);
        self.said.extend(out.stdout);
        self.said.extend(out.stderr);
        Ran {
            status: out.status,
            said: String::from_utf8_lossy(&self.said).replace("\r\n", "\n"),
        }
    }
}

/// How a command ended, and all it said.
pub struct Ran {
    status: ExitStatus,
    said: String,
}

impl Ran {
    #[track_caller]
    pub fn ok(self) -> Ran {
        assert!(self.status.success(), "{}", self.said);
        self
    }

    #[track_caller]
    pub fn fails(self) -> Ran {
        assert!(!self.status.success(), "{}", self.said);
        self
    }

    #[track_caller]
    pub fn says(&self, text: &str) -> &Ran {
        assert!(self.said.contains(text), "no {text:?} in: {}", self.said);
        self
    }

    #[track_caller]
    pub fn never_says(&self, text: &str) -> &Ran {
        assert!(!self.said.contains(text), "{text:?} in: {}", self.said);
        self
    }

    pub fn text(&self) -> &str {
        &self.said
    }

    /// The line of a list that starts with this name.
    #[track_caller]
    pub fn line(&self, name: &str) -> &str {
        let mut lines = self.said.lines();
        lines
            .find(|l| l.trim_start().starts_with(name))
            .unwrap_or_else(|| panic!("no line {name:?} in: {}", self.said))
    }
}
