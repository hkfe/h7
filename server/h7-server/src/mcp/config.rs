//! H7's MCP server for one launch: its token, its environment and its
//! `--mcp-config` file (spec §10.1).
//!
//! - The file is `<home>/run/mcp/<thread>-<random>.json`, new for each
//!   launch, so a launch that ends never removes the next one's file.
//! - It is created new and readable by its owner only, in a folder only
//!   its owner may use: modes 0600 and 0700 on Unix; on Windows, protected
//!   DACLs for the user and SYSTEM, so a home such as `C:\h7` that lets
//!   other users read it gives them nothing here.
//! - The token is in the file and in the MCP server's environment, never
//!   on a command line.
//! - Dropping the [`McpLaunch`] (when the CLI has exited) removes the file
//!   and revokes the token. A file a crash (or Windows) left behind is
//!   removed when the server next starts ([`clear`]); its token died with
//!   the server that issued it.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use h7_core::McpServer;

use super::auth::{Grant, Tokens};

/// The token's variable in the MCP server's environment.
pub const TOKEN_ENV: &str = "H7_MCP_TOKEN";
/// The server's local address in the MCP server's environment.
pub const SOCKET_ENV: &str = "H7_SOCKET";

/// `<home>/run/mcp`: every launch's config file.
pub fn dir(home: &Path) -> PathBuf {
    home.join("run").join("mcp")
}

/// Removes every config file in `dir` (from a server that is gone). Run
/// once at start, before any launch. A folder that is not there is fine.
pub fn clear(dir: &Path) -> io::Result<()> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e),
    };
    let mut first_error = None;
    for entry in entries {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "json")
            && let Err(e) = fs::remove_file(&path)
        {
            first_error.get_or_insert(e);
        }
    }
    first_error.map_or(Ok(()), Err)
}

/// One launch's MCP server. Keep it as long as the CLI runs.
#[derive(Debug)]
pub struct McpLaunch {
    server: McpServer,
    file: PathBuf,
    _grant: Grant,
}

/// Where H7's server starts, and how it reaches the hub.
#[derive(Debug, Clone)]
pub struct Where<'a> {
    /// `<home>/run/mcp`.
    pub dir: &'a Path,
    /// This `h7-server` executable.
    pub exe: &'a Path,
    /// The server's local address (a socket path or a pipe name).
    pub socket: &'a str,
}

impl McpLaunch {
    /// Issues a token for `thread` and writes the config file. An empty
    /// thread, or a path that is not UTF-8 (JSON cannot carry it), is
    /// `InvalidInput`.
    pub fn prepare(at: &Where<'_>, tokens: &Tokens, thread: &str) -> io::Result<McpLaunch> {
        if thread.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "no thread id"));
        }
        for path in [at.exe, at.dir] {
            if path.to_str().is_none() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not UTF-8", path.display()),
                ));
            }
        }
        let grant = tokens.issue(thread)?;
        let mut server = McpServer {
            command: at.exe.to_path_buf(),
            args: vec!["mcp".into(), "--thread".into(), thread.to_owned()],
            env: [
                (TOKEN_ENV.to_owned(), grant.token().to_owned()),
                (SOCKET_ENV.to_owned(), at.socket.to_owned()),
            ]
            .into(),
            config_file: None,
        };
        let file = at.dir.join(file_name(thread)?);
        private_dir(at.dir)?;
        write_new_private(
            &file,
            h7_claude::launch::mcp_config(&server)
                .to_string()
                .as_bytes(),
        )?;
        server.config_file = Some(file.clone());
        Ok(McpLaunch {
            server,
            file,
            _grant: grant,
        })
    }

    /// The server, for the backend's launch.
    pub fn server(&self) -> &McpServer {
        &self.server
    }
}

impl Drop for McpLaunch {
    fn drop(&mut self) {
        if let Err(e) = fs::remove_file(&self.file)
            && e.kind() != io::ErrorKind::NotFound
        {
            crate::log::write(format!(
                "cannot remove {} (it goes at the next start): {e}",
                self.file.display()
            ));
        }
    }
}

/// `<thread>-<random>.json`, with anything but letters, digits, `-` and `_`
/// in the thread id replaced, so the name stays in the folder.
fn file_name(thread: &str) -> io::Result<String> {
    let safe: String = thread
        .chars()
        .take(64)
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let random = &h7_protocol::transport::nonce()?[..8];
    Ok(format!("{safe}-{random}.json"))
}

fn private_dir(dir: &Path) -> io::Result<()> {
    fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    #[cfg(windows)]
    crate::listener::security::own_folder(dir)?;
    Ok(())
}

