//! Adding an account: `h7-server account add` in a terminal window of its
//! own, where the provider's own program does the login. The page only says
//! of which provider; the name is typed in the terminal, and nothing of a
//! login comes back to the app but that H7 lists one account more.

#[cfg(unix)]
use std::ffi::OsStr;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

#[cfg(not(target_os = "macos"))]
use crate::search_path;
use crate::wire::home::Home;
use crate::wire::launch;

/// The providers that can have several logins (their manifests'
/// `[accounts]`).
const PROVIDERS: [&str; 2] = ["claude", "codex"];

/// The least time between two windows: a page gone wrong must not fill the
/// screen with them.
const APART: Duration = Duration::from_secs(3);

/// What says where the main login of a provider is.
#[cfg(target_os = "macos")]
const FOLDERS: [&str; 2] = ["CLAUDE_CONFIG_DIR", "CODEX_HOME"];

/// When the last window was opened.
#[derive(Default)]
pub struct SignIn(Mutex<Option<Instant>>);

impl SignIn {
    /// Opens a terminal window that adds an account of `provider`.
    pub async fn add(&self, provider: &str) -> Result<(), String> {
        let provider = known(provider)?;
        self.turn(Instant::now())?;
        let home = Home::find();
        let opened = match launch::server_path(&home.path) {
            Ok(server) => open(&server, &home.path, provider).await,
            Err(e) => Err(io::Error::other(e.message)),
        };
        opened.map_err(|e| {
            format!("no terminal window opened ({e}). In one, run: h7 account add {provider}")
        })
    }

    fn turn(&self, now: Instant) -> Result<(), String> {
        let mut last = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if last.is_some_and(|last| now.saturating_duration_since(last) < APART) {
            return Err("a terminal window was opened just now".into());
        }
        *last = Some(now);
        Ok(())
    }
}

/// `provider` as this app spells it: no text of the page's gets further.
fn known(provider: &str) -> Result<&'static str, String> {
    (PROVIDERS.into_iter())
        .find(|one| *one == provider)
        .ok_or_else(|| "H7 cannot add an account of this agent".into())
}

/// The words after the server's program.
fn words(home: &Path, provider: &str) -> [OsString; 6] {
    [
        "account".into(),
        "add".into(),
        provider.into(),
        "--home".into(),
        home.into(),
        "--stay".into(),
    ]
}

/// Starts `command` and waits for its end elsewhere: on Unix it would stay
/// a zombie otherwise.
#[cfg(not(target_os = "macos"))]
fn start(mut command: Command) -> io::Result<()> {
    let mut child = command.spawn()?;
    std::thread::Builder::new()
        .name("terminal exit".into())
        .spawn(move || child.wait())?;
    Ok(())
}

/// Terminal, or what the user has open `.command` files, runs one in the
/// user's own shell, so `claude` is found as in any other window.
#[cfg(target_os = "macos")]
async fn open(server: &Path, home: &Path, provider: &str) -> io::Result<()> {
    let folders = FOLDERS.map(|name| (name, std::env::var_os(name)));
    let text = script(server, &words(home, provider), &folders);
    let file = write_script(&home.join("run"), &text)?;
    let mut open = Command::new("/usr/bin/open");
    open.arg(&file);
    let done = tokio::task::spawn_blocking(move || open.output()).await?;
    let why = match done {
        Ok(done) if done.status.success() => return Ok(()),
        Ok(done) => String::from_utf8_lossy(&done.stderr).trim().to_owned(),
        Err(e) => e.to_string(),
    };
    let _ = std::fs::remove_file(&file);
    Err(io::Error::other(why))
}

/// A shell script that deletes itself and becomes `server` with `words`.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn script(server: &Path, words: &[OsString], vars: &[(&str, Option<OsString>)]) -> Vec<u8> {
    let mut text = b"#!/bin/sh\nrm -f -- \"$0\"\n".to_vec();
    for (name, value) in vars {
        if let Some(value) = value {
            text.extend_from_slice(format!("export {name}=").as_bytes());
            quote(&mut text, value);
            text.push(b'\n');
        }
    }
    text.extend_from_slice(b"exec ");
    quote(&mut text, server.as_os_str());
    for word in words {
        text.push(b' ');
        quote(&mut text, word);
    }
    text.push(b'\n');
    text
}

/// `word` as sh reads it back, whatever is in it.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn quote(text: &mut Vec<u8>, word: &OsStr) {
    use std::os::unix::ffi::OsStrExt;
    text.push(b'\'');
    for &byte in word.as_bytes() {
        match byte {
            b'\'' => text.extend_from_slice(br"'\''"),
            _ => text.push(byte),
        }
    }
    text.push(b'\'');
}

/// Writes the script into `folder`, which is the user's alone. One that was
/// never run is replaced.
#[cfg(any(target_os = "macos", all(test, unix)))]
fn write_script(folder: &Path, text: &[u8]) -> io::Result<std::path::PathBuf> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let file = folder.join("add-account.command");
    match std::fs::remove_file(&file) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    (std::fs::OpenOptions::new().write(true).create_new(true))
        .mode(0o700)
        .open(&file)?
        .write_all(text)?;
    Ok(file)
}

