// @generated from tests/evolution/hand/v1 by tests/evolution.rs: the prost types.
// Rewrite with H7_BLESS=1 cargo test -p h7-services-gen --test evolution generated.
pub mod common {
    /// The error every call, stream and remote can answer with (spec 10.2).
    #[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
    pub struct ServiceError {
        /// "h7/<name>".
        #[prost(string, tag = "1")]
        pub code: ::prost::alloc::string::String,
        #[prost(string, tag = "2")]
        pub message: ::prost::alloc::string::String,
        /// The next step for the person.
        #[prost(string, tag = "3")]
        pub next: ::prost::alloc::string::String,
        /// What went wrong underneath, if known.
        #[prost(string, tag = "4")]
        pub cause: ::prost::alloc::string::String,
        /// The error's details message, encoded.
        #[prost(bytes = "vec", tag = "5")]
        pub details: ::prost::alloc::vec::Vec<u8>,
    }
    /// How service traffic rides the frozen envelope (h7.protowire.v1.Envelope.payload).
    /// The envelope's `to` names the service actor, so a payload names only the
    /// method, event or remote. KIND_CALL and KIND_STREAM_OPEN carry a Call;
    /// KIND_REPLY carries a Reply (cause = the call's id); KIND_STREAM_CHUNK carries
    /// a Reply with ok set; KIND_STREAM_CLOSE carries a StreamClose; KIND_EVENT
    /// carries an Event.
    #[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
    pub struct Call {
        /// The encoded <Call>Request or <Remote>Remote.
        #[prost(bytes = "vec", tag = "2")]
        pub args: ::prost::alloc::vec::Vec<u8>,
        #[prost(oneof = "call::Target", tags = "1, 3")]
        pub target: ::core::option::Option<call::Target>,
    }
    /// Nested message and enum types in `Call`.
    pub mod call {
        #[derive(Clone, PartialEq, Eq, Hash, ::prost::Oneof)]
        pub enum Target {
            /// A call's schema name, for example "get".
            #[prost(string, tag = "1")]
            Method(::prost::alloc::string::String),
            /// A RemoteFunction's schema name, for example "measure".
            #[prost(string, tag = "3")]
            Remote(::prost::alloc::string::String),
        }
    }
    #[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
    pub struct Reply {
        #[prost(oneof = "reply::Result", tags = "1, 2")]
        pub result: ::core::option::Option<reply::Result>,
    }
    /// Nested message and enum types in `Reply`.
    pub mod reply {
        #[derive(Clone, PartialEq, Eq, Hash, ::prost::Oneof)]
        pub enum Result {
            /// The encoded <Call>Reply or <Remote>RemoteReply.
            #[prost(bytes, tag = "1")]
            Ok(::prost::alloc::vec::Vec<u8>),
            /// The call failed.
            #[prost(message, tag = "2")]
            Error(super::ServiceError),
        }
    }
    #[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
    pub struct StreamClose {
        /// Unset when the stream ended cleanly.
        #[prost(message, optional, tag = "1")]
        pub error: ::core::option::Option<ServiceError>,
    }
    #[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
    pub struct Event {
        /// The encoded <Event>Event or <Remote>Remote.
        #[prost(bytes = "vec", tag = "2")]
        pub body: ::prost::alloc::vec::Vec<u8>,
        #[prost(oneof = "event::Name", tags = "1, 3")]
        pub name: ::core::option::Option<event::Name>,
    }
    /// Nested message and enum types in `Event`.
    pub mod event {
        #[derive(Clone, PartialEq, Eq, Hash, ::prost::Oneof)]
        pub enum Name {
            /// A service event's schema name, for example "renamed".
            #[prost(string, tag = "1")]
            Event(::prost::alloc::string::String),
            /// A one-way remote's schema name (RemoteEvent or Unreliable), for example "typing".
            #[prost(string, tag = "3")]
            Remote(::prost::alloc::string::String),
        }
    }
}
pub mod evo {
    /// Records nested in a message, a list and a map, so unknown fields sit below the top.
    #[derive(Clone, PartialEq, ::prost::Message)]
    pub struct Holder {
        #[prost(message, optional, tag = "1")]
        pub record: ::core::option::Option<Record>,
        #[prost(message, repeated, tag = "2")]
        pub records: ::prost::alloc::vec::Vec<Record>,
        #[prost(btree_map = "string, message", tag = "3")]
        pub named: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            Record,
        >,
    }
    /// v2 adds fields to this nested message.
    #[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
    pub struct Inner {
        #[prost(string, tag = "1")]
        pub id: ::prost::alloc::string::String,
        #[prost(uint64, tag = "2")]
        pub size: u64,
    }
    /// v2 removes fields 6 to 10 and adds an optional field, list and map of every shape.
    #[derive(Clone, PartialEq, ::prost::Message)]
    pub struct Record {
        #[prost(string, tag = "1")]
        pub id: ::prost::alloc::string::String,
        #[prost(bool, tag = "2")]
        pub flag: bool,
        #[prost(enumeration = "Phase", tag = "3")]
        pub phase: i32,
        #[prost(message, optional, tag = "4")]
        pub inner: ::core::option::Option<Inner>,
        #[prost(int32, tag = "5")]
        pub small: i32,
        #[prost(string, tag = "6")]
        pub dropped_str: ::prost::alloc::string::String,
        #[prost(int64, repeated, tag = "7")]
        pub dropped_list: ::prost::alloc::vec::Vec<i64>,
        #[prost(btree_map = "string, message", tag = "8")]
        pub dropped_map: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            Inner,
        >,
        #[prost(message, optional, tag = "9")]
        pub dropped_msg: ::core::option::Option<Inner>,
        #[prost(double, optional, tag = "10")]
        pub dropped_opt: ::core::option::Option<f64>,
        #[prost(string, repeated, tag = "11")]
        pub tags: ::prost::alloc::vec::Vec<::prost::alloc::string::String>,
        #[prost(enumeration = "Phase", repeated, tag = "12")]
        pub phases: ::prost::alloc::vec::Vec<i32>,
        #[prost(btree_map = "string, string", tag = "13")]
        pub labels: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            ::prost::alloc::string::String,
        >,
        #[prost(btree_map = "string, enumeration(Phase)", tag = "14")]
        pub by_phase: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            i32,
        >,
        #[prost(double, tag = "15")]
        pub ratio: f64,
        #[prost(uint64, tag = "16")]
        pub total: u64,
    }
    /// v2 makes each field optional (`T` to `T?`), the one type change the lock allows.
    #[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
    pub struct Widen {
        #[prost(uint32, tag = "1")]
        pub count: u32,
        #[prost(string, tag = "2")]
        pub text: ::prost::alloc::string::String,
        #[prost(enumeration = "Phase", tag = "3")]
        pub phase: i32,
    }
    /// v2 removes `gone` and adds `paused`.
    #[derive(
        Clone,
        Copy,
        Debug,
        PartialEq,
        Eq,
        Hash,
        PartialOrd,
        Ord,
        ::prost::Enumeration
    )]
    #[repr(i32)]
    pub enum Phase {
        Unspecified = 0,
        Idle = 1,
        Running = 2,
        Done = 3,
        Gone = 4,
    }
    impl Phase {
        /// String value of the enum field names used in the ProtoBuf definition.
        ///
        /// The values are not transformed in any way and thus are considered stable
        /// (if the ProtoBuf definition does not change) and safe for programmatic use.
        pub fn as_str_name(&self) -> &'static str {
            match self {
                Self::Unspecified => "PHASE_UNSPECIFIED",
                Self::Idle => "PHASE_IDLE",
                Self::Running => "PHASE_RUNNING",
                Self::Done => "PHASE_DONE",
                Self::Gone => "PHASE_GONE",
            }
        }
        /// Creates an enum from field names used in the ProtoBuf definition.
        pub fn from_str_name(value: &str) -> ::core::option::Option<Self> {
            match value {
                "PHASE_UNSPECIFIED" => Some(Self::Unspecified),
                "PHASE_IDLE" => Some(Self::Idle),
                "PHASE_RUNNING" => Some(Self::Running),
                "PHASE_DONE" => Some(Self::Done),
                "PHASE_GONE" => Some(Self::Gone),
                _ => None,
            }
        }
    }
}
pub mod ext {
    /// Some stored bytes, by hash.
    #[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
    pub struct Blob {
        #[prost(bytes = "vec", tag = "1")]
        pub hash: ::prost::alloc::vec::Vec<u8>,
        #[prost(uint64, tag = "2")]
        pub size: u64,
    }
}
