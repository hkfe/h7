// @generated from tests/evolution/hand/v2 by tests/evolution.rs: the prost types.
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
    /// A new message.
    #[derive(Clone, PartialEq, ::prost::Message)]
    pub struct Extra {
        #[prost(string, tag = "1")]
        pub note: ::prost::alloc::string::String,
        #[prost(uint32, repeated, tag = "2")]
        pub nums: ::prost::alloc::vec::Vec<u32>,
        #[prost(enumeration = "Mood", tag = "3")]
        pub mood: i32,
        #[prost(message, optional, tag = "4")]
        pub inner: ::core::option::Option<Inner>,
    }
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
        #[prost(message, repeated, tag = "4")]
        pub holders: ::prost::alloc::vec::Vec<Holder>,
        #[prost(message, optional, tag = "5")]
        pub extra: ::core::option::Option<Extra>,
    }
    /// v2 adds fields to this nested message.
    #[derive(Clone, PartialEq, ::prost::Message)]
    pub struct Inner {
        #[prost(string, tag = "1")]
        pub id: ::prost::alloc::string::String,
        #[prost(uint64, tag = "2")]
        pub size: u64,
        #[prost(string, optional, tag = "3")]
        pub extra: ::core::option::Option<::prost::alloc::string::String>,
        #[prost(message, repeated, tag = "4")]
        pub more: ::prost::alloc::vec::Vec<Extra>,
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
        #[prost(bool, optional, tag = "20")]
        pub o_bool: ::core::option::Option<bool>,
        #[prost(int32, optional, tag = "21")]
        pub o_i32: ::core::option::Option<i32>,
        #[prost(int64, optional, tag = "22")]
        pub o_i64: ::core::option::Option<i64>,
        #[prost(uint32, optional, tag = "23")]
        pub o_u32: ::core::option::Option<u32>,
        #[prost(uint64, optional, tag = "24")]
        pub o_u64: ::core::option::Option<u64>,
        #[prost(double, optional, tag = "25")]
        pub o_f64: ::core::option::Option<f64>,
        #[prost(string, optional, tag = "26")]
        pub o_string: ::core::option::Option<::prost::alloc::string::String>,
        #[prost(bytes = "vec", optional, tag = "27")]
        pub o_bytes: ::core::option::Option<::prost::alloc::vec::Vec<u8>>,
        #[prost(string, optional, tag = "28")]
        pub o_address: ::core::option::Option<::prost::alloc::string::String>,
        #[prost(uint64, optional, tag = "29")]
        pub o_time: ::core::option::Option<u64>,
        #[prost(enumeration = "Phase", optional, tag = "30")]
        pub o_phase: ::core::option::Option<i32>,
        #[prost(enumeration = "Mood", optional, tag = "31")]
        pub o_mood: ::core::option::Option<i32>,
        #[prost(message, optional, tag = "32")]
        pub o_inner: ::core::option::Option<Inner>,
        #[prost(message, optional, tag = "33")]
        pub o_extra: ::core::option::Option<Extra>,
        #[prost(message, optional, tag = "34")]
        pub o_blob: ::core::option::Option<super::ext::Blob>,
        #[prost(bool, repeated, tag = "35")]
        pub l_bool: ::prost::alloc::vec::Vec<bool>,
        #[prost(int32, repeated, tag = "36")]
        pub l_i32: ::prost::alloc::vec::Vec<i32>,
        #[prost(int64, repeated, tag = "37")]
        pub l_i64: ::prost::alloc::vec::Vec<i64>,
        #[prost(uint32, repeated, tag = "38")]
        pub l_u32: ::prost::alloc::vec::Vec<u32>,
        #[prost(uint64, repeated, tag = "39")]
        pub l_u64: ::prost::alloc::vec::Vec<u64>,
        #[prost(double, repeated, tag = "40")]
        pub l_f64: ::prost::alloc::vec::Vec<f64>,
        #[prost(string, repeated, tag = "41")]
        pub l_string: ::prost::alloc::vec::Vec<::prost::alloc::string::String>,
        #[prost(bytes = "vec", repeated, tag = "42")]
        pub l_bytes: ::prost::alloc::vec::Vec<::prost::alloc::vec::Vec<u8>>,
        #[prost(string, repeated, tag = "43")]
        pub l_address: ::prost::alloc::vec::Vec<::prost::alloc::string::String>,
        #[prost(uint64, repeated, tag = "44")]
        pub l_time: ::prost::alloc::vec::Vec<u64>,
        #[prost(enumeration = "Phase", repeated, tag = "45")]
        pub l_phase: ::prost::alloc::vec::Vec<i32>,
        #[prost(enumeration = "Mood", repeated, tag = "46")]
        pub l_mood: ::prost::alloc::vec::Vec<i32>,
        #[prost(message, repeated, tag = "47")]
        pub l_inner: ::prost::alloc::vec::Vec<Inner>,
        #[prost(message, repeated, tag = "48")]
        pub l_extra: ::prost::alloc::vec::Vec<Extra>,
        #[prost(message, repeated, tag = "49")]
        pub l_blob: ::prost::alloc::vec::Vec<super::ext::Blob>,
        #[prost(message, repeated, tag = "50")]
        pub l_record: ::prost::alloc::vec::Vec<Record>,
        #[prost(btree_map = "string, bool", tag = "51")]
        pub m_bool: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            bool,
        >,
        #[prost(btree_map = "string, int32", tag = "52")]
        pub m_i32: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            i32,
        >,
        #[prost(btree_map = "string, int64", tag = "53")]
        pub m_i64: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            i64,
        >,
        #[prost(btree_map = "string, uint32", tag = "54")]
        pub m_u32: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            u32,
        >,
        #[prost(btree_map = "string, uint64", tag = "55")]
        pub m_u64: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            u64,
        >,
        #[prost(btree_map = "string, double", tag = "56")]
        pub m_f64: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            f64,
        >,
        #[prost(btree_map = "string, string", tag = "57")]
        pub m_string: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            ::prost::alloc::string::String,
        >,
        #[prost(btree_map = "string, bytes", tag = "58")]
        pub m_bytes: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            ::prost::alloc::vec::Vec<u8>,
        >,
        #[prost(btree_map = "string, string", tag = "59")]
        pub m_address: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            ::prost::alloc::string::String,
        >,
        #[prost(btree_map = "string, uint64", tag = "60")]
        pub m_time: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            u64,
        >,
        #[prost(btree_map = "string, enumeration(Phase)", tag = "61")]
        pub m_phase: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            i32,
        >,
        #[prost(btree_map = "string, enumeration(Mood)", tag = "62")]
        pub m_mood: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            i32,
        >,
        #[prost(btree_map = "string, message", tag = "63")]
        pub m_inner: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            Inner,
        >,
        #[prost(btree_map = "string, message", tag = "64")]
        pub m_extra: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            Extra,
        >,
        #[prost(btree_map = "string, message", tag = "65")]
        pub m_blob: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            super::ext::Blob,
        >,
        #[prost(btree_map = "string, message", tag = "66")]
        pub m_record: ::prost::alloc::collections::BTreeMap<
            ::prost::alloc::string::String,
            Record,
        >,
        #[prost(string, optional, tag = "536870911")]
        pub o_far: ::core::option::Option<::prost::alloc::string::String>,
    }
    /// v2 makes each field optional (`T` to `T?`), the one type change the lock allows.
    #[derive(Clone, PartialEq, Eq, Hash, ::prost::Message)]
    pub struct Widen {
        #[prost(uint32, optional, tag = "1")]
        pub count: ::core::option::Option<u32>,
        #[prost(string, optional, tag = "2")]
        pub text: ::core::option::Option<::prost::alloc::string::String>,
        #[prost(enumeration = "Phase", optional, tag = "3")]
        pub phase: ::core::option::Option<i32>,
    }
    /// A new enum.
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
    pub enum Mood {
        Unspecified = 0,
        Calm = 1,
        Wild = 2,
    }
    impl Mood {
        /// String value of the enum field names used in the ProtoBuf definition.
        ///
        /// The values are not transformed in any way and thus are considered stable
        /// (if the ProtoBuf definition does not change) and safe for programmatic use.
        pub fn as_str_name(&self) -> &'static str {
            match self {
                Self::Unspecified => "MOOD_UNSPECIFIED",
                Self::Calm => "MOOD_CALM",
                Self::Wild => "MOOD_WILD",
            }
        }
        /// Creates an enum from field names used in the ProtoBuf definition.
        pub fn from_str_name(value: &str) -> ::core::option::Option<Self> {
            match value {
                "MOOD_UNSPECIFIED" => Some(Self::Unspecified),
                "MOOD_CALM" => Some(Self::Calm),
                "MOOD_WILD" => Some(Self::Wild),
                _ => None,
            }
        }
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
        Paused = 5,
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
                Self::Paused => "PHASE_PAUSED",
            }
        }
        /// Creates an enum from field names used in the ProtoBuf definition.
        pub fn from_str_name(value: &str) -> ::core::option::Option<Self> {
            match value {
                "PHASE_UNSPECIFIED" => Some(Self::Unspecified),
                "PHASE_IDLE" => Some(Self::Idle),
                "PHASE_RUNNING" => Some(Self::Running),
                "PHASE_DONE" => Some(Self::Done),
                "PHASE_PAUSED" => Some(Self::Paused),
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
