//! Discord's local IPC: a named pipe on Windows, a Unix socket elsewhere.
//! A frame is an opcode (u32, little-endian), a length (u32,
//! little-endian) and that many bytes of JSON.

use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
#[cfg(unix)]
use std::time::Duration;

use serde_json::{Value, json};

use crate::Activity;

pub const HANDSHAKE: u32 = 0;
pub const FRAME: u32 = 1;
pub const CLOSE: u32 = 2;
pub const PING: u32 = 3;
pub const PONG: u32 = 4;

/// The longest frame read; Discord's are a few KiB.
const MAX_FRAME: u32 = 1 << 20;

/// How long a read or write on a Unix socket may take. (A Windows pipe
/// opened as a file has no timeout.)
#[cfg(unix)]
const IO_TIMEOUT: Duration = Duration::from_secs(5);

/// Where a running Discord listens (Stable, PTB and Canary alike): the
/// first of `discord-ipc-0` to `discord-ipc-9` that answers.
pub fn endpoints() -> Vec<PathBuf> {
    if cfg!(windows) {
        return (0..10)
            .map(|i| PathBuf::from(format!(r"\\.\pipe\discord-ipc-{i}")))
            .collect();
    }
    let mut dirs: Vec<PathBuf> = Vec::new();
    for var in ["XDG_RUNTIME_DIR", "TMPDIR", "TMP", "TEMP"] {
        if let Some(dir) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            let dir = PathBuf::from(dir);
            if var == "XDG_RUNTIME_DIR" {
                // Flatpak's and Snap's Discord put theirs one level down.
                dirs.push(dir.join("app/com.discordapp.Discord"));
                dirs.push(dir.join("snap.discord"));
            }
            dirs.push(dir);
        }
    }
    dirs.push(PathBuf::from("/tmp"));
    let mut seen = Vec::new();
    for dir in dirs {
        if !seen.contains(&dir) {
            seen.push(dir);
        }
    }
    (0..10)
        .flat_map(|i| seen.iter().map(move |d| d.join(format!("discord-ipc-{i}"))))
        .collect()
}

trait Stream: Read + Write + Send {}
impl<T: Read + Write + Send> Stream for T {}

fn open(path: &Path) -> io::Result<Box<dyn Stream>> {
    #[cfg(windows)]
    {
        let pipe = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?;
        // Pipe names are machine-wide: another user's process could have
        // taken `discord-ipc-0` before Discord, to read every card.
        if !owner::same_user(&pipe) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the pipe is served by another user's process",
            ));
        }
        Ok(Box::new(pipe))
    }
    #[cfg(unix)]
    {
        // /tmp is shared: a socket another user made there is theirs to
        // read every activity from, never Discord's.
        if !mine(&std::fs::metadata(path)?) {
            return Err(io::ErrorKind::PermissionDenied.into());
        }
        let socket = std::os::unix::net::UnixStream::connect(path)?;
        socket.set_read_timeout(Some(IO_TIMEOUT))?;
        socket.set_write_timeout(Some(IO_TIMEOUT))?;
        Ok(Box::new(socket))
    }
}

/// Who serves a named pipe.
#[cfg(windows)]
mod owner {
    use std::os::windows::io::AsRawHandle;

    use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
    use windows_sys::Win32::Security::{
        EqualSid, GetTokenInformation, TOKEN_QUERY, TOKEN_USER, TokenUser,
    };
    use windows_sys::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows_sys::Win32::System::Threading::{
        GetCurrentProcess, OpenProcess, OpenProcessToken, PROCESS_QUERY_LIMITED_INFORMATION,
    };

    /// A handle closed when dropped.
    struct Owned(HANDLE);

    impl Drop for Owned {
        fn drop(&mut self) {
            // SAFETY: a handle this module opened, closed once.
            unsafe { CloseHandle(self.0) };
        }
    }

