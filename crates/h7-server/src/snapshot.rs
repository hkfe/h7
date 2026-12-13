//! Session snapshots: what a session needs to come back after the server
//! process is gone (spec `docs/design/2026-12-13-v1-core.md` §1.1).
//!
//! One file per session, next to its event log: `<sessions>/<id>.snapshot.json`.
//! The session's disk writer writes it (see `session.rs`, "Snapshots"), after
//! the log lines queued before it, atomically: a temp file, then a rename. The
//! log stays the truth for turns and approvals; the snapshot only fills in what
//! the log does not hold (the resume token, queued texts, attached context,
//! tunnel state), and may lag the log by the events written after its last
//! save.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use h7_protocol::methods::Origin;
use h7_protocol::tunnel::{AcceptPolicy, Envelope, StoredEnvelope};
use serde::{Deserialize, Serialize};

/// The snapshot format this build writes and reads. A newer one is refused.
pub const FORMAT: u32 = 1;

/// What a session needs to come back after the server process is gone.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SessionSnapshot {
    /// [`FORMAT`]. A newer format is refused with a log line; the session is
    /// then not resumed.
    pub format: u32,
    pub id: String,
    pub backend: String,
    pub cwd: PathBuf,
    pub created_at_ms: u64,
    pub saved_at_ms: u64,
    /// The agent's own id for its conversation: Claude's `session_id` (from
    /// `system/init`), Codex's thread id (from `thread/start`). `None`: the
    /// agent cannot pick this conversation up; such a session still comes
    /// back, started fresh with a recap.
    pub resume_token: Option<String>,
    pub model: Option<String>,
    pub mode: Option<String>,
    /// Who picked `mode`.
    #[serde(default)]
    pub mode_origin: Origin,
    /// Who created the session.
    #[serde(default)]
    pub creator: Origin,
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
    /// The last seq written to `<id>.jsonl` when this was saved.
    pub last_seq: u64,
    /// The next turn number to hand out.
    pub next_turn: u64,
    /// The hop of the turn in flight or last delivered.
    pub hop: u32,
    /// The turn the backend was working on, with its text, if any.
    pub in_flight: Option<QueuedTurn>,
    /// Messages waiting behind it, in order.
    #[serde(default)]
    pub queue: Vec<QueuedTurn>,
    /// Context attached and not yet delivered: (from, text).
    #[serde(default)]
    pub attached: Vec<(String, String)>,
    /// The session's AgentTunnel state.
    #[serde(default)]
    pub tunnel: TunnelSessionState,
    /// Set by `close` (user, plugin or agent): never resumed.
    #[serde(default)]
    pub closed: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct QueuedTurn {
    pub turn: u64,
    pub text: String,
    pub hop: u32,
    /// Why this turn may need a user approval before it is dispatched.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gate: Option<SendGate>,
    /// The tunnel envelopes this turn delivers, by id.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub envelopes: Vec<String>,
}

/// Why a queued turn waits for the user's approval before it runs (the
/// non-asking-mode policy, spec §3). Filled in by the policy task (T12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendGate {
    pub origin: Origin,
    pub reason: String,
}

/// A session's AgentTunnel state (spec §2.9).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct TunnelSessionState {
    /// Inbox messages, with their read flags.
    #[serde(default)]
    pub inbox: Vec<StoredEnvelope>,
    /// Turn messages waiting for the session's next turn boundary.
    #[serde(default)]
    pub waiting: Vec<Envelope>,
    /// Asks this session made that are still open (ids).
    #[serde(default)]
    pub asks: Vec<String>,
    #[serde(default)]
    pub accept: AcceptPolicy,
    /// The asks of `asks` in full, with their deadlines: after a restart
    /// they wait on until then, and a reply that comes in time reaches the
    /// session as a turn message (the tool call that waited is gone).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub open_asks: Vec<OpenAskState>,
    /// The envelopes of the queued turns (`QueuedTurn::envelopes` names
    /// them), so a turn held for the user is held again after a restart
    /// with its senders known, and its asks are still answered.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub queued: Vec<Envelope>,
    /// What the senders of `waiting` and `queued` messages asked to hear when
    /// the turn that delivers them ends, by envelope id. Only the ones that
    /// differ from the default (`inbox`) are kept.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub on_done: BTreeMap<String, crate::tunnel::OnDone>,
}

/// An ask a session made that waits for its reply.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OpenAskState {
    pub envelope: Envelope,
    /// When the wait ends (Unix ms).
    pub deadline_ms: u64,
}

/// Why a snapshot file could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("cannot read {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("{path} is not a session snapshot: {source}")]
    Parse {
        path: PathBuf,
        source: serde_json::Error,
    },
    #[error("{path} has snapshot format {format}; this H7 reads up to {FORMAT}")]
    Newer { path: PathBuf, format: u32 },
}

/// `<dir>/<id>.snapshot.json`.
pub fn path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.snapshot.json"))
}

