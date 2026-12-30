//! How a record becomes a log entry's payload. Plan 7's schema codec
//! (Protobuf, spec 6) implements [`EntryCodec`]; tests use
//! `testing::JsonCodec` (feature `test-util`).

use std::path::Path;

use bytes::Bytes;

use crate::mirror::RecordBody;
use crate::session::SessionRoute;

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("could not encode a record")]
    Encode(#[source] Box<dyn std::error::Error + Send + Sync>),
}

pub trait EntryCodec: Send + Sync {
    fn encode(&self, body: &RecordBody) -> Result<Bytes, CodecError>;

    /// The log kind stored for a record kind (default: unchanged).
    fn kind(&self, record_kind: &'static str) -> String {
        record_kind.to_owned()
    }

    /// Encodes a record stored under `record_kind` (default: `encode`). A
    /// codec whose payload follows the kind (Plan 7's schema codec) uses it
    /// for bodies the mirror stores under another kind, such as subagent
    /// events folded into `agent_progress`.
    fn encode_as(&self, record_kind: &'static str, body: &RecordBody) -> Result<Bytes, CodecError> {
        let _ = record_kind;
        self.encode(body)
    }

    /// Encodes a record of a session that runs in folder `cwd` (default:
    /// `encode_as`). Plan 7's schema codec uses it to show a tool call's
    /// paths relative to the thread's folder.
    fn encode_in(
        &self,
        record_kind: &'static str,
        body: &RecordBody,
        cwd: &Path,
    ) -> Result<Bytes, CodecError> {
        let _ = cwd;
        self.encode_as(record_kind, body)
    }

    /// Encodes a record that a session on `route` wrote, in folder `cwd`
    /// (default: `encode_in`). Plan (b)'s schema codec stamps the route on
    /// agent entries, turn starts and the session's start.
    fn encode_on(
        &self,
        record_kind: &'static str,
        body: &RecordBody,
        cwd: &Path,
        route: &SessionRoute,
    ) -> Result<Bytes, CodecError> {
        let _ = route;
        self.encode_in(record_kind, body, cwd)
    }
}