/// A console window of its own. It has the PATH a server started here gets:
/// the app's own may be an old one.
#[cfg(windows)]
async fn open(server: &Path, home: &Path, provider: &str) -> io::Result<()> {
    use std::os::windows::process::CommandExt;
    const CREATE_NEW_CONSOLE: u32 = 0x0000_0010;
    let mut command = Command::new(server);
    command.args(words(home, provider));
    with_path(&mut command, home).await;
    command.creation_flags(CREATE_NEW_CONSOLE);
    start(command)
}

/// The terminals tried, the desktop's own choice first, each with what
/// stands between it and the program it runs.
#[cfg(any(target_os = "linux", all(test, unix)))]
const TERMINALS: [(&str, &[&str]); 12] = [
    ("xdg-terminal-exec", &[]),
    ("x-terminal-emulator", &["-e"]),
    ("ptyxis", &["--"]),
    ("gnome-terminal", &["--"]),
    ("konsole", &["-e"]),
    ("xfce4-terminal", &["-x"]),
    ("kitty", &[]),
    ("alacritty", &["-e"]),
    ("foot", &[]),
    ("wezterm", &["start", "--"]),
    ("ghostty", &["-e"]),
    ("xterm", &["-e"]),
];

#[cfg(target_os = "linux")]
async fn open(server: &Path, home: &Path, provider: &str) -> io::Result<()> {
    let on = std::env::var_os("PATH").unwrap_or_default();
    let mut command = in_terminal(&on, server, &words(home, provider))
        .ok_or_else(|| io::Error::other("no terminal program was found"))?;
    with_path(&mut command, home).await;
    crate::start::own_session(&mut command);
    start(command)
}

/// `server` with `words` in the first terminal there is on `path`.
#[cfg(any(target_os = "linux", all(test, unix)))]
fn in_terminal(path: &OsStr, server: &Path, words: &[OsString]) -> Option<Command> {
    let (program, before) = TERMINALS.iter().find_map(|(name, before)| {
        Some((crate::search_path::program_on(name, path, false)?, before))
    })?;
    let mut command = Command::new(program);
    command.args(*before).arg(server).args(words);
    Some(command)
}

/// Gives `command` what a server started here would have.
#[cfg(not(target_os = "macos"))]
async fn with_path(command: &mut Command, home: &Path) {
    let found = search_path::find(home).await;
    command.envs(found.vars);
    if let Some(path) = found.path {
        command.env("PATH", path);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn only_a_provider_with_accounts_gets_a_window_and_not_two_at_once() {
        assert_eq!(known("codex"), Ok("codex"));
        for other in ["", "Claude", "gemini", "claude --folder /x", "claude;x"] {
            assert!(known(other).is_err(), "{other}");
        }
        let (sign_in, now) = (SignIn::default(), Instant::now());
        assert_eq!(sign_in.turn(now), Ok(()));
        assert!(sign_in.turn(now + APART / 2).is_err());
        assert_eq!(sign_in.turn(now + APART), Ok(()));
    }

    #[cfg(unix)]
    #[test]
    fn the_script_runs_the_server_with_every_word_whole_and_is_gone() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let odd = dir.path().join("it's $HOME; \"`x`\" ü\n&");
        std::fs::create_dir(&odd).unwrap();
        let server = odd.join("h7-server");
        std::fs::write(
            &server,
            "#!/bin/sh\nprintf '%s|' \"$@\" \"$CODEX_HOME\" \"${CLAUDE_CONFIG_DIR-none}\"\n",
        )
        .unwrap();
        std::fs::set_permissions(&server, std::fs::Permissions::from_mode(0o700)).unwrap();
        let vars = [
            ("CODEX_HOME", Some(odd.clone().into_os_string())),
            ("CLAUDE_CONFIG_DIR", None),
        ];
        let text = script(&server, &words(&odd, "claude"), &vars);
        // One left from before does not stop it.
        write_script(dir.path(), b"old").unwrap();
        let file = write_script(dir.path(), &text).unwrap();
        let mode = std::fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
        let out = (Command::new("/bin/sh").arg(&file))
            .env_remove("CLAUDE_CONFIG_DIR")
            .output()
            .unwrap();
        let odd = odd.to_str().unwrap();
        assert_eq!(
            String::from_utf8_lossy(&out.stdout),
            format!("account|add|claude|--home|{odd}|--stay|{odd}|none|")
        );
        assert!(!file.exists());
    }

    #[cfg(unix)]
    #[test]
    fn the_first_terminal_there_is_gets_the_server_as_it_wants_it() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().as_os_str();
        let server = Path::new("/a b/h7-server");
        let words = words(Path::new("/home/x"), "codex");
        assert!(in_terminal(path, server, &words).is_none());
        for (name, before) in [("xterm", "-e"), ("gnome-terminal", "--")] {
            let program = dir.path().join(name);
            std::fs::write(&program, "").unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o700)).unwrap();
            let command = in_terminal(path, server, &words).unwrap();
            assert_eq!(command.get_program(), program);
            let args: Vec<_> = command.get_args().collect();
            assert_eq!(args[..2], [OsStr::new(before), server.as_os_str()]);
            assert_eq!(args[2..], words.each_ref().map(OsString::as_os_str));
        }
    }
}
