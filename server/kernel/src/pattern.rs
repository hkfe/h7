//! Address patterns for subscriptions (spec section 4).
//!
//! A pattern is an owner, a node (each a literal or `*`) and a
//! `/`-separated glob over the path below the node: a literal matches one
//! equal segment, `*` any one segment, `**` zero or more. Every
//! `AddrPattern` is absolute. The spec's short forms are resolved against
//! the subscriber's address by `AddrPattern::parse`: `thread/42/**` means
//! this owner and this node, `node/laptop/**` means this owner on `laptop`.

use std::fmt;
use std::str::FromStr;

use crate::address::{Address, NODE_KIND, SCHEME, check_segment};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum PatternSegment {
    /// Matches one equal segment.
    Literal(String),
    /// `*`: any one segment.
    One,
    /// `**`: zero or more segments.
    Many,
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct AddrPattern {
    owner: PatternSegment,
    node: PatternSegment,
    path: Vec<PatternSegment>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PatternError {
    #[error("empty pattern")]
    Empty,
    #[error("a stored pattern is absolute: h7://owner/node/...")]
    Relative,
    #[error("a pattern needs an owner and a node")]
    MissingNode,
    #[error("** is not allowed for owner or node; use *")]
    ManyInHead,
    #[error("this pattern can never match: a path is kind/id pairs")]
    OddPath,
    #[error("this pattern can never match: the path kind \"node\" is reserved")]
    NodeKind,
    #[error("bad pattern segment {0:?}: use *, ** or 1 to 128 of A-Z a-z 0-9 - _ . ~, not . or ..")]
    Segment(String),
}

impl PatternSegment {
    fn parse(s: &str) -> Result<PatternSegment, PatternError> {
        match s {
            "*" => Ok(PatternSegment::One),
            "**" => Ok(PatternSegment::Many),
            _ => {
                check_segment(s).map_err(|_| PatternError::Segment(s.to_owned()))?;
                Ok(PatternSegment::Literal(s.to_owned()))
            }
        }
    }

    /// An owner or node: a literal or `*`.
    fn parse_head(s: &str) -> Result<PatternSegment, PatternError> {
        match PatternSegment::parse(s)? {
            PatternSegment::Many => Err(PatternError::ManyInHead),
            seg => Ok(seg),
        }
    }

    fn literal(s: &str) -> PatternSegment {
        PatternSegment::Literal(s.to_owned())
    }

    fn matches_one(&self, seg: &str) -> bool {
        match self {
            PatternSegment::Literal(lit) => lit == seg,
            PatternSegment::One | PatternSegment::Many => true,
        }
    }
}

impl fmt::Display for PatternSegment {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PatternSegment::Literal(lit) => f.write_str(lit),
            PatternSegment::One => f.write_str("*"),
            PatternSegment::Many => f.write_str("**"),
        }
    }
}

impl AddrPattern {
    /// Parses an absolute pattern, or a short form resolved against
    /// `base`: `node/<n>/<path>` is `h7://<base owner>/<n>/<path>`, any
    /// other relative `<path>` is `h7://<base owner>/<base node>/<path>`.
    pub fn parse(s: &str, base: &Address) -> Result<AddrPattern, PatternError> {
        if s.is_empty() {
            return Err(PatternError::Empty);
        }
        if s.starts_with(SCHEME) {
            return s.parse();
        }
        let segs: Vec<&str> = s.split('/').collect();
        let owner = PatternSegment::literal(base.owner());
        match segs.split_first() {
            Some((first, rest)) if *first == NODE_KIND => {
                let (node, path) = rest.split_first().ok_or(PatternError::MissingNode)?;
                AddrPattern::build(owner, PatternSegment::parse_head(node)?, path)
            }
            _ => AddrPattern::build(owner, PatternSegment::literal(base.node()), &segs),
        }
    }

