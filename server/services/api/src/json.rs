//! Canonical JSON for schema payloads (spec 5). Plan 1A's canonical JSON
//! leaves `payload` to the schema generator; Plan 3's `json::dump_with`
//! renders it with this. Rules, Plan 1A's plus the schema's: no spaces;
//! every field in field-number order, keyed by its schema name; 64-bit
//! integers as decimal strings; bytes as lowercase hex; enums by schema value
//! name (a number the enum does not know prints as that number); an unset
//! optional, message or oneof field is null; maps sorted by key; non-finite
//! floats as "NaN", "Infinity" or "-Infinity". Unknown fields in the bytes
//! are left out. A field the caller names secret prints as `"[secret]"`
//! when it is set ([`Json::redacted`]).

use std::collections::HashMap;
use std::fmt::Write as _;

use heck::ToShoutySnakeCase;
use prost_reflect::{
    DescriptorPool, DynamicMessage, FieldDescriptor, Kind, MapKey, MessageDescriptor,
    ReflectMessage, Value,
};

/// Which fields print as `"[secret]"`: given a message's full name and a
/// field's name, true to hide its value.
pub type Secret<'a> = &'a dyn Fn(&str, &str) -> bool;

/// What a set secret field prints as.
pub const SECRET: &str = "[secret]";

/// Why a payload has no canonical JSON.
#[derive(Debug, thiserror::Error, miette::Diagnostic)]
pub enum JsonError {
    /// The encoded FileDescriptorSet is not valid.
    #[error("the descriptor set does not decode: {0}")]
    #[diagnostic(help("regenerate services.rs; DESCRIPTORS comes from h7-services-gen"))]
    Descriptors(String),
    /// No message in the descriptor set has that full name.
    #[error("no schema message is named {0}")]
    #[diagnostic(help(
        "use a full name such as h7.svc.files.ReadRequest; registry::METHODS lists them"
    ))]
    UnknownMessage(String),
    /// The bytes are not an encoding of the named message.
    #[error("{name} does not decode: {why}")]
    #[diagnostic(help("check that the payload is the message its envelope names"))]
    Decode {
        /// The message's full name.
        name: String,
        /// What the decoder said.
        why: String,
    },
}

impl h7_errors::Coded for JsonError {
    fn code(&self) -> h7_errors::Code {
        use h7_errors::codes as c;
        match self {
            JsonError::Descriptors(_) => c::CODEC_DESCRIPTORS,
            JsonError::UnknownMessage(_) => c::CODEC_UNKNOWN_MESSAGE,
            JsonError::Decode { .. } => c::CODEC_BAD_PAYLOAD,
        }
    }
}

/// Renders schema messages as canonical JSON.
pub struct Json {
    pool: DescriptorPool,
    /// Each node type's `<Type>Node` message, by type name: what a
    /// state-tree property holds.
    nodes: HashMap<String, MessageDescriptor>,
}

impl Json {
    /// Over any encoded FileDescriptorSet, for example a generated `pb::DESCRIPTORS`.
    pub fn new(descriptors: &[u8]) -> Result<Self, JsonError> {
        let pool = DescriptorPool::decode(descriptors)
            .map_err(|e| JsonError::Descriptors(e.to_string()))?;
        let mut nodes = HashMap::new();
        for m in pool.all_messages() {
            if let Some(ty) = m.name().strip_suffix("Node") {
                nodes.entry(ty.to_string()).or_insert(m);
            }
        }
        Ok(Self { pool, nodes })
    }

    /// Over this crate's schema.
    pub fn services() -> Result<Self, JsonError> {
        Self::new(crate::pb::DESCRIPTORS)
    }

    /// The canonical JSON of `bytes` decoded as the message `full_name` (`h7.svc.<key>.<Name>`).
    pub fn message(&self, full_name: &str, bytes: &[u8]) -> Result<String, JsonError> {
        self.redacted(full_name, bytes, &|_, _| false)
    }

    /// [`Json::message`], with every set field that `secret` names, at any
    /// depth, printed as `"[secret]"`.
    pub fn redacted(
        &self,
        full_name: &str,
        bytes: &[u8],
        secret: Secret<'_>,
    ) -> Result<String, JsonError> {
        let desc = self
            .pool
            .get_message_by_name(full_name)
            .ok_or_else(|| JsonError::UnknownMessage(full_name.to_string()))?;
        let msg = DynamicMessage::decode(desc, bytes).map_err(|e| JsonError::Decode {
            name: full_name.to_string(),
            why: e.to_string(),
        })?;
        let mut out = String::new();
        write_message(&mut out, &msg, secret);
        Ok(out)
    }

    /// The full name of the message property `n` of node type `node_type`
    /// holds (each item's, for a list), from the `<Type>Node` message the
    /// schema declares it in; `None` for a property that holds no message.
    pub fn prop_message(&self, node_type: &str, n: u32) -> Option<String> {
        match self.nodes.get(node_type)?.get_field(n)?.kind() {
            Kind::Message(m) => Some(m.full_name().to_string()),
            _ => None,
        }
    }

