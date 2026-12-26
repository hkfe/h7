#[allow(dead_code, unused_imports, clippy::all)]
pub mod rt {
    //! What the generated code needs at run time.
    use std::future::Future;
    use std::pin::Pin;
    use std::task::{Context, Poll};
    /// A boxed call future.
    pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
    /// A boxed reply stream; it ends when the call is done.
    pub type BoxStream<'a, T> = Pin<Box<dyn futures_core::Stream<Item = T> + Send + 'a>>;
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Workspace {
        None,
        Read,
        Write,
    }
    /// Isolation levels (spec 8): I0 trusted .. I4 remote container or VM.
    #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
    pub enum Isolation {
        I0,
        I1,
        I2,
        I3,
        I4,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Visibility {
        Replicated,
        ServerOnly,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum RemoteKind {
        Event,
        Function,
        Unreliable,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Direction {
        ClientToServer,
        ServerToClient,
        Both,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Coalesce {
        Latest,
        Drop,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub enum Per {
        Second,
        Minute,
    }
    /// At most `count` per `per`, per session.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Rate {
        pub count: u32,
        pub per: Per,
    }
    /// The grant facts one call or remote needs (spec 8). The Warden checks them before dispatch;
    /// expiry and owner it checks on every envelope. A caller whose isolation level is above
    /// `isolation` is refused.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct Requires {
        pub tool: &'static str,
        pub workspace: Workspace,
        pub tokens: bool,
        pub wall_clock: bool,
        pub spawns: bool,
        pub isolation: Isolation,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct MethodInfo {
        pub service: &'static str,
        pub method: &'static str,
        pub requires: Requires,
        pub errors: &'static [&'static str],
        pub stream: bool,
        /// Its args go straight to the vault: never logged, audited without the payload.
        pub vault: bool,
        pub request: &'static str,
        pub reply: &'static str,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct EventInfo {
        pub service: &'static str,
        pub event: &'static str,
        pub visibility: Visibility,
        pub log: bool,
        /// `LogEntry.kind` when it is logged: `"<key>.<event>"`.
        pub log_kind: Option<&'static str>,
        pub message: &'static str,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct RemoteInfo {
        pub service: &'static str,
        pub remote: &'static str,
        pub kind: RemoteKind,
        pub direction: Direction,
        pub requires: Requires,
        pub rate: Rate,
        pub coalesce: Option<Coalesce>,
        pub args: &'static str,
        pub reply: Option<&'static str>,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct NodeInfo {
        pub service: &'static str,
        pub node: &'static str,
        pub path: &'static str,
        pub visibility: Visibility,
        pub children: &'static [&'static str],
        pub message: &'static str,
        /// The replicated-only message clients receive.
        pub view: Option<&'static str>,
    }
    /// A client action that keys bind to. Keys stay local to each client;
    /// the ids are shared.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ActionInfo {
        /// `<key>.<name>`.
        pub id: &'static str,
        pub service: &'static str,
        /// What clients show for it, in the server's words.
        pub label: &'static str,
        pub doc: &'static str,
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct ErrorInfo {
        pub code: &'static str,
        pub message: &'static str,
        pub next: &'static str,
        /// The declaring service's key; None for built-in and shared errors.
        pub service: Option<&'static str>,
    }
    /// A failed call as it travels (spec 10.2): code, message, next step, cause, details.
    /// It shows as its message (and cause); miette shows its code and next step.
    #[derive(Debug, Clone, PartialEq, Eq)]
    pub struct ServiceError {
        pub code: String,
        pub message: String,
        pub next: String,
        pub cause: String,
        pub details: Vec<u8>,
    }
    impl ServiceError {
        pub fn new(
            code: &str,
            message: impl Into<String>,
            next: impl Into<String>,
        ) -> Self {
            Self {
                code: code.to_string(),
                message: message.into(),
                next: next.into(),
                cause: String::new(),
                details: Vec::new(),
            }
        }
        /// `h7/bad_request`: the payload does not decode as the method's request.
        pub fn bad_request(why: impl std::fmt::Display) -> Self {
            Self::new(
                "h7/bad_request",
                format!("the call's arguments do not decode: {why}"),
                "check the call's arguments against the service docs",
            )
        }
        /// `h7/unknown_method`.
        pub fn unknown_method(service: &str, method: &str) -> Self {
            Self::new(
                "h7/unknown_method",
                format!(
                    "the service has no such method: {service} has no method {method}"
                ),
                "update the client, or check the method name",
            )
        }
        /// `h7/unknown_method`, for a remote name.
        pub fn unknown_remote(service: &str, remote: &str) -> Self {
            Self::new(
                "h7/unknown_method",
                format!(
                    "the service has no such method: {service} has no remote {remote}"
                ),
                "update the client, or check the remote name",
            )
        }
        pub fn with_cause(mut self, cause: impl Into<String>) -> Self {
            self.cause = cause.into();
            self
        }
    }
    impl std::fmt::Display for ServiceError {
        fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str(&self.message)?;
            if !self.cause.is_empty() {
                write!(f, ": {}", self.cause)?;
            }
            Ok(())
        }
    }
    impl std::error::Error for ServiceError {}
    impl miette::Diagnostic for ServiceError {
        fn code<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
            Some(Box::new(&self.code))
        }
        fn help<'a>(&'a self) -> Option<Box<dyn std::fmt::Display + 'a>> {
            if self.next.is_empty() { None } else { Some(Box::new(&self.next)) }
        }
    }
    impl From<ServiceError> for super::pb::common::ServiceError {
        fn from(e: ServiceError) -> Self {
            Self {
                code: e.code,
                message: e.message,
                next: e.next,
                cause: e.cause,
                details: e.details,
            }
        }
    }
    impl From<super::pb::common::ServiceError> for ServiceError {
        fn from(e: super::pb::common::ServiceError) -> Self {
            Self {
                code: e.code,
                message: e.message,
                next: e.next,
                cause: e.cause,
                details: e.details,
            }
        }
    }
    /// What `dispatch` and `dispatch_remote` give back: one encoded reply, a
    /// stream of them, or nothing to send back (a one-way remote).
    pub enum Dispatched<'a> {
        Unary(BoxFuture<'a, Result<Vec<u8>, ServiceError>>),
        Stream(BoxStream<'a, Result<Vec<u8>, ServiceError>>),
        OneWay(BoxFuture<'a, ()>),
    }
    /// The `KIND_REPLY` payload for one result; with `Ok` it is also a `KIND_STREAM_CHUNK` payload.
    pub fn reply(result: Result<Vec<u8>, ServiceError>) -> super::pb::common::Reply {
        let result = match result {
            Ok(bytes) => super::pb::common::reply::Result::Ok(bytes),
            Err(e) => super::pb::common::reply::Result::Error(e.into()),
        };
        super::pb::common::Reply {
            result: Some(result),
        }
    }
    /// The `KIND_STREAM_CLOSE` payload: `None` when the stream ended cleanly.
    pub fn stream_close(error: Option<ServiceError>) -> super::pb::common::StreamClose {
        super::pb::common::StreamClose {
            error: error.map(Into::into),
        }
    }
    /// Encodes each reply of a typed stream.
    pub fn encode_stream<'a, T, E>(
        inner: BoxStream<'a, Result<T, E>>,
    ) -> BoxStream<'a, Result<Vec<u8>, ServiceError>>
    where
        T: prost::Message + 'a,
        E: Into<ServiceError> + 'a,
    {
        Box::pin(EncodeStream { inner })
    }
    struct EncodeStream<'a, T, E> {
        inner: BoxStream<'a, Result<T, E>>,
    }
    impl<T: prost::Message, E: Into<ServiceError>> futures_core::Stream
    for EncodeStream<'_, T, E> {
        type Item = Result<Vec<u8>, ServiceError>;
        fn poll_next(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<Option<Self::Item>> {
            self.inner
                .as_mut()
                .poll_next(cx)
                .map(|item| {
                    item.map(|r| r.map(|m| m.encode_to_vec()).map_err(Into::into))
                })
        }
    }
}
#[allow(dead_code, unused_imports, clippy::all)]
pub mod registry {
    //! The only permission list (spec 9.1): what each call and remote needs,
    //! and every event, node, action, capability, error and secret field.
    use super::rt::*;
    pub static SAMPLE_GET: MethodInfo = MethodInfo {
        service: "sample",
        method: "get",
        requires: Requires {
            tool: "sample:get",
            workspace: Workspace::None,
            tokens: false,
            wall_clock: false,
            spawns: false,
            isolation: Isolation::I4,
        },
        errors: &["h7/sample_missing"],
        stream: false,
        vault: false,
        request: "h7.svc.sample.GetRequest",
        reply: "h7.svc.sample.GetReply",
    };
    pub static SAMPLE_RENAME: MethodInfo = MethodInfo {
        service: "sample",
        method: "rename",
        requires: Requires {
            tool: "sample:write",
            workspace: Workspace::Write,
            tokens: false,
            wall_clock: false,
            spawns: false,
            isolation: Isolation::I4,
        },
        errors: &["h7/sample_missing", "h7/conflict"],
        stream: false,
        vault: false,
        request: "h7.svc.sample.RenameRequest",
        reply: "h7.svc.sample.RenameReply",
    };
    pub static SAMPLE_SET_KEY: MethodInfo = MethodInfo {
        service: "sample",
        method: "set_key",
        requires: Requires {
            tool: "sample:secrets",
            workspace: Workspace::Read,
            tokens: false,
            wall_clock: false,
            spawns: false,
            isolation: Isolation::I1,
        },
        errors: &[],
        stream: false,
        vault: true,
        request: "h7.svc.sample.SetKeyRequest",
        reply: "h7.svc.sample.SetKeyReply",
    };
    pub static SAMPLE_WATCH: MethodInfo = MethodInfo {
        service: "sample",
        method: "watch",
        requires: Requires {
            tool: "sample:watch",
            workspace: Workspace::None,
            tokens: true,
            wall_clock: true,
            spawns: true,
            isolation: Isolation::I4,
        },
        errors: &[],
        stream: true,
        vault: false,
        request: "h7.svc.sample.WatchRequest",
        reply: "h7.svc.sample.WatchReply",
    };
    pub static SAMPLE_EVENT_KEY_ROTATED: EventInfo = EventInfo {
        service: "sample",
        event: "key_rotated",
        visibility: Visibility::ServerOnly,
        log: false,
        log_kind: None,
        message: "h7.svc.sample.KeyRotatedEvent",
    };
    pub static SAMPLE_EVENT_RENAMED: EventInfo = EventInfo {
        service: "sample",
        event: "renamed",
        visibility: Visibility::Replicated,
        log: true,
        log_kind: Some("sample.renamed"),
        message: "h7.svc.sample.RenamedEvent",
    };
    pub static SAMPLE_REMOTE_FLASH: RemoteInfo = RemoteInfo {
        service: "sample",
        remote: "flash",
        kind: RemoteKind::Event,
        direction: Direction::ServerToClient,
        requires: Requires {
            tool: "sample:flash",
            workspace: Workspace::None,
            tokens: false,
            wall_clock: false,
            spawns: false,
            isolation: Isolation::I4,
        },
        rate: Rate { count: 5, per: Per::Second },
        coalesce: None,
        args: "h7.svc.sample.FlashRemote",
        reply: None,
    };
    pub static SAMPLE_REMOTE_MEASURE: RemoteInfo = RemoteInfo {
        service: "sample",
        remote: "measure",
        kind: RemoteKind::Function,
        direction: Direction::ClientToServer,
        requires: Requires {
            tool: "sample:measure",
            workspace: Workspace::None,
            tokens: false,
            wall_clock: false,
            spawns: false,
            isolation: Isolation::I4,
        },
        rate: Rate {
            count: 100,
            per: Per::Minute,
        },
        coalesce: None,
        args: "h7.svc.sample.MeasureRemote",
        reply: Some("h7.svc.sample.MeasureRemoteReply"),
    };
    pub static SAMPLE_REMOTE_PING: RemoteInfo = RemoteInfo {
        service: "sample",
        remote: "ping",
        kind: RemoteKind::Event,
        direction: Direction::Both,
        requires: Requires {
            tool: "sample:ping",
            workspace: Workspace::None,
            tokens: false,
            wall_clock: false,
            spawns: false,
            isolation: Isolation::I4,
        },
        rate: Rate {
            count: 60,
            per: Per::Minute,
        },
        coalesce: None,
        args: "h7.svc.sample.PingRemote",
        reply: None,
    };
    pub static SAMPLE_REMOTE_TYPING: RemoteInfo = RemoteInfo {
        service: "sample",
        remote: "typing",
        kind: RemoteKind::Unreliable,
        direction: Direction::ClientToServer,
        requires: Requires {
            tool: "sample:typing",
            workspace: Workspace::None,
            tokens: false,
            wall_clock: false,
            spawns: false,
            isolation: Isolation::I4,
        },
        rate: Rate {
            count: 20,
            per: Per::Second,
        },
        coalesce: Some(Coalesce::Latest),
        args: "h7.svc.sample.TypingRemote",
        reply: None,
    };
    pub static SAMPLE_NODE_BOARD: NodeInfo = NodeInfo {
        service: "sample",
        node: "Board",
        path: "sample/{id}",
        visibility: Visibility::Replicated,
        children: &["Card"],
        message: "h7.svc.sample.BoardNode",
        view: Some("h7.svc.sample.BoardView"),
    };
    pub static SAMPLE_NODE_CARD: NodeInfo = NodeInfo {
        service: "sample",
        node: "Card",
        path: "sample/{board}/card/{id}",
        visibility: Visibility::Replicated,
        children: &[],
        message: "h7.svc.sample.CardNode",
        view: Some("h7.svc.sample.CardView"),
    };
    pub static SAMPLE_NODE_VAULT: NodeInfo = NodeInfo {
        service: "sample",
        node: "Vault",
        path: "sample/vault",
        visibility: Visibility::ServerOnly,
        children: &[],
        message: "h7.svc.sample.VaultNode",
        view: None,
    };
    pub static METHODS: &[&MethodInfo] = &[
        &SAMPLE_GET,
        &SAMPLE_RENAME,
        &SAMPLE_SET_KEY,
        &SAMPLE_WATCH,
    ];
    pub static EVENTS: &[&EventInfo] = &[
        &SAMPLE_EVENT_KEY_ROTATED,
        &SAMPLE_EVENT_RENAMED,
    ];
    pub static REMOTES: &[&RemoteInfo] = &[
        &SAMPLE_REMOTE_FLASH,
        &SAMPLE_REMOTE_MEASURE,
        &SAMPLE_REMOTE_PING,
        &SAMPLE_REMOTE_TYPING,
    ];
    pub static NODES: &[&NodeInfo] = &[
        &SAMPLE_NODE_BOARD,
        &SAMPLE_NODE_CARD,
        &SAMPLE_NODE_VAULT,
    ];
    /// Every client action, by id.
    pub static ACTIONS: &[ActionInfo] = &[];
    /// The feature capabilities this schema gives, one `<key>.v<major>` per
    /// service, sorted. The client acceptor appends them to `Welcome.features`.
    pub static CAPABILITIES: &[&str] = &["other.v1", "sample.v1"];
    /// Every error: built in and declared, by code.
    pub static ERRORS: &[ErrorInfo] = &[
        ErrorInfo {
            code: "h7/bad_argument",
            message: "a Luau argument has the wrong type",
            next: "check the argument against the service's .d.luau types",
            service: None,
        },
        ErrorInfo {
            code: "h7/bad_request",
            message: "the call's arguments do not decode",
            next: "check the call's arguments against the service docs",
            service: None,
        },
        ErrorInfo {
            code: "h7/busy",
            message: "the actor is busy",
            next: "it retries by itself after the wait it was given",
            service: None,
        },
        ErrorInfo {
            code: "h7/conflict",
            message: "it changed while you edited it",
            next: "reload it and try again",
            service: None,
        },
        ErrorInfo {
            code: "h7/denied",
            message: "the grant does not allow this call",
            next: "ask for a grant with the facts the docs list for it",
            service: None,
        },
        ErrorInfo {
            code: "h7/internal",
            message: "the server failed",
            next: "see /log; the failure also shows as a coded notice",
            service: None,
        },
        ErrorInfo {
            code: "h7/sample_missing",
            message: "no item {id}",
            next: "list items with Sample:Watch",
            service: Some("sample"),
        },
        ErrorInfo {
            code: "h7/unknown_method",
            message: "the service has no such method",
            next: "update the client, or check the method name",
            service: None,
        },
    ];
    /// Fields that hold a secret, as (message, field): logs and the replicator redact them.
    pub static SECRET_FIELDS: &[(&str, &str)] = &[
        ("h7.svc.sample.SetKeyRequest", "key"),
    ];
    /// The call `service.method`, if the schema has it.
    pub fn method(service: &str, method: &str) -> Option<&'static MethodInfo> {
        METHODS.iter().copied().find(|m| m.service == service && m.method == method)
    }
    /// The event `service.event`, if the schema has it.
    pub fn event(service: &str, event: &str) -> Option<&'static EventInfo> {
        EVENTS.iter().copied().find(|e| e.service == service && e.event == event)
    }
    /// The remote `service.remote`, if the schema has it.
    pub fn remote(service: &str, remote: &str) -> Option<&'static RemoteInfo> {
        REMOTES.iter().copied().find(|r| r.service == service && r.remote == remote)
    }
    /// The action with this id (`<key>.<name>`), if the schema has it.
    pub fn action(id: &str) -> Option<&'static ActionInfo> {
        ACTIONS.iter().find(|a| a.id == id)
    }
    /// The error with this code, built in or declared.
    pub fn error(code: &str) -> Option<&'static ErrorInfo> {
        ERRORS.iter().find(|e| e.code == code)
    }
    /// The logged event a `LogEntry.kind` names, if any.
    pub fn event_by_log_kind(kind: &str) -> Option<&'static EventInfo> {
        EVENTS.iter().copied().find(|e| e.log_kind == Some(kind))
    }
}
#[allow(dead_code, unused_imports, clippy::all)]
pub mod errors {
    //! Each service's typed errors (spec 10.2), declared in the schema.
    use super::{pb, rt};
    /// What Sample's calls fail with.
    #[derive(Debug, Clone, PartialEq, thiserror::Error, miette::Diagnostic)]
    pub enum SampleError {
        /// Someone else changed it first.
        #[error("it changed while you edited it")]
        #[diagnostic(code("h7/conflict"), help("reload it and try again"))]
        Conflict,
        /// The item does not exist.
        #[error("no item {id}")]
        #[diagnostic(code("h7/sample_missing"), help("list items with Sample:Watch"))]
        SampleMissing { id: String },
        /// Any other failure, already coded: bad request, denied, busy, internal.
        #[error(transparent)]
        #[diagnostic(transparent)]
        Other(rt::ServiceError),
    }
    impl SampleError {
        /// Its code.
        pub fn code(&self) -> &str {
            match self {
                Self::Conflict => "h7/conflict",
                Self::SampleMissing { .. } => "h7/sample_missing",
                Self::Other(e) => &e.code,
            }
        }
        /// The same error with a cause (spec 10.2): what went wrong underneath.
        pub fn with_cause(self, cause: impl Into<String>) -> Self {
            Self::Other(rt::ServiceError::from(self).with_cause(cause))
        }
    }
    impl From<SampleError> for rt::ServiceError {
        fn from(e: SampleError) -> Self {
            match e {
                SampleError::Conflict => {
                    rt::ServiceError::new(
                        "h7/conflict",
                        "it changed while you edited it",
                        "reload it and try again",
                    )
                }
                SampleError::SampleMissing { id } => {
                    let message = format!("no item {id}");
                    let details = prost::Message::encode_to_vec(
                        &pb::sample::SampleMissingDetails {
                            id,
                        },
                    );
                    rt::ServiceError {
                        details,
                        ..rt::ServiceError::new(
                            "h7/sample_missing",
                            message,
                            "list items with Sample:Watch",
                        )
                    }
                }
                SampleError::Other(e) => e,
            }
        }
    }
}
