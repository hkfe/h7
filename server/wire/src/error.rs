//! Wire errors. Every error has a stable code (`h7/wire_*`), a message,
//! its cause (the source, where there is one) and a next step.

use std::time::Duration;

use h7_errors::{Code, codes};

/// Which side of a link lacks something.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Local,
    Remote,
}

#[derive(Debug, thiserror::Error)]
pub enum WireError {
    #[error("a {len} byte frame is over the {max} byte limit")]
    FrameTooLarge { len: u64, max: usize },
    #[error("a frame length prefix is not a valid varint")]
    BadVarint,
    #[error("a frame is not a valid ProtoWire message")]
    Decode(#[from] prost::DecodeError),
    /// Never holds `DecodeError::Protobuf`: that is a bad frame (`Decode`).
    #[error("an envelope has a bad field")]
    Envelope(#[source] h7_kernel::DecodeError),
    #[error("a WebSocket text message arrived; ProtoWire uses binary messages")]
    TextFrame,
    /// No ProtoWire version both sides accept. `ours` and `theirs` are the
    /// local and remote ranges; `client` says which side is a client when
    /// one is (a client link needs the exact version, so the message names
    /// the side to upgrade), and is `None` on node-to-node links. `said` is
    /// the refuser's own sentence (`Refusal.message`) when the peer refused:
    /// the server writes the wording, and it is shown as it came.
    #[error("{}", said.clone().unwrap_or_else(|| version_message(*ours, *theirs, *client)))]
    Version {
        ours: (u32, u32),
        theirs: (u32, u32),
        client: Option<Side>,
        said: Option<String>,
    },
    #[error("feature `{feature}` is required but missing on the {missing_on:?} side")]
    MissingFeature { feature: String, missing_on: Side },
    #[error("the peer refused the link: {code} ({detail})")]
    Refused { code: String, detail: String },
    #[error("the peer's handshake proof does not verify")]
    BadProof,
    #[error("a node key is not a valid ed25519 public key")]
    BadKey,
    #[error("the TLS key and the handshake key differ")]
    PeerKeyMismatch,
    #[error("unexpected handshake message, wanted {expected}")]
    Unexpected { expected: &'static str },
    #[error("timed out after {after:?} during {during}")]
    Timeout {
        after: Duration,
        during: &'static str,
    },
    #[error("the connection is closed")]
    Closed,
    #[error("busy, retry after {retry_after:?}")]
    Busy { retry_after: Duration },
    #[error("no link to the node of {to}")]
    NoRoute { to: String },
    #[error("node {node} is not admitted")]
    NotAdmitted { node: String },
    #[error("bad endpoint `{endpoint}`")]
    BadEndpoint { endpoint: String },
    #[error("the OS random source failed")]
    Entropy,
    #[error("I/O failed")]
    Io(#[from] std::io::Error),
    #[error("TLS failed")]
    Tls(#[from] rustls::Error),
    #[error("QUIC connect failed")]
    QuicConnect(#[from] quinn::ConnectError),
    #[error("QUIC connection failed")]
    QuicConnection(#[from] quinn::ConnectionError),
    #[error("the TLS provider has no QUIC initial cipher suite")]
    QuicCrypto,
    #[error("WebSocket failed")]
    Ws(#[source] Box<tokio_tungstenite::tungstenite::Error>),
    #[error("the peer sent an envelope from {from} to {to}, which it does not speak for")]
    Spoofed { from: String, to: String },
    #[error("the peer broke the link protocol: {what}")]
    Protocol { what: String },
    #[error("the peer kept sending on lanes it was told are busy")]
    CreditExceeded,
    #[error("a link to this peer already runs on a preferred connection")]
    DuplicateLink,
    #[error("the link to the node of {to} is down and its queue is full")]
    PeerDown { to: String },
    #[error("`{endpoint}` is not a loopback address")]
    PublicListen { endpoint: String },
}

/// The client's and the server's ranges, given which side is the client.
fn client_and_server(
    ours: (u32, u32),
    theirs: (u32, u32),
    client: Side,
) -> ((u32, u32), (u32, u32)) {
    match client {
        Side::Local => (ours, theirs),
        Side::Remote => (theirs, ours),
    }
}

/// Which side of a client link to upgrade: the one whose newest version is
/// older. A malformed client range never gets here (`client_version` gives
/// `h7/wire_handshake` for it).
fn upgrade(client: (u32, u32), server: (u32, u32)) -> &'static str {
    if client.1 < server.1 {
        "upgrade this client to the server's H7 version"
    } else {
        "upgrade the H7 server to this client's version"
    }
}

/// A version range as people read it: `2` for one version, `1-3` for more.
fn range(r: (u32, u32)) -> String {
    if r.0 == r.1 {
        r.0.to_string()
    } else {
        format!("{}-{}", r.0, r.1)
    }
}

fn version_message(ours: (u32, u32), theirs: (u32, u32), client: Option<Side>) -> String {
    match client {
        Some(side) => {
            let (client, server) = client_and_server(ours, theirs, side);
            format!(
                "this H7 client speaks protocol {} but the server speaks {}: {}",
                range(client),
                range(server),
                upgrade(client, server)
            )
        }
        None => format!(
            "no common ProtoWire version: ours {}, theirs {}",
            range(ours),
            range(theirs)
        ),
    }
}

impl From<tokio_tungstenite::tungstenite::Error> for WireError {
    fn from(e: tokio_tungstenite::tungstenite::Error) -> Self {
        WireError::Ws(Box::new(e))
    }
}

/// Bad protobuf is a bad frame; a bad field value is a bad envelope. So
/// `?` on `Envelope::decode` gives the same code as `codec::decode`.
impl From<h7_kernel::DecodeError> for WireError {
    fn from(e: h7_kernel::DecodeError) -> Self {
        match e {
            h7_kernel::DecodeError::Protobuf(p) => WireError::Decode(p),
            other => WireError::Envelope(other),
        }
    }
}

impl WireError {
    /// The stable error code (spec 10.2).
    pub fn code(&self) -> Code {
        match self {
            WireError::FrameTooLarge { .. } => codes::WIRE_FRAME_TOO_LARGE,
            WireError::BadVarint | WireError::Decode(_) => codes::WIRE_BAD_FRAME,
            WireError::Envelope(_) => codes::WIRE_BAD_ENVELOPE,
            WireError::TextFrame => codes::WIRE_TEXT_FRAME,
            WireError::Version { .. } => codes::WIRE_VERSION,
            WireError::MissingFeature { .. } => codes::WIRE_FEATURE_MISSING,
            WireError::Refused { .. } => codes::WIRE_REFUSED,
            WireError::BadProof => codes::WIRE_BAD_PROOF,
            WireError::BadKey => codes::WIRE_BAD_KEY,
            WireError::PeerKeyMismatch => codes::WIRE_PEER_KEY,
            WireError::Unexpected { .. } => codes::WIRE_HANDSHAKE,
            WireError::Timeout { .. } => codes::WIRE_TIMEOUT,
            WireError::Closed => codes::WIRE_CLOSED,
            WireError::Busy { .. } => codes::WIRE_BUSY,
            WireError::NoRoute { .. } => codes::WIRE_NO_ROUTE,
            WireError::NotAdmitted { .. } => codes::WIRE_NOT_ADMITTED,
            WireError::BadEndpoint { .. } => codes::WIRE_ENDPOINT,
            WireError::Entropy => codes::WIRE_ENTROPY,
            WireError::Io(_) => codes::WIRE_IO,
            WireError::Tls(_) => codes::WIRE_TLS,
            WireError::QuicConnect(_) | WireError::QuicConnection(_) | WireError::QuicCrypto => {
                codes::WIRE_QUIC
            }
            WireError::Ws(_) => codes::WIRE_WS,
            WireError::Spoofed { .. } => codes::WIRE_SPOOFED,
            WireError::Protocol { .. } => codes::WIRE_PROTOCOL,
            WireError::CreditExceeded => codes::WIRE_CREDIT_EXCEEDED,
            WireError::DuplicateLink => codes::WIRE_DUPLICATE_LINK,
            WireError::PeerDown { .. } => codes::WIRE_PEER_DOWN,
            WireError::PublicListen { .. } => codes::WIRE_PUBLIC_LISTEN,
        }
    }

    /// What the user or the caller should do next.
    pub fn next_step(&self) -> &'static str {
        match self {
            WireError::FrameTooLarge { .. } => "send large data as a blob or a stream of chunks",
            WireError::BadVarint | WireError::Decode(_) | WireError::Envelope(_) => {
                "the peer speaks another protocol or version; check `h7 wire dump`"
            }
            WireError::TextFrame => "update the program that connected, or tell its author",
            WireError::Version {
                ours,
                theirs,
                client: Some(client),
                ..
            } => {
                let (client, server) = client_and_server(*ours, *theirs, *client);
                upgrade(client, server)
            }
            WireError::Version { client: None, .. } => {
                "update the older side so both share a ProtoWire version"
            }
            WireError::MissingFeature { .. } => "update the side that lacks the feature",
            WireError::Refused { .. } => "read the code; the peer said why",
            WireError::BadProof | WireError::BadKey | WireError::PeerKeyMismatch => {
                "the peer is not who it claims to be; check its node key"
            }
            WireError::Unexpected { .. } => "the peer broke the handshake; update it",
            WireError::Timeout { .. } => "check that the peer is running and reachable",
            WireError::Closed => "the link reconnects by itself; nothing is lost",
            WireError::Busy { .. } => "wait retry_after, then send again",
            WireError::NoRoute { .. } => "connect to that node first",
            WireError::NotAdmitted { .. } => "grant that node access, then reconnect",
            WireError::BadEndpoint { .. } => "use scheme:address, e.g. quic:127.0.0.1:4433",
            WireError::Entropy => "the OS random source is broken; restart the machine",
            WireError::Io(_) => "check the address and that the peer is listening",
            WireError::Tls(_)
            | WireError::QuicConnect(_)
            | WireError::QuicConnection(_)
            | WireError::QuicCrypto => "check both node keys and that UDP is allowed",
            WireError::Ws(_) => "check the WebSocket URL and that the gateway is listening",
            WireError::Spoofed { .. } | WireError::Protocol { .. } | WireError::CreditExceeded => {
                "the peer is buggy or hostile; update it or revoke its key"
            }
            WireError::DuplicateLink => "nothing to do; the other connection carries the link",
            WireError::PeerDown { .. } => {
                "wait for the link to come back; the node keeps redialing"
            }
            WireError::PublicListen { .. } => {
                "listen on 127.0.0.1 or ::1 and put the gateway's TLS in front"
            }
        }
    }
}

impl miette::Diagnostic for WireError {
    fn code<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
        Some(Box::new(WireError::code(self)))
    }

    fn help<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
        Some(Box::new(self.next_step()))
    }
}