    /// An enum property's value by its schema name (`running`); `None`
    /// when the property is no enum or the enum has no such number.
    pub fn prop_enum(&self, node_type: &str, n: u32, number: i32) -> Option<String> {
        match self.nodes.get(node_type)?.get_field(n)?.kind() {
            Kind::Enum(e) => e
                .get_value(number)
                .map(|v| schema_value_name(e.name(), v.name())),
            _ => None,
        }
    }
}

fn write_message(o: &mut String, m: &DynamicMessage, secret: Secret<'_>) {
    let desc = m.descriptor();
    let mut fields: Vec<FieldDescriptor> = desc.fields().collect();
    fields.sort_by_key(FieldDescriptor::number);
    o.push('{');
    for (i, f) in fields.iter().enumerate() {
        if i > 0 {
            o.push(',');
        }
        write_str(o, f.name());
        o.push(':');
        if f.supports_presence() && !m.has_field(f) {
            o.push_str("null");
        } else if m.has_field(f) && secret(desc.full_name(), f.name()) {
            write_str(o, SECRET);
        } else {
            write_value(o, f, &m.get_field(f), secret);
        }
    }
    o.push('}');
}

fn write_value(o: &mut String, f: &FieldDescriptor, v: &Value, secret: Secret<'_>) {
    match v {
        Value::List(xs) => {
            let kind = f.kind();
            o.push('[');
            for (i, x) in xs.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                write_single(o, &kind, x, secret);
            }
            o.push(']');
        }
        Value::Map(map) => {
            let value_kind = match f.kind() {
                Kind::Message(entry) => entry.map_entry_value_field().kind(),
                other => other,
            };
            let mut entries: Vec<(String, &Value)> =
                map.iter().map(|(k, x)| (key_text(k), x)).collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            o.push('{');
            for (i, (k, x)) in entries.iter().enumerate() {
                if i > 0 {
                    o.push(',');
                }
                write_str(o, k);
                o.push(':');
                write_single(o, &value_kind, x, secret);
            }
            o.push('}');
        }
        single => write_single(o, &f.kind(), single, secret),
    }
}

/// Schema map keys are strings; any other key kind prints as its number or bool.
fn key_text(k: &MapKey) -> String {
    match k {
        MapKey::String(s) => s.clone(),
        MapKey::Bool(b) => b.to_string(),
        MapKey::I32(n) => n.to_string(),
        MapKey::I64(n) => n.to_string(),
        MapKey::U32(n) => n.to_string(),
        MapKey::U64(n) => n.to_string(),
    }
}

fn write_single(o: &mut String, kind: &Kind, v: &Value, secret: Secret<'_>) {
    match v {
        Value::Bool(b) => o.push_str(if *b { "true" } else { "false" }),
        Value::I32(n) => {
            let _ = write!(o, "{n}");
        }
        Value::U32(n) => {
            let _ = write!(o, "{n}");
        }
        Value::I64(n) => {
            let _ = write!(o, "\"{n}\"");
        }
        Value::U64(n) => {
            let _ = write!(o, "\"{n}\"");
        }
        Value::F32(x) => {
            if x.is_finite() {
                o.push_str(&serde_json::to_string(x).unwrap_or_default());
            } else {
                write_float(o, f64::from(*x));
            }
        }
        Value::F64(x) => write_float(o, *x),
        Value::String(s) => write_str(o, s),
        Value::Bytes(b) => {
            o.push('"');
            for byte in b.iter() {
                let _ = write!(o, "{byte:02x}");
            }
            o.push('"');
        }
        Value::EnumNumber(n) => match kind {
            Kind::Enum(e) => match e.get_value(*n) {
                Some(value) => write_str(o, &schema_value_name(e.name(), value.name())),
                None => {
                    let _ = write!(o, "{n}");
                }
            },
            _ => {
                let _ = write!(o, "{n}");
            }
        },
        Value::Message(m) => write_message(o, m, secret),
        // The schema grammar never nests a list or map in another.
        Value::List(_) | Value::Map(_) => o.push_str("null"),
    }
}

/// `PHASE_RUNNING` of enum `Phase` is `running` in the schema. The prefix is
/// the one the `.proto` emitter writes (heck's shouty snake case).
fn schema_value_name(enum_name: &str, proto_value: &str) -> String {
    let prefix = format!("{}_", enum_name.to_shouty_snake_case());
    proto_value
        .strip_prefix(&prefix)
        .unwrap_or(proto_value)
        .to_ascii_lowercase()
}

fn write_float(o: &mut String, x: f64) {
    if x.is_nan() {
        o.push_str("\"NaN\"");
    } else if x.is_infinite() {
        o.push_str(if x > 0.0 {
            "\"Infinity\""
        } else {
            "\"-Infinity\""
        });
    } else {
        o.push_str(&serde_json::to_string(&x).unwrap_or_default());
    }
}

fn write_str(o: &mut String, s: &str) {
    o.push_str(&serde_json::to_string(s).unwrap_or_default());
}