    /// `process`'s token's user (a `TOKEN_USER` and its SID), in a buffer
    /// aligned for it.
    fn user(process: HANDLE) -> Option<Vec<u64>> {
        let mut token: HANDLE = std::ptr::null_mut();
        // SAFETY: `token` is written on success, and closed by `Owned`.
        if unsafe { OpenProcessToken(process, TOKEN_QUERY, &mut token) } == 0 {
            return None;
        }
        let token = Owned(token);
        // A TOKEN_USER and the longest SID fit with room to spare.
        let mut buffer = vec![0u64; 64];
        let size = u32::try_from(std::mem::size_of_val(buffer.as_slice())).ok()?;
        let mut written = 0u32;
        // SAFETY: the buffer is `size` bytes, aligned for TOKEN_USER.
        let got = unsafe {
            GetTokenInformation(
                token.0,
                TokenUser,
                buffer.as_mut_ptr().cast(),
                size,
                &mut written,
            )
        };
        (got != 0).then_some(buffer)
    }

    /// Whether the process serving `pipe` runs as the user this one does.
    pub fn same_user(pipe: &std::fs::File) -> bool {
        let mut pid = 0u32;
        // SAFETY: `pipe` is an open pipe handle; `pid` is written on success.
        if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut pid) } == 0 {
            return false;
        }
        // SAFETY: a plain query; a null handle means no access.
        let server = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
        if server.is_null() {
            return false;
        }
        let server = Owned(server);
        // SAFETY: the current process's pseudo-handle needs no closing.
        let (Some(theirs), Some(ours)) = (user(server.0), user(unsafe { GetCurrentProcess() }))
        else {
            return false;
        };
        // SAFETY: each buffer holds a TOKEN_USER whose SID points into it,
        // and both live until the comparison is done.
        unsafe {
            let sid = |buffer: &[u64]| (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
            EqualSid(sid(&theirs), sid(&ours)) != 0
        }
    }
}

/// Whether this process's user owns the file.
#[cfg(unix)]
fn mine(meta: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    // SAFETY: geteuid has no preconditions and cannot fail.
    meta.uid() == unsafe { libc::geteuid() }
}

/// Writes one frame.
pub fn write_frame(to: &mut impl Write, op: u32, body: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(body)?;
    let len = u32::try_from(body.len()).map_err(|_| io::ErrorKind::InvalidInput)?;
    let mut frame = Vec::with_capacity(8 + body.len());
    frame.extend_from_slice(&op.to_le_bytes());
    frame.extend_from_slice(&len.to_le_bytes());
    frame.extend_from_slice(&body);
    to.write_all(&frame)?;
    to.flush()
}

/// Reads one frame: its opcode and JSON.
pub fn read_frame(from: &mut impl Read) -> io::Result<(u32, Value)> {
    let mut header = [0u8; 8];
    from.read_exact(&mut header)?;
    let op = u32::from_le_bytes([header[0], header[1], header[2], header[3]]);
    let len = u32::from_le_bytes([header[4], header[5], header[6], header[7]]);
    if len > MAX_FRAME {
        return Err(io::Error::new(io::ErrorKind::InvalidData, "frame too long"));
    }
    let mut body = vec![0u8; len as usize];
    from.read_exact(&mut body)?;
    let value = if body.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&body)?
    };
    Ok((op, value))
}

/// Why there is no connection.
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    /// No Discord answered.
    NotRunning,
    /// Discord answered and refused, e.g. `Invalid Client ID`.
    Refused(String),
}

/// A connection to Discord, after the handshake.
pub struct Conn {
    stream: Box<dyn Stream>,
    nonce: u64,
}

impl Conn {
    /// Tries each endpoint in turn and shakes hands with the first that
    /// answers as Discord with `READY`.
    pub fn connect(endpoints: &[PathBuf], client_id: &str) -> Result<Conn, Failure> {
        let mut failure = Failure::NotRunning;
        for path in endpoints {
            let Ok(stream) = open(path) else {
                continue;
            };
            let mut conn = Conn { stream, nonce: 0 };
            match conn.handshake(client_id) {
                Ok(()) => return Ok(conn),
                Err(Some(refused)) => failure = Failure::Refused(refused),
                Err(None) => {}
            }
        }
        Err(failure)
    }

