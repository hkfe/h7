//! The field type grammar: `string`, `u64?`, `list<Item>`, `map<string, other.Blob>`.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Scalar {
    Bool,
    I32,
    I64,
    U32,
    U64,
    F64,
    String,
    Bytes,
    /// An actor address in its text form (`h7://owner/node/kind/id`); a string on the wire.
    Address,
    /// Milliseconds since the Unix epoch; a uint64 on the wire.
    Time,
}

impl Scalar {
    pub const ALL: [Scalar; 10] = [
        Scalar::Bool,
        Scalar::I32,
        Scalar::I64,
        Scalar::U32,
        Scalar::U64,
        Scalar::F64,
        Scalar::String,
        Scalar::Bytes,
        Scalar::Address,
        Scalar::Time,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Scalar::Bool => "bool",
            Scalar::I32 => "i32",
            Scalar::I64 => "i64",
            Scalar::U32 => "u32",
            Scalar::U64 => "u64",
            Scalar::F64 => "f64",
            Scalar::String => "string",
            Scalar::Bytes => "bytes",
            Scalar::Address => "address",
            Scalar::Time => "time",
        }
    }

    pub fn parse(s: &str) -> Option<Scalar> {
        Scalar::ALL.into_iter().find(|x| x.as_str() == s)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum TypeRef {
    Scalar(Scalar),
    /// `Name` in the same service or `key.Name` in another. Lowering fills in
    /// `service` for same-service names, so after lowering it is always `Some`.
    Named {
        service: Option<String>,
        name: String,
    },
    List(Box<TypeRef>),
    /// Keys are strings.
    Map(Box<TypeRef>),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FieldType {
    pub ty: TypeRef,
    pub optional: bool,
}

impl FieldType {
    pub fn is_repeated(&self) -> bool {
        matches!(self.ty, TypeRef::List(_) | TypeRef::Map(_))
    }

    /// An older peer may leave it out: `?`, a list or a map.
    pub fn may_be_absent(&self) -> bool {
        self.optional || self.is_repeated()
    }

    /// The type as the schema writes it, with names of `own_key`'s service bare.
    pub fn display_in(&self, own_key: &str) -> String {
        let mut s = ref_text(&self.ty, own_key);
        if self.optional {
            s.push('?');
        }
        s
    }
}

fn ref_text(t: &TypeRef, own: &str) -> String {
    match t {
        TypeRef::Scalar(s) => s.as_str().to_string(),
        TypeRef::Named { service, name } => match service.as_deref() {
            Some(k) if k != own => format!("{k}.{name}"),
            _ => name.clone(),
        },
        TypeRef::List(i) => format!("list<{}>", ref_text(i, own)),
        TypeRef::Map(i) => format!("map<string, {}>", ref_text(i, own)),
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TypeError {
    #[error("empty type")]
    Empty,
    #[error(
        "unknown type `{0}`: use a scalar (bool i32 i64 u32 u64 f64 string bytes address time), a Name, key.Name, list<T> or map<string, T>"
    )]
    // h7-lint: allow(plain-error) the field is the unknown type's name, not a message
    Unknown(String),
    #[error("`{0}`: a list or map cannot be optional; leave out `?`")]
    OptionalCollection(String),
    #[error(
        "`{0}`: a list or map holds a scalar or a named type, not another list, map or optional"
    )]
    Nested(String),
    #[error("`{0}`: map keys are strings: map<string, T>")]
    MapKey(String),
}

/// Parses a field type. The grammar has one spelling: no spaces anywhere
/// except one optional space after the comma in `map<string, T>`.
pub fn parse_type(src: &str) -> Result<FieldType, TypeError> {
    let s = src;
    if s.trim().is_empty() {
        return Err(TypeError::Empty);
    }
    let (body, optional) = match s.strip_suffix('?') {
        Some(b) => (b, true),
        None => (s, false),
    };
    let ty = parse_inner(body, s)?;
    if optional && matches!(ty, TypeRef::List(_) | TypeRef::Map(_)) {
        return Err(TypeError::OptionalCollection(s.to_string()));
    }
    Ok(FieldType { ty, optional })
}

fn parse_inner(s: &str, src: &str) -> Result<TypeRef, TypeError> {
    if let Some(rest) = s.strip_prefix("list<").and_then(|r| r.strip_suffix('>')) {
        return Ok(TypeRef::List(Box::new(parse_element(rest, src)?)));
    }
    if let Some(rest) = s.strip_prefix("map<").and_then(|r| r.strip_suffix('>')) {
        let (key, value) = rest
            .split_once(',')
            .ok_or_else(|| TypeError::MapKey(src.to_string()))?;
        if key != "string" {
            return Err(TypeError::MapKey(src.to_string()));
        }
        let value = value.strip_prefix(' ').unwrap_or(value);
        return Ok(TypeRef::Map(Box::new(parse_element(value, src)?)));
    }
    parse_simple(s, src)
}

fn parse_element(s: &str, src: &str) -> Result<TypeRef, TypeError> {
    if s.ends_with('?') || s.starts_with("list<") || s.starts_with("map<") {
        return Err(TypeError::Nested(src.to_string()));
    }
    parse_simple(s, src)
}

fn is_ident(p: &str) -> bool {
    p.starts_with(|c: char| c.is_ascii_alphabetic())
        && p.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn parse_simple(s: &str, src: &str) -> Result<TypeRef, TypeError> {
    if let Some(sc) = Scalar::parse(s) {
        return Ok(TypeRef::Scalar(sc));
    }
    let upper = |p: &str| p.starts_with(|c: char| c.is_ascii_uppercase());
    match s.split_once('.') {
        None if is_ident(s) && upper(s) => Ok(TypeRef::Named {
            service: None,
            name: s.to_string(),
        }),
        Some((svc, name)) if is_ident(svc) && is_ident(name) && upper(name) => Ok(TypeRef::Named {
            service: Some(svc.to_string()),
            name: name.to_string(),
        }),
        _ => Err(TypeError::Unknown(src.to_string())),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Per {
    Second,
    Minute,
}

/// A remote's rate limit: at most `count` per second or per minute, per session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rate {
    pub count: u32,
    pub per: Per,
}

impl fmt::Display for Rate {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let unit = match self.per {
            Per::Second => "s",
            Per::Minute => "m",
        };
        write!(f, "{}/{unit}", self.count)
    }
}

/// Why a rate does not parse; each variant holds the rate as written.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RateError {
    #[error("rate `{0}`: write N/s or N/m")]
    Shape(String),
    #[error("rate `{0}`: N is a whole number")]
    NotWhole(String),
    #[error("rate `{0}`: N is at least 1")]
    Zero(String),
    #[error("rate `{0}`: the unit is s or m")]
    BadUnit(String),
}

/// Parses `N/s` or `N/m`: digits, a slash and the unit, with no spaces or sign.
pub fn parse_rate(src: &str) -> Result<Rate, RateError> {
    let (n, unit) = src
        .split_once('/')
        .ok_or_else(|| RateError::Shape(src.to_string()))?;
    let whole = || RateError::NotWhole(src.to_string());
    if n.is_empty() || !n.bytes().all(|b| b.is_ascii_digit()) {
        return Err(whole());
    }
    let count: u32 = n.parse().map_err(|_| whole())?;
    if count == 0 {
        return Err(RateError::Zero(src.to_string()));
    }
    let per = match unit {
        "s" => Per::Second,
        "m" => Per::Minute,
        _ => return Err(RateError::BadUnit(src.to_string())),
    };
    Ok(Rate { count, per })
}
