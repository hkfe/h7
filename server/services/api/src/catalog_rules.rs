//! The rules every catalog `Option` the server publishes must follow, and
//! the resolution of a thread's option picks against a model's options
//! (client parity, design section 1). Hand-written over the generated
//! `pb::catalog` types. This module is the one home of these rules: the
//! catalog service calls it before it writes a list and in `select` /
//! `set`, and no other crate keeps its own copy.
//!
//! Policy for a published list: a malformed Option is left out and the rest
//! of the list is kept ([`partition_options`]), so one bad plugin or
//! provider entry never blocks the whole list. An [`OptionFault`] is about
//! whoever offered the Option (a plugin or a provider), never about the
//! person: the service logs it or posts it as a notice, and does not send it
//! to a client as a catalog error.

use std::collections::{BTreeMap, BTreeSet};

use crate::errors::CatalogError;
use crate::pb::catalog::{Option as CatalogOption, OptionKind};

/// Where an Option is published. The rules differ in one point: a model's
/// options carry no `value`, because a thread's current value lives only in
/// `Selection.options`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Place {
    /// `Catalog.settings`: `value` is the setting's current value.
    Settings,
    /// `Model.options`: `value` must be unset.
    Model,
}

/// Why an `Option` may not be published. The text is server wording, for a
/// log line or a notice about the plugin or provider that offered it.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OptionFault {
    /// The option has no id.
    #[error("an option from `{offered_by}` has no id")]
    EmptyId { offered_by: String },
    /// The option has no label.
    #[error("option `{id}` has no label")]
    EmptyLabel { id: String },
    /// `source` is not `builtin`, `plugin:<name>` or `provider:<id>`.
    #[error(
        "option `{id}` has the source `{offered_by}`, which is not builtin, plugin:<name> or provider:<id>"
    )]
    BadSource { id: String, offered_by: String },
    /// The option is disabled but does not say why.
    #[error("option `{id}` is disabled without a reason")]
    DisabledWithoutReason { id: String },
    /// The option is enabled but gives a reason, which is only for disabled
    /// options.
    #[error("option `{id}` is enabled but has a reason")]
    ReasonWhileEnabled { id: String },
    /// The option's kind is not one the schema defines.
    #[error("option `{id}` has no known kind")]
    UnknownKind { id: String },
    /// A choice option offers nothing to choose.
    #[error("choice option `{id}` has no choices")]
    NoChoices { id: String },
    /// An option that is not a choice lists choices.
    #[error("option `{id}` is not a choice but lists choices")]
    ChoicesOnOtherKind { id: String },
    /// A choice option offers the same value twice.
    #[error("choice option `{id}` offers `{value}` twice")]
    DuplicateChoice { id: String, value: String },
    /// The option's value or default does not fit its kind.
    #[error("option `{id}` has {field} `{value}`, which its kind does not allow")]
    BadValue {
        id: String,
        field: &'static str,
        value: String,
    },
    /// A model's option carries a value; a thread's value lives only in
    /// `Selection.options`.
    #[error("model option `{id}` has a value; only its default may be set")]
    ValueOnModel { id: String },
    /// Two options in one list share an id.
    #[error("two options share the id `{id}`")]
    DuplicateId { id: String },
}

/// Checks one option against the publishing rules for `place`.
pub fn check_option(option: &CatalogOption, place: Place) -> Result<(), OptionFault> {
    if option.id.is_empty() {
        return Err(OptionFault::EmptyId {
            offered_by: option.source.clone(),
        });
    }
    let id = || option.id.clone();
    if option.label.is_empty() {
        return Err(OptionFault::EmptyLabel { id: id() });
    }
    if !is_source(&option.source) {
        return Err(OptionFault::BadSource {
            id: id(),
            offered_by: option.source.clone(),
        });
    }
    let has_reason = option.reason.as_deref().is_some_and(|r| !r.is_empty());
    if !option.enabled && !has_reason {
        return Err(OptionFault::DisabledWithoutReason { id: id() });
    }
    if option.enabled && option.reason.is_some() {
        return Err(OptionFault::ReasonWhileEnabled { id: id() });
    }
    let kind = kind_of(option);
    if kind == OptionKind::Unspecified {
        return Err(OptionFault::UnknownKind { id: id() });
    }
    if kind == OptionKind::Choice {
        if option.choices.is_empty() {
            return Err(OptionFault::NoChoices { id: id() });
        }
        let mut seen = BTreeSet::new();
        for c in &option.choices {
            if !seen.insert(c.value.as_str()) {
                return Err(OptionFault::DuplicateChoice {
                    id: id(),
                    value: c.value.clone(),
                });
            }
        }
    } else if !option.choices.is_empty() {
        return Err(OptionFault::ChoicesOnOtherKind { id: id() });
    }
    if place == Place::Model && option.value.is_some() {
        return Err(OptionFault::ValueOnModel { id: id() });
    }
    for (field, value) in [("value", &option.value), ("default", &option.default)] {
        if let Some(v) = value
            && !fits(option, kind, v)
        {
            return Err(OptionFault::BadValue {
                id: id(),
                field,
                value: v.clone(),
            });
        }
    }
    Ok(())
}

/// Splits a list into the options that may be published, in their order,
/// and one fault for each option left out. Of two options with one id, the
/// first well-formed one is kept. Check each contribution (each `source`)
/// this way before merging them, so a bad entry drops only itself.
pub fn partition_options(
    options: Vec<CatalogOption>,
    place: Place,
) -> (Vec<CatalogOption>, Vec<OptionFault>) {
    let mut ids = BTreeSet::new();
    let mut kept = Vec::with_capacity(options.len());
    let mut faults = Vec::new();
    for o in options {
        if let Err(fault) = check_option(&o, place) {
            faults.push(fault);
        } else if !ids.insert(o.id.clone()) {
            faults.push(OptionFault::DuplicateId { id: o.id });
        } else {
            kept.push(o);
        }
    }
    (kept, faults)
}