/// Reads a snapshot, refusing a format newer than [`FORMAT`].
pub fn read(path: &Path) -> Result<SessionSnapshot, ReadError> {
    let bytes = std::fs::read(path).map_err(|source| ReadError::Io {
        path: path.to_owned(),
        source,
    })?;
    parse(&bytes, path)
}

fn parse(bytes: &[u8], path: &Path) -> Result<SessionSnapshot, ReadError> {
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    let parse_error = |source| ReadError::Parse {
        path: path.to_owned(),
        source,
    };
    // The format first: a newer snapshot may not parse as this one.
    let Format { format } = serde_json::from_slice(bytes).map_err(parse_error)?;
    if format > FORMAT {
        return Err(ReadError::Newer {
            path: path.to_owned(),
            format,
        });
    }
    serde_json::from_slice(bytes).map_err(parse_error)
}

/// Writes `snapshot` to `path` atomically: a temp file beside it, then a
/// rename over it, so a reader sees the old snapshot or the new one, never
/// half of one.
pub async fn write(path: &Path, snapshot: &SessionSnapshot) -> std::io::Result<()> {
    let bytes = serde_json::to_vec(snapshot)?;
    if let Some(dir) = path.parent() {
        tokio::fs::create_dir_all(dir).await?;
    }
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let temp = PathBuf::from(temp);
    tokio::fs::write(&temp, &bytes).await?;
    tokio::fs::rename(&temp, path).await
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub(crate) fn sample() -> SessionSnapshot {
        SessionSnapshot {
            format: FORMAT,
            id: "a1b2".into(),
            backend: "claude".into(),
            cwd: PathBuf::from("/work/h7"),
            created_at_ms: 1_765_600_000_000,
            saved_at_ms: 1_765_600_123_000,
            resume_token: Some("5d0c".into()),
            model: Some("opus".into()),
            mode: Some("default".into()),
            mode_origin: Origin::User,
            creator: Origin::Plugin("dispatch".into()),
            labels: BTreeMap::from([("role".into(), "fixer".into())]),
            last_seq: 412,
            next_turn: 8,
            hop: 1,
            in_flight: Some(QueuedTurn {
                turn: 7,
                text: "Fix the review findings".into(),
                hop: 1,
                gate: None,
                envelopes: Vec::new(),
            }),
            queue: Vec::new(),
            attached: Vec::new(),
            tunnel: TunnelSessionState::default(),
            closed: false,
        }
    }

    #[test]
    fn the_spec_example_reads() {
        let text = r#"{"format":1,"id":"a1b2","backend":"claude","cwd":"/work/h7","created_at_ms":1765600000000,
 "saved_at_ms":1765600123000,"resume_token":"5d0c","model":"opus","mode":"default",
 "mode_origin":{"by":"user"},"creator":{"by":"plugin","name":"dispatch"},
 "labels":{"role":"fixer"},"last_seq":412,"next_turn":8,"hop":1,
 "in_flight":{"turn":7,"text":"Fix the review findings","hop":1},
 "queue":[],"attached":[],"tunnel":{"inbox":[],"asks":[]},"closed":false}"#;
        let read = parse(text.as_bytes(), Path::new("x")).unwrap();
        assert_eq!(read, sample());
    }

    #[test]
    fn a_snapshot_round_trips() {
        let mut snapshot = sample();
        snapshot.queue.push(QueuedTurn {
            turn: 8,
            text: "and then this".into(),
            hop: 0,
            gate: Some(SendGate {
                origin: Origin::Plugin("p".into()),
                reason: "mode bypassPermissions does not ask".into(),
            }),
            envelopes: vec!["msg_1".into()],
        });
        snapshot.attached.push(("memory".into(), "use tabs".into()));
        let bytes = serde_json::to_vec(&snapshot).unwrap();
        assert_eq!(parse(&bytes, Path::new("x")).unwrap(), snapshot);
    }

    #[test]
    fn a_newer_format_is_refused() {
        let mut value = serde_json::to_value(sample()).unwrap();
        value["format"] = 2.into();
        // A newer format may change anything else too.
        value["queue"] = "not a list".into();
        let bytes = serde_json::to_vec(&value).unwrap();
        let error = parse(&bytes, Path::new("s.snapshot.json")).unwrap_err();
        assert!(
            matches!(error, ReadError::Newer { format: 2, .. }),
            "{error}"
        );
        assert!(error.to_string().contains("format 2"), "{error}");
    }

    #[tokio::test]
    async fn write_is_atomic_and_replaces() {
        let dir = tempfile::tempdir().unwrap();
        let file = path(dir.path(), "a1b2");
        let mut snapshot = sample();
        write(&file, &snapshot).await.unwrap();
        snapshot.last_seq = 413;
        write(&file, &snapshot).await.unwrap();
        assert_eq!(read(&file).unwrap(), snapshot);
        let names: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, ["a1b2.snapshot.json"]);
    }
}
