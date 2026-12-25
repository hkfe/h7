//! The checkpoint format: `H7ST`, a u32 LE version, then one protobuf
//! `PbImage`. Internal to the server (a cache of derived state), not the
//! client protocol: clients get the schema's `tree.Value` (Task 15).
//!
//! Encoding is deterministic (vectors in order, maps sorted). A value nested
//! deeper than prost's decode limit (about 100 levels) encodes but fails to
//! decode as `BadCheckpoint`, and the tree is then rebuilt from the logs.

use std::collections::BTreeMap;

use bytes::Bytes;
use h7_kernel::{Address, Hash};
use prost::Message;

use crate::TreeError;
use crate::image::{Image, Mark, NodeImage, PropImage, Src};
use crate::value::Value;

pub const MAGIC: [u8; 4] = *b"H7ST";
pub const VERSION: u32 = 1;

/// A tree value in the checkpoint format.
#[derive(Clone, PartialEq, prost::Message)]
pub struct PbValue {
    #[prost(oneof = "pb_value::V", tags = "1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11")]
    pub v: Option<pb_value::V>,
}

pub mod pb_value {
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum V {
        #[prost(bool, tag = "1")]
        Null(bool),
        #[prost(bool, tag = "2")]
        Bool(bool),
        #[prost(sint64, tag = "3")]
        I64(i64),
        #[prost(uint64, tag = "4")]
        U64(u64),
        #[prost(double, tag = "5")]
        F64(f64),
        #[prost(string, tag = "6")]
        Str(String),
        #[prost(bytes = "bytes", tag = "7")]
        Bytes(bytes::Bytes),
        #[prost(string, tag = "8")]
        Addr(String),
        #[prost(uint64, tag = "9")]
        Time(u64),
        #[prost(message, tag = "10")]
        List(super::PbList),
        #[prost(message, tag = "11")]
        Map(super::PbMap),
    }
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct PbList {
    #[prost(message, repeated, tag = "1")]
    pub items: Vec<PbValue>,
}

#[derive(Clone, PartialEq, prost::Message)]
pub struct PbMap {
    #[prost(btree_map = "string, message", tag = "1")]
    pub entries: BTreeMap<String, PbValue>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct PbMark {
    #[prost(uint64, tag = "1")]
    seq: u64,
    #[prost(bytes = "vec", tag = "2")]
    hash: Vec<u8>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct PbPosition {
    #[prost(string, tag = "1")]
    thread: String,
    #[prost(message, optional, tag = "2")]
    mark: Option<PbMark>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct PbFloor {
    #[prost(string, tag = "1")]
    thread: String,
    #[prost(uint64, tag = "2")]
    seq: u64,
}

#[derive(Clone, PartialEq, prost::Message)]
struct PbProp {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(message, optional, tag = "2")]
    value: Option<PbValue>,
    #[prost(string, optional, tag = "3")]
    src_thread: Option<String>,
    #[prost(uint64, tag = "4")]
    src_seq: u64,
}

#[derive(Clone, PartialEq, prost::Message)]
struct PbNode {
    #[prost(string, tag = "1")]
    addr: String,
    #[prost(string, tag = "2")]
    ty: String,
    #[prost(message, repeated, tag = "3")]
    props: Vec<PbProp>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct PbImage {
    #[prost(uint32, tag = "1")]
    rules: u32,
    #[prost(message, repeated, tag = "2")]
    positions: Vec<PbPosition>,
    #[prost(message, repeated, tag = "3")]
    floors: Vec<PbFloor>,
    #[prost(message, repeated, tag = "4")]
    nodes: Vec<PbNode>,
}

fn bad(why: impl std::fmt::Display) -> TreeError {
    TreeError::BadCheckpoint(why.to_string())
}

fn addr(s: &str) -> Result<Address, TreeError> {
    s.parse().map_err(|e| bad(format!("address {s}: {e}")))
}

pub fn value_to_pb(v: &Value) -> PbValue {
    use pb_value::V;
    let v = match v {
        Value::Null => V::Null(true),
        Value::Bool(b) => V::Bool(*b),
        Value::I64(n) => V::I64(*n),
        Value::U64(n) => V::U64(*n),
        Value::F64(f) => V::F64(*f),
        Value::Str(s) => V::Str(s.clone()),
        Value::Bytes(b) => V::Bytes(b.clone()),
        Value::Addr(a) => V::Addr(a.to_string()),
        Value::Time(t) => V::Time(*t),
        Value::List(items) => V::List(PbList {
            items: items.iter().map(value_to_pb).collect(),
        }),
        Value::Map(m) => V::Map(PbMap {
            entries: m
                .iter()
                .map(|(k, v)| (k.clone(), value_to_pb(v)))
                .collect(),
        }),
    };
    PbValue { v: Some(v) }
}

pub fn value_from_pb(v: &PbValue) -> Result<Value, TreeError> {
    use pb_value::V;
    Ok(match &v.v {
        None | Some(V::Null(_)) => Value::Null,
        Some(V::Bool(b)) => Value::Bool(*b),
        Some(V::I64(n)) => Value::I64(*n),
        Some(V::U64(n)) => Value::U64(*n),
        Some(V::F64(f)) => Value::F64(*f),
        Some(V::Str(s)) => Value::Str(s.clone()),
        Some(V::Bytes(b)) => Value::Bytes(b.clone()),
        Some(V::Addr(s)) => Value::Addr(addr(s)?),
        Some(V::Time(t)) => Value::Time(*t),
        Some(V::List(l)) => Value::List(
            l.items
                .iter()
                .map(value_from_pb)
                .collect::<Result<_, _>>()?,
        ),
        Some(V::Map(m)) => Value::Map(
            m.entries
                .iter()
                .map(|(k, v)| Ok((k.clone(), value_from_pb(v)?)))
                .collect::<Result<BTreeMap<_, _>, TreeError>>()?,
        ),
    })
}

fn mark_to_pb(m: &Mark) -> PbMark {
    PbMark {
        seq: m.seq,
        hash: m.hash.as_bytes().to_vec(),
    }
}

fn mark_from_pb(m: Option<&PbMark>) -> Result<Mark, TreeError> {
    let m = m.ok_or_else(|| bad("a position has no mark"))?;
    let hash = Hash::from_slice(&m.hash).map_err(|e| bad(format!("mark hash: {e}")))?;
    Ok(Mark { seq: m.seq, hash })
}

pub fn encode_image(image: &Image) -> Vec<u8> {
    let pb = PbImage {
        rules: image.rules,
        positions: image
            .positions
            .iter()
            .map(|(t, m)| PbPosition {
                thread: t.to_string(),
                mark: Some(mark_to_pb(m)),
            })
            .collect(),
        floors: image
            .floors
            .iter()
            .map(|(t, s)| PbFloor {
                thread: t.to_string(),
                seq: *s,
            })
            .collect(),
        nodes: image
            .nodes
            .iter()
            .map(|n| PbNode {
                addr: n.addr.to_string(),
                ty: n.ty.clone(),
                props: n
                    .props
                    .iter()
                    .map(|p| PbProp {
                        name: p.name.clone(),
                        value: Some(value_to_pb(&p.value)),
                        src_thread: p.src.as_ref().map(|s| s.thread.to_string()),
                        src_seq: p.src.as_ref().map_or(0, |s| s.seq),
                    })
                    .collect(),
            })
            .collect(),
    };
    let mut out = Vec::with_capacity(8 + pb.encoded_len());
    out.extend_from_slice(&MAGIC);
    out.extend_from_slice(&VERSION.to_le_bytes());
    // A Vec grows as needed, so the raw encoder cannot run out of room.
    pb.encode_raw(&mut out);
    out
}

pub fn decode_image(bytes: &[u8]) -> Result<Image, TreeError> {
    if bytes.len() < 8 || bytes[..4] != MAGIC {
        return Err(bad("not a state tree checkpoint"));
    }
    let ver = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if ver != VERSION {
        return Err(TreeError::CheckpointVersion(ver));
    }
    let pb = PbImage::decode(Bytes::copy_from_slice(&bytes[8..])).map_err(bad)?;
    let positions = pb
        .positions
        .iter()
        .map(|p| Ok((addr(&p.thread)?, mark_from_pb(p.mark.as_ref())?)))
        .collect::<Result<Vec<_>, TreeError>>()?;
    let floors = pb
        .floors
        .iter()
        .map(|f| Ok((addr(&f.thread)?, f.seq)))
        .collect::<Result<Vec<_>, TreeError>>()?;
    let nodes = pb
        .nodes
        .iter()
        .map(|n| {
            Ok(NodeImage {
                addr: addr(&n.addr)?,
                ty: n.ty.clone(),
                props: n
                    .props
                    .iter()
                    .map(|p| {
                        let value = match &p.value {
                            Some(v) => value_from_pb(v)?,
                            None => Value::Null,
                        };
                        let src = match &p.src_thread {
                            Some(t) => Some(Src {
                                thread: addr(t)?,
                                seq: p.src_seq,
                            }),
                            None => None,
                        };
                        Ok(PropImage {
                            name: p.name.clone(),
                            value,
                            src,
                        })
                    })
                    .collect::<Result<Vec<_>, TreeError>>()?,
            })
        })
        .collect::<Result<Vec<_>, TreeError>>()?;
    Ok(Image {
        rules: pb.rules,
        positions,
        floors,
        nodes,
    })
}