/// Resolves a thread's option picks. `options` are the model's options and
/// must have passed [`partition_options`] (if an id repeats, the first one
/// counts). `current` is the thread's `Selection.options`; `requested` is
/// what the client sent in `catalog.select`.
///
/// - A requested id must be a known, enabled option. An empty string clears
///   the pick (for every kind, text included); any other value must fit the
///   option's kind.
/// - A current pick that is not requested is kept while the id is still an
///   option and the value still fits; else it is dropped.
/// - Defaults are never written into the result: an option with no pick
///   uses the model's default when it applies.
pub fn resolve_selection(
    options: &[CatalogOption],
    current: &BTreeMap<String, String>,
    requested: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, CatalogError> {
    let mut by_id: BTreeMap<&str, &CatalogOption> = BTreeMap::new();
    for o in options {
        by_id.entry(o.id.as_str()).or_insert(o);
    }
    for (id, value) in requested {
        let Some(option) = by_id.get(id.as_str()) else {
            return Err(CatalogError::CatalogUnknownOption { id: id.clone() });
        };
        if !option.enabled {
            return Err(CatalogError::CatalogDisabled {
                id: id.clone(),
                reason: option.reason.clone().unwrap_or_default(),
            });
        }
        if !value.is_empty() && !fits(option, kind_of(option), value) {
            return Err(CatalogError::CatalogBadValue {
                id: id.clone(),
                value: value.clone(),
            });
        }
    }
    let mut out: BTreeMap<String, String> = current
        .iter()
        .filter(|(id, value)| {
            by_id
                .get(id.as_str())
                .is_some_and(|o| fits(o, kind_of(o), value))
        })
        .map(|(id, value)| (id.clone(), value.clone()))
        .collect();
    for (id, value) in requested {
        if value.is_empty() {
            out.remove(id);
        } else {
            out.insert(id.clone(), value.clone());
        }
    }
    Ok(out)
}

fn kind_of(option: &CatalogOption) -> OptionKind {
    OptionKind::try_from(option.kind).unwrap_or(OptionKind::Unspecified)
}

/// `builtin`, `plugin:<name>` or `provider:<id>`, with a non-empty name or id.
fn is_source(source: &str) -> bool {
    source == "builtin"
        || ["plugin:", "provider:"]
            .iter()
            .any(|p| source.strip_prefix(p).is_some_and(|rest| !rest.is_empty()))
}

/// Whether `value` is allowed for an option of `kind`.
fn fits(option: &CatalogOption, kind: OptionKind, value: &str) -> bool {
    // A list: one item per line, each fitting the kind.
    if option.list == Some(true) {
        return value.split('\n').all(|item| fits_one(option, kind, item));
    }
    fits_one(option, kind, value)
}

/// One value fits `kind` (and, for a choice, is one of the choices).
fn fits_one(option: &CatalogOption, kind: OptionKind, value: &str) -> bool {
    match kind {
        OptionKind::Choice => option.choices.iter().any(|c| c.value == value),
        OptionKind::Toggle => value == "true" || value == "false",
        OptionKind::Number => is_decimal(value),
        OptionKind::Text => true,
        OptionKind::Unspecified => false,
    }
}

/// A plain decimal: an optional `-`, digits, and an optional `.` followed
/// by digits. No exponent, sign `+`, spaces, `inf` or `NaN`.
fn is_decimal(s: &str) -> bool {
    let s = s.strip_prefix('-').unwrap_or(s);
    let (int, frac) = match s.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (s, None),
    };
    let digits = |p: &str| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit());
    digits(int) && frac.is_none_or(digits)
}

/// The bytes a model id keeps as they are in its Model node's address segment.
fn plain(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')
}

/// The address segment of a model's Model node (`model/<segment>`), from
/// the provider's model id. Provider ids such as Claude's `opus[1m]` hold
/// bytes an address segment does not take, so the segment is the id
/// encoded, reversibly (the rule is in the schema's `nodes.Model` doc):
/// each UTF-8 byte other than `A-Z a-z 0-9 - _ .` becomes `~` and two
/// uppercase hex digits (`~` itself is `~7E`), and an id that is all dots
/// (`.`, `..`) has every dot written `~2E`. `opus[1m]` is `opus~5B1m~5D`;
/// an id made only of kept bytes is its own segment. The real id is the
/// Model node's `id` prop: clients read that, never the segment.
pub fn model_segment(id: &str) -> String {
    let all_dots = !id.is_empty() && id.bytes().all(|b| b == b'.');
    let mut out = String::with_capacity(id.len());
    for b in id.bytes() {
        if plain(b) && !(all_dots && b == b'.') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("~{b:02X}"));
        }
    }
    out
}

/// The model id a segment made by [`model_segment`] stands for; `None` for
/// a segment it cannot have made (a bad or lowercase escape, an escaped
/// byte that needs none, or bytes that are not UTF-8).
pub fn model_id(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'~' {
            let hex = segment.get(i + 1..i + 3)?;
            if !hex
                .bytes()
                .all(|h| h.is_ascii_digit() || (b'A'..=b'F').contains(&h))
            {
                return None;
            }
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else if plain(b) {
            out.push(b);
            i += 1;
        } else {
            return None;
        }
    }
    let id = String::from_utf8(out).ok()?;
    (model_segment(&id) == segment).then_some(id)
}
