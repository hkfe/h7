//! The checkpoint format: `H7ST`, a u32 LE version, then one protobuf
//! `PbImage`. Internal to the server (a cache of derived state), not the
//! client protocol: clients get the schema's `tree.Value` (Task 15).
//!
//! Encoding is deterministic (vectors in order, maps sorted). A property's
//! value is stored flat, as its pre-order list of `PbCell`s (a list cell
//! carries its length, a map cell its sorted keys, and the children follow),
//! so the protobuf nesting is the same five levels however deep the value
//! is, and both directions use an explicit stack, not the Rust stack. Any
//! value the tree can hold therefore round-trips (review I1, M1).
//!
//! Adding a `pb_cell::C` or `pb_value::V` arm requires a `VERSION` bump:
//! a reader reads an arm it does not know as `Null`, so a new arm without a
//! bump would silently drop data.
//!
//! `PbValue` with `value_to_pb` / `value_from_pb` is the nested form, kept
//! for callers that want one message per value; it recurses and is bounded
//! by prost's decode limit, so the checkpoint does not use it.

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

/// One value in a property's flat pre-order encoding.
#[derive(Clone, PartialEq, prost::Message)]
struct PbCell {
    #[prost(oneof = "pb_cell::C", tags = "1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11")]
    c: Option<pb_cell::C>,
}

mod pb_cell {
    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum C {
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
        /// A list of this many items; the items' cells follow.
        #[prost(uint64, tag = "10")]
        List(u64),
        /// A map with these keys in order; one value's cells per key follow.
        #[prost(message, tag = "11")]
        Map(super::PbKeys),
    }
}

#[derive(Clone, PartialEq, prost::Message)]
struct PbKeys {
    #[prost(string, repeated, tag = "1")]
    keys: Vec<String>,
}