/// Creates `path`, which must not exist, readable by its owner only. A
/// file left half written is removed.
fn write_new_private(path: &Path, bytes: &[u8]) -> io::Result<()> {
    #[cfg(unix)]
    let mut file = {
        use std::os::unix::fs::OpenOptionsExt;
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)?
    };
    #[cfg(windows)]
    let mut file = crate::listener::security::create_private_file(path)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    if written.is_err() {
        drop(file);
        let _ = fs::remove_file(path);
    }
    written
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    fn at(dir: &Path) -> Where<'_> {
        Where {
            dir,
            exe: Path::new("/opt/h7/h7-server"),
            socket: "/home/u/.h7/h7.sock",
        }
    }

    #[test]
    fn a_launch_writes_a_config_that_starts_h7_for_its_thread() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("run").join("mcp");
        let tokens = Tokens::new();
        let launch = McpLaunch::prepare(&at(&dir), &tokens, "t1").unwrap();
        let server = launch.server();
        let file = server.config_file.clone().unwrap();
        assert!(file.starts_with(&dir));
        let config: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        let h7 = &config["mcpServers"]["h7"];
        assert_eq!(h7["command"], "/opt/h7/h7-server");
        assert_eq!(h7["args"], serde_json::json!(["mcp", "--thread", "t1"]));
        assert_eq!(h7["env"][SOCKET_ENV], "/home/u/.h7/h7.sock");
        // The token in the file is the launch's, and good for t1 only.
        let token = h7["env"][TOKEN_ENV].as_str().unwrap();
        assert_eq!(server.env[TOKEN_ENV], token);
        assert_eq!(tokens.bind(token, "t1").unwrap().thread(), "t1");
        assert!(tokens.bind(token, "t2").is_err());
    }

    #[test]
    fn the_end_of_a_launch_removes_its_file_and_revokes_its_token() {
        let home = tempfile::tempdir().unwrap();
        let tokens = Tokens::new();
        let first = McpLaunch::prepare(&at(home.path()), &tokens, "t1").unwrap();
        // The next launch of the same thread, while the first is ending.
        let second = McpLaunch::prepare(&at(home.path()), &tokens, "t1").unwrap();
        let (one, two) = (first.server().clone(), second.server().clone());
        assert_ne!(one.config_file, two.config_file);
        drop(first);
        assert!(!one.config_file.unwrap().exists());
        assert!(tokens.bind(&one.env[TOKEN_ENV], "t1").is_err());
        assert!(two.config_file.as_ref().unwrap().exists());
        assert!(tokens.bind(&two.env[TOKEN_ENV], "t1").is_ok());
    }

    #[test]
    fn a_thread_id_cannot_put_the_file_elsewhere() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        let tokens = Tokens::new();
        for thread in ["../../evil", "a/b", "a\\b", "C:x", ".", ".."] {
            let launch = McpLaunch::prepare(&at(&dir), &tokens, thread).unwrap();
            let file = launch.server().config_file.clone().unwrap();
            assert_eq!(file.parent(), Some(dir.as_path()), "{thread:?}");
            // The thread itself is passed unchanged, for the hub to check.
            assert_eq!(launch.server().args[2], thread);
        }
    }

    #[test]
    fn an_empty_thread_gets_no_token_and_no_file() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        let tokens = Tokens::new();
        let e = McpLaunch::prepare(&at(&dir), &tokens, "").unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        assert!(!dir.exists());
    }

    #[test]
    fn a_path_that_is_not_utf8_is_refused() {
        #[cfg(unix)]
        let bad = {
            use std::os::unix::ffi::OsStrExt;
            PathBuf::from(std::ffi::OsStr::from_bytes(b"/opt/h7/\xff"))
        };
        #[cfg(windows)]
        let bad = {
            use std::os::windows::ffi::OsStringExt;
            // A lone surrogate.
            PathBuf::from(std::ffi::OsString::from_wide(&[0x43, 0x3a, 0x5c, 0xd800]))
        };
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("mcp");
        let tokens = Tokens::new();
        let as_exe = Where {
            exe: &bad,
            ..at(&dir)
        };
        let as_dir = Where {
            dir: &bad,
            ..at(&dir)
        };
        for at in [as_exe, as_dir] {
            let e = McpLaunch::prepare(&at, &tokens, "t1").unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
        }
        assert!(!dir.exists());
    }

    #[test]
    fn clear_removes_files_left_by_an_earlier_server() {
        let home = tempfile::tempdir().unwrap();
        let dir = dir(home.path());
        // No folder yet: nothing to do.
        clear(&dir).unwrap();
        let launch = McpLaunch::prepare(&at(&dir), &Tokens::new(), "t1").unwrap();
        let file = launch.server().config_file.clone().unwrap();
        // A crash: the launch is never dropped.
        std::mem::forget(launch);
        fs::write(dir.join("notes.txt"), "keep").unwrap();
        clear(&dir).unwrap();
        assert!(!file.exists());
        assert!(dir.join("notes.txt").exists());
    }

    #[test]
    fn a_long_home_still_gets_its_file() {
        let home = tempfile::tempdir().unwrap();
        // Over Windows' 260-character MAX_PATH on every OS, even with a
        // short temp folder.
        let long = home
            .path()
            .join("h".repeat(100))
            .join("o".repeat(100))
            .join("m".repeat(100));
        let dir = long.join("run").join("mcp");
        let launch = McpLaunch::prepare(&at(&dir), &Tokens::new(), "t1").unwrap();
        let file = launch.server().config_file.clone().unwrap();
        assert!(file.as_os_str().len() > 260, "{}", file.display());
        let config: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert!(config["mcpServers"]["h7"].is_object());
    }

    #[cfg(windows)]
    #[test]
    fn the_file_and_its_folder_are_for_their_owner_only() {
        use std::os::windows::ffi::OsStrExt;

        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::DACL_SECURITY_INFORMATION;

        /// The DACL of the file or folder at `path`, as SDDL.
        fn dacl(path: &Path) -> String {
            let name: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
            // SAFETY: `name` is NUL-terminated; what Windows allocates is
            // freed once copied.
            unsafe {
                let mut descriptor = std::ptr::null_mut();
                let got = GetNamedSecurityInfoW(
                    name.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut descriptor,
                );
                assert_eq!(got, 0, "GetNamedSecurityInfoW failed: {got}");
                let mut text: *mut u16 = std::ptr::null_mut();
                let converted = ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    descriptor,
                    SDDL_REVISION_1,
                    DACL_SECURITY_INFORMATION,
                    &mut text,
                    std::ptr::null_mut(),
                );
                assert_ne!(converted, 0, "{}", io::Error::last_os_error());
                let mut n = 0;
                while *text.add(n) != 0 {
                    n += 1;
                }
                let sddl = String::from_utf16_lossy(std::slice::from_raw_parts(text, n));
                LocalFree(text.cast());
                LocalFree(descriptor);
                sddl
            }
        }

        /// The trustees of `sddl`'s entries; all must allow.
        fn trustees(sddl: &str) -> Vec<String> {
            let aces: Vec<&str> = sddl.split('(').skip(1).collect();
            aces.iter()
                .map(|ace| {
                    assert!(ace.starts_with("A;"), "{sddl}");
                    let ace = ace.trim_end_matches(')');
                    ace.rsplit(';').next().unwrap().to_owned()
                })
                .collect()
        }

        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("run").join("mcp");
        let launch = McpLaunch::prepare(&at(&dir), &Tokens::new(), "t1").unwrap();
        let file = launch.server().config_file.clone().unwrap();
        // A temp folder lets others in through inherited entries; none
        // may reach the file or its folder.
        let sid = crate::listener::security::current_user_sid().unwrap();
        // This user may come out as the alias LA (the built-in admin).
        let me = |t: &str| t == sid || t == "LA";
        for path in [&file, &dir] {
            let sddl = dacl(path);
            assert!(sddl.starts_with("D:P"), "{sddl}: inherits from its folder");
            let who = trustees(&sddl);
            assert_eq!(who.len(), 2, "{sddl}");
            assert!(who.iter().any(|t| t == "SY"), "{sddl}");
            assert!(who.iter().any(|t| me(t)), "{sddl}");
            for other in ["WD", "AU", "BU", "BA", "S-1-1-0"] {
                assert!(!who.iter().any(|t| t == other), "{sddl}");
            }
        }
        // The content is still there for the owner.
        let config: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
        assert!(config["mcpServers"]["h7"].is_object());
    }

    #[cfg(unix)]
    #[test]
    fn the_file_is_for_its_owner_only() {
        use std::os::unix::fs::PermissionsExt;
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("run").join("mcp");
        let launch = McpLaunch::prepare(&at(&dir), &Tokens::new(), "t1").unwrap();
        let file = launch.server().config_file.clone().unwrap();
        let mode = fs::metadata(&file).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
        let mode = fs::metadata(&dir).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}
