//! Property values. A dynamic value checked against the schema's kind,
//! so one tree holds every node type the schema declares.

use std::collections::BTreeMap;

use bytes::Bytes;
use h7_kernel::Address;

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    /// Absent. Fits every kind.
    Null,
    Bool(bool),
    I64(i64),
    U64(u64),
    F64(f64),
    Str(String),
    Bytes(Bytes),
    Addr(Address),
    /// Unix milliseconds.
    Time(u64),
    List(Vec<Value>),
    Map(BTreeMap<String, Value>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ValueKind {
    Bool,
    I64,
    U64,
    F64,
    Str,
    Bytes,
    Addr,
    Time,
    List,
    Map,
    /// A schema message type: carried as its encoded bytes or as a map.
    Message,
    /// The schema's `tree.Value`: any value.
    Any,
}

impl ValueKind {
    pub fn name(self) -> &'static str {
        match self {
            ValueKind::Bool => "bool",
            ValueKind::I64 => "i64",
            ValueKind::U64 => "u64",
            ValueKind::F64 => "f64",
            ValueKind::Str => "string",
            ValueKind::Bytes => "bytes",
            ValueKind::Addr => "address",
            ValueKind::Time => "time",
            ValueKind::List => "list",
            ValueKind::Map => "map",
            ValueKind::Message => "message",
            ValueKind::Any => "any",
        }
    }
}

impl Value {
    pub fn kind_name(&self) -> &'static str {
        match self {
            Value::Null => "null",
            Value::Bool(_) => "bool",
            Value::I64(_) => "i64",
            Value::U64(_) => "u64",
            Value::F64(_) => "f64",
            Value::Str(_) => "string",
            Value::Bytes(_) => "bytes",
            Value::Addr(_) => "address",
            Value::Time(_) => "time",
            Value::List(_) => "list",
            Value::Map(_) => "map",
        }
    }

    pub fn fits(&self, kind: ValueKind) -> bool {
        matches!(
            (self, kind),
            (Value::Null, _)
                | (_, ValueKind::Any)
                | (Value::Bool(_), ValueKind::Bool)
                | (Value::I64(_), ValueKind::I64)
                | (Value::U64(_), ValueKind::U64)
                | (Value::F64(_), ValueKind::F64)
                | (Value::Str(_), ValueKind::Str)
                | (Value::Bytes(_), ValueKind::Bytes | ValueKind::Message)
                | (Value::Addr(_), ValueKind::Addr)
                | (Value::Time(_), ValueKind::Time)
                | (Value::List(_), ValueKind::List)
                | (Value::Map(_), ValueKind::Map | ValueKind::Message)
        )
    }

    pub fn is_null(&self) -> bool {
        matches!(self, Value::Null)
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::I64(v) => Some(*v),
            Value::U64(v) | Value::Time(v) => i64::try_from(*v).ok(),
            _ => None,
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::U64(v) | Value::Time(v) => Some(*v),
            Value::I64(v) => u64::try_from(*v).ok(),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Value::F64(v) => Some(*v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::Str(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_addr(&self) -> Option<&Address> {
        match self {
            Value::Addr(a) => Some(a),
            _ => None,
        }
    }
}

impl From<bool> for Value {
    fn from(v: bool) -> Self {
        Value::Bool(v)
    }
}
impl From<i64> for Value {
    fn from(v: i64) -> Self {
        Value::I64(v)
    }
}
impl From<u64> for Value {
    fn from(v: u64) -> Self {
        Value::U64(v)
    }
}
impl From<f64> for Value {
    fn from(v: f64) -> Self {
        Value::F64(v)
    }
}
impl From<&str> for Value {
    fn from(v: &str) -> Self {
        Value::Str(v.to_owned())
    }
}
impl From<String> for Value {
    fn from(v: String) -> Self {
        Value::Str(v)
    }
}
impl From<Address> for Value {
    fn from(v: Address) -> Self {
        Value::Addr(v)
    }
}
impl From<Bytes> for Value {
    fn from(v: Bytes) -> Self {
        Value::Bytes(v)
    }
}
impl From<Vec<Value>> for Value {
    fn from(v: Vec<Value>) -> Self {
        Value::List(v)
    }
}