    fn build(
        owner: PatternSegment,
        node: PatternSegment,
        path: &[&str],
    ) -> Result<AddrPattern, PatternError> {
        let path: Vec<PatternSegment> = path
            .iter()
            .map(|seg| PatternSegment::parse(seg))
            .collect::<Result<_, _>>()?;
        if !path.contains(&PatternSegment::Many) && !path.len().is_multiple_of(2) {
            return Err(PatternError::OddPath);
        }
        // No address has the kind `node`. Kind positions are fixed before
        // the first `**` (even offsets from the start) and after the last
        // one (even offsets from the end). Between two `**` a run of other
        // segments can shift by one, but its segments keep their parity
        // relative to each other: a run with `node` at both an even and an
        // odd offset (`**/node/node/**`) puts one at a kind position
        // wherever it lands.
        let reserved = PatternSegment::literal(NODE_KIND);
        let first = path.iter().position(|seg| *seg == PatternSegment::Many);
        let last = path.iter().rposition(|seg| *seg == PatternSegment::Many);
        let head = &path[..first.unwrap_or(path.len())];
        let tail = match last {
            Some(last) => &path[last + 1..],
            None => &[],
        };
        let middle = match (first, last) {
            (Some(first), Some(last)) if first < last => &path[first + 1..last],
            _ => &[],
        };
        let mixed_parity = |run: &[PatternSegment]| {
            let mut parities = run
                .iter()
                .enumerate()
                .filter(|(_, seg)| **seg == reserved)
                .map(|(i, _)| i % 2);
            parities
                .next()
                .is_some_and(|parity| parities.any(|other| other != parity))
        };
        if head.iter().step_by(2).any(|seg| *seg == reserved)
            || tail
                .iter()
                .rev()
                .skip(1)
                .step_by(2)
                .any(|seg| *seg == reserved)
            || middle
                .split(|seg| *seg == PatternSegment::Many)
                .any(mixed_parity)
        {
            return Err(PatternError::NodeKind);
        }
        Ok(AddrPattern { owner, node, path })
    }

    /// Matches exactly `addr`.
    pub fn exact(addr: &Address) -> AddrPattern {
        AddrPattern {
            owner: PatternSegment::literal(addr.owner()),
            node: PatternSegment::literal(addr.node()),
            path: addr.segments().map(PatternSegment::literal).collect(),
        }
    }

    /// Matches `addr` and everything below it.
    pub fn subtree(addr: &Address) -> AddrPattern {
        let mut pattern = AddrPattern::exact(addr);
        pattern.path.push(PatternSegment::Many);
        pattern
    }

    pub fn matches(&self, addr: &Address) -> bool {
        if !(self.owner.matches_one(addr.owner()) && self.node.matches_one(addr.node())) {
            return false;
        }
        let segs: Vec<&str> = addr.segments().collect();
        glob(&self.path, &segs)
    }
}

/// Segment glob in O(pattern x segments): `reach[j]` is true when the
/// pattern so far can consume exactly `segs[..j]`.
fn glob(pattern: &[PatternSegment], segs: &[&str]) -> bool {
    let mut reach = vec![false; segs.len() + 1];
    reach[0] = true;
    for part in pattern {
        let mut next = vec![false; segs.len() + 1];
        match part {
            PatternSegment::Many => {
                let mut seen = false;
                for (j, slot) in next.iter_mut().enumerate() {
                    seen |= reach[j];
                    *slot = seen;
                }
            }
            one => {
                for (j, seg) in segs.iter().enumerate() {
                    next[j + 1] = reach[j] && one.matches_one(seg);
                }
            }
        }
        reach = next;
    }
    reach[segs.len()]
}

impl FromStr for AddrPattern {
    type Err = PatternError;

    /// The absolute form only, so a stored pattern never depends on who
    /// parsed it. Use `AddrPattern::parse` for the short forms.
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        if s.is_empty() {
            return Err(PatternError::Empty);
        }
        let rest = s.strip_prefix(SCHEME).ok_or(PatternError::Relative)?;
        let segs: Vec<&str> = rest.split('/').collect();
        if segs.len() < 2 {
            return Err(PatternError::MissingNode);
        }
        let owner = PatternSegment::parse_head(segs[0])?;
        let node = PatternSegment::parse_head(segs[1])?;
        AddrPattern::build(owner, node, &segs[2..])
    }
}

impl fmt::Display for AddrPattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{SCHEME}{}/{}", self.owner, self.node)?;
        for seg in &self.path {
            write!(f, "/{seg}")?;
        }
        Ok(())
    }
}

crate::text::serde_via_str!(AddrPattern);