#[derive(Clone, PartialEq, prost::Message)]
struct PbProp {
    #[prost(string, tag = "1")]
    name: String,
    #[prost(message, repeated, tag = "2")]
    cells: Vec<PbCell>,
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

/// The longest piece of a bad input quoted in an error (review M3).
const QUOTE_MAX: usize = 80;

fn quote(s: &str) -> String {
    match s.char_indices().nth(QUOTE_MAX) {
        Some((i, _)) => format!("{}... ({} bytes)", &s[..i], s.len()),
        None => s.to_owned(),
    }
}

fn addr(s: &str) -> Result<Address, TreeError> {
    s.parse()
        .map_err(|e| bad(format!("address {}: {e}", quote(s))))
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
            entries: m.iter().map(|(k, v)| (k.clone(), value_to_pb(v))).collect(),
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

/// A value as its pre-order cells, without recursion.
fn value_to_cells(v: &Value) -> Vec<PbCell> {
    use pb_cell::C;
    let mut out = Vec::new();
    let mut todo = vec![v];
    while let Some(v) = todo.pop() {
        let c = match v {
            Value::Null => C::Null(true),
            Value::Bool(b) => C::Bool(*b),
            Value::I64(n) => C::I64(*n),
            Value::U64(n) => C::U64(*n),
            Value::F64(f) => C::F64(*f),
            Value::Str(s) => C::Str(s.clone()),
            Value::Bytes(b) => C::Bytes(b.clone()),
            Value::Addr(a) => C::Addr(a.to_string()),
            Value::Time(t) => C::Time(*t),
            Value::List(items) => {
                todo.extend(items.iter().rev());
                C::List(items.len() as u64)
            }
            Value::Map(m) => {
                todo.extend(m.values().rev());
                C::Map(PbKeys {
                    keys: m.keys().cloned().collect(),
                })
            }
        };
        out.push(PbCell { c: Some(c) });
    }
    out
}

/// A container being filled while reading cells.
enum Open {
    List(Vec<Value>, usize),
    Map(BTreeMap<String, Value>, std::vec::IntoIter<String>),
}

/// The value written by `value_to_cells`, without recursion. No cells is
/// `Null`; cells left over or missing are `BadCheckpoint`.
fn value_from_cells(cells: &[PbCell]) -> Result<Value, TreeError> {
    use pb_cell::C;
    if cells.is_empty() {
        return Ok(Value::Null);
    }
    let mut open: Vec<Open> = Vec::new();
    for (i, cell) in cells.iter().enumerate() {
        // Every child still owed needs at least one cell of its own.
        let left = cells.len() - i - 1;
        let mut done = match &cell.c {
            None | Some(C::Null(_)) => Value::Null,
            Some(C::Bool(b)) => Value::Bool(*b),
            Some(C::I64(n)) => Value::I64(*n),
            Some(C::U64(n)) => Value::U64(*n),
            Some(C::F64(f)) => Value::F64(*f),
            Some(C::Str(s)) => Value::Str(s.clone()),
            Some(C::Bytes(b)) => Value::Bytes(b.clone()),
            Some(C::Addr(s)) => Value::Addr(addr(s)?),
            Some(C::Time(t)) => Value::Time(*t),
            Some(C::List(n)) => {
                let n = usize::try_from(*n)
                    .ok()
                    .filter(|n| *n <= left)
                    .ok_or_else(|| bad(format!("a list of {n} items has {left} cells after it")))?;
                if n == 0 {
                    Value::List(Vec::new())
                } else {
                    // Capped: nested lists each owing many items must not
                    // reserve quadratic memory from a corrupt file.
                    open.push(Open::List(Vec::with_capacity(n.min(1024)), n));
                    continue;
                }
            }
            Some(C::Map(k)) => {
                if k.keys.len() > left {
                    return Err(bad(format!(
                        "a map of {} keys has {left} cells after it",
                        k.keys.len()
                    )));
                }
                if k.keys.is_empty() {
                    Value::Map(BTreeMap::new())
                } else {
                    open.push(Open::Map(BTreeMap::new(), k.keys.clone().into_iter()));
                    continue;
                }
            }
        };
        // Hand the finished value to its parent, closing every parent it fills.
        loop {
            match open.last_mut() {
                None => {
                    return if left == 0 {
                        Ok(done)
                    } else {
                        Err(bad(format!("{left} cells after a whole value")))
                    };
                }
                Some(Open::List(items, want)) => {
                    items.push(done);
                    if items.len() < *want {
                        break;
                    }
                }
                Some(Open::Map(map, keys)) => {
                    let key = keys
                        .next()
                        .ok_or_else(|| bad("a map has too many values"))?;
                    if map.insert(key, done).is_some() {
                        return Err(bad("a map repeats a key"));
                    }
                    if !keys.as_slice().is_empty() {
                        break;
                    }
                }
            }
            done = match open.pop() {
                Some(Open::List(items, _)) => Value::List(items),
                Some(Open::Map(map, _)) => Value::Map(map),
                None => return Err(bad("lost a container")),
            };
        }
    }
    Err(bad("a value's cells end early"))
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
                        cells: value_to_cells(&p.value),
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
                        let value = value_from_cells(&p.cells)?;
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

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    const T: &str = "h7://you/laptop/thread/1";

    fn framed(pb: &PbImage) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend_from_slice(&VERSION.to_le_bytes());
        pb.encode_raw(&mut out);
        out
    }

    fn one_prop(cells: Vec<PbCell>) -> PbImage {
        PbImage {
            nodes: vec![PbNode {
                addr: T.into(),
                ty: "Thread".into(),
                props: vec![PbProp {
                    name: "p".into(),
                    cells,
                    src_thread: None,
                    src_seq: 0,
                }],
            }],
            ..PbImage::default()
        }
    }

    fn cell(c: pb_cell::C) -> PbCell {
        PbCell { c: Some(c) }
    }

    fn is_bad(r: Result<Image, TreeError>) -> bool {
        matches!(r, Err(TreeError::BadCheckpoint(_)))
    }

    #[test]
    fn a_bad_address_is_a_bad_checkpoint() {
        let mut pb = one_prop(vec![]);
        pb.nodes[0].addr = "not an address".into();
        assert!(is_bad(decode_image(&framed(&pb))));
        let pb = PbImage {
            floors: vec![PbFloor {
                thread: "nope".into(),
                seq: 1,
            }],
            ..PbImage::default()
        };
        assert!(is_bad(decode_image(&framed(&pb))));
        let pb = one_prop(vec![cell(pb_cell::C::Addr("nope".into()))]);
        assert!(is_bad(decode_image(&framed(&pb))));
    }

    #[test]
    fn a_position_needs_a_mark_with_a_whole_hash() {
        let mut pb = PbImage {
            positions: vec![PbPosition {
                thread: T.into(),
                mark: None,
            }],
            ..PbImage::default()
        };
        assert!(is_bad(decode_image(&framed(&pb))));
        pb.positions[0].mark = Some(PbMark {
            seq: 1,
            hash: vec![0; 31],
        });
        assert!(is_bad(decode_image(&framed(&pb))));
        pb.positions[0].mark = Some(PbMark {
            seq: 1,
            hash: vec![0; 32],
        });
        assert!(decode_image(&framed(&pb)).is_ok());
    }

    #[test]
    fn a_huge_bad_address_is_quoted_short() {
        let long = "x".repeat(1 << 20);
        let mut pb = one_prop(vec![]);
        pb.nodes[0].addr = long;
        let Err(TreeError::BadCheckpoint(why)) = decode_image(&framed(&pb)) else {
            panic!("want BadCheckpoint");
        };
        assert!(why.len() < 400, "error is {} bytes", why.len());
        assert!(why.contains("1048576 bytes"), "{why}");
    }

    #[test]
    fn broken_cell_streams_are_bad_checkpoints() {
        use pb_cell::C;
        let keys = |k: &[&str]| {
            C::Map(PbKeys {
                keys: k.iter().map(|s| (*s).to_owned()).collect(),
            })
        };
        let cases = [
            // A list owing more items than cells left: no huge allocation.
            vec![cell(C::List(u64::MAX))],
            vec![cell(C::List(2)), cell(C::Bool(true))],
            // A map owing more values than cells left.
            vec![cell(keys(&["a", "b"])), cell(C::Bool(true))],
            // A repeated key.
            vec![
                cell(keys(&["a", "a"])),
                cell(C::Bool(true)),
                cell(C::Bool(false)),
            ],
            // Cells left after the whole value.
            vec![cell(C::Bool(true)), cell(C::Bool(false))],
            // A list that ends early inside a list.
            vec![cell(C::List(2)), cell(C::List(1)), cell(C::Bool(true))],
        ];
        for cells in cases {
            assert!(
                is_bad(decode_image(&framed(&one_prop(cells.clone())))),
                "{cells:?}"
            );
        }
    }

    #[test]
    fn no_cells_and_unknown_cells_are_null() {
        let img = decode_image(&framed(&one_prop(vec![]))).unwrap();
        assert_eq!(img.nodes[0].props[0].value, Value::Null);
        let img = decode_image(&framed(&one_prop(vec![PbCell { c: None }]))).unwrap();
        assert_eq!(img.nodes[0].props[0].value, Value::Null);
    }

    #[test]
    fn cells_are_pre_order() {
        use pb_cell::C;
        let mut m = BTreeMap::new();
        m.insert("b".to_owned(), Value::U64(2));
        m.insert("a".to_owned(), Value::List(vec![Value::Bool(true)]));
        let cells = value_to_cells(&Value::List(vec![Value::Map(m), Value::Null]));
        let want = vec![
            cell(C::List(2)),
            cell(C::Map(PbKeys {
                keys: vec!["a".into(), "b".into()],
            })),
            cell(C::List(1)),
            cell(C::Bool(true)),
            cell(C::U64(2)),
            cell(C::Null(true)),
        ];
        assert_eq!(cells, want);
    }
}