    /// `Err(Some(why))` when Discord refused, `Err(None)` when what
    /// answered was not Discord or went away.
    fn handshake(&mut self, client_id: &str) -> Result<(), Option<String>> {
        let hello = json!({ "v": 1, "client_id": client_id });
        write_frame(&mut self.stream, HANDSHAKE, &hello).map_err(|_| None)?;
        for _ in 0..8 {
            let (op, body) = read_frame(&mut self.stream).map_err(|_| None)?;
            match op {
                FRAME if body["evt"] == "READY" => return Ok(()),
                CLOSE => return Err(Some(message(&body))),
                PING => {
                    write_frame(&mut self.stream, PONG, &body).map_err(|_| None)?;
                }
                _ => {}
            }
        }
        Err(None)
    }

    /// Sets the activity (`None` clears it) for process `pid`. `Ok(Some)`
    /// carries an error Discord answered with; `Err` means the connection
    /// is gone.
    pub fn set_activity(
        &mut self,
        pid: u32,
        activity: Option<&Activity>,
    ) -> io::Result<Option<String>> {
        self.nonce += 1;
        let nonce = self.nonce.to_string();
        let mut args = json!({ "pid": pid });
        if let Some(activity) = activity {
            args["activity"] = activity.to_discord();
        }
        let command = json!({ "cmd": "SET_ACTIVITY", "args": args, "nonce": nonce });
        write_frame(&mut self.stream, FRAME, &command)?;
        for _ in 0..16 {
            let (op, body) = read_frame(&mut self.stream)?;
            match op {
                FRAME if body["nonce"] == nonce.as_str() => {
                    return Ok((body["evt"] == "ERROR").then(|| message(&body["data"])));
                }
                CLOSE => {
                    return Err(io::Error::new(
                        io::ErrorKind::ConnectionAborted,
                        message(&body),
                    ));
                }
                PING => write_frame(&mut self.stream, PONG, &body)?,
                _ => {}
            }
        }
        Ok(None)
    }

    /// Says goodbye; Discord drops what this connection showed.
    pub fn close(mut self) {
        let _ = write_frame(&mut self.stream, CLOSE, &json!({}));
    }
}

fn message(body: &Value) -> String {
    match body["message"].as_str() {
        Some(text) if !text.is_empty() => text.to_string(),
        _ => match body["code"].as_i64() {
            Some(code) => format!("code {code}"),
            None => "no reason given".into(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn only_the_users_own_sockets_are_tried() {
        let dir = std::env::temp_dir().join(format!("h7-discord-mine-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        assert!(mine(&std::fs::metadata(&dir).unwrap()));
        let _ = std::fs::remove_dir(&dir);
        // SAFETY: as in `mine`.
        if unsafe { libc::geteuid() } != 0 {
            // Root's, like another user's socket in /tmp.
            assert!(!mine(&std::fs::metadata("/").unwrap()));
            let theirs = Path::new("/");
            assert!(open(theirs).is_err());
        }
    }

    #[test]
    fn a_frame_is_opcode_length_then_json() {
        let mut bytes = Vec::new();
        write_frame(&mut bytes, HANDSHAKE, &json!({"v": 1})).unwrap();
        assert_eq!(&bytes[..4], &0u32.to_le_bytes());
        assert_eq!(&bytes[4..8], &7u32.to_le_bytes());
        assert_eq!(&bytes[8..], br#"{"v":1}"#);
        let (op, body) = read_frame(&mut bytes.as_slice()).unwrap();
        assert_eq!((op, body), (HANDSHAKE, json!({"v": 1})));
    }

    #[test]
    fn a_huge_length_is_refused_before_reading_it() {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&FRAME.to_le_bytes());
        bytes.extend_from_slice(&u32::MAX.to_le_bytes());
        let error = read_frame(&mut bytes.as_slice()).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }

    #[test]
    fn endpoints_are_discord_ipc_0_to_9() {
        let all = endpoints();
        let first = all[0].to_string_lossy().into_owned();
        assert!(first.ends_with("discord-ipc-0"), "{first}");
        if cfg!(windows) {
            assert_eq!(first, r"\\.\pipe\discord-ipc-0");
            assert_eq!(all.len(), 10);
        }
        let last = all[all.len() - 1].to_string_lossy().into_owned();
        assert!(last.ends_with("discord-ipc-9"), "{last}");
    }
}
