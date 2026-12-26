//! The rules every catalog `Option` the server publishes must follow, and
//! the resolution of a client's requested option values against them
//! (client parity, design section 1). Hand-written over the generated
//! `pb::catalog` types; the catalog service calls these before it writes a
//! list and when a client selects values. Faults map to the schema's own
//! catalog errors: there are no extra error codes.

use std::collections::{BTreeMap, BTreeSet};

use crate::errors::CatalogError;
use crate::pb::catalog::{Option as CatalogOption, OptionKind};

/// Why an `Option` may not be published. The text is server wording.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum OptionFault {
    /// The option has no id.
    #[error("an option has no id")]
    EmptyId,
    /// The option has no label.
    #[error("option `{id}` has no label")]
    EmptyLabel { id: String },
    /// The option is disabled but does not say why.
    #[error("option `{id}` is disabled without a reason")]
    DisabledWithoutReason { id: String },
    /// The option's kind is not one the schema defines.
    #[error("option `{id}` has no known kind")]
    UnknownKind { id: String },
    /// A choice option offers nothing to choose.
    #[error("choice option `{id}` has no choices")]
    NoChoices { id: String },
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
    /// Two options in one list share an id.
    #[error("two options share the id `{id}`")]
    DuplicateId { id: String },
}

impl OptionFault {
    /// The option id the fault is about (empty for `EmptyId`).
    pub fn id(&self) -> &str {
        match self {
            Self::EmptyId => "",
            Self::EmptyLabel { id }
            | Self::DisabledWithoutReason { id }
            | Self::UnknownKind { id }
            | Self::NoChoices { id }
            | Self::DuplicateChoice { id, .. }
            | Self::BadValue { id, .. }
            | Self::DuplicateId { id } => id,
        }
    }
}

impl From<OptionFault> for CatalogError {
    /// A malformed option is a bad value for that option id; the fault's
    /// wording travels as the cause.
    fn from(fault: OptionFault) -> Self {
        let value = match &fault {
            OptionFault::DuplicateChoice { value, .. } | OptionFault::BadValue { value, .. } => {
                value.clone()
            }
            _ => String::new(),
        };
        let cause = fault.to_string();
        CatalogError::CatalogBadValue {
            id: fault.id().to_owned(),
            value,
        }
        .with_cause(cause)
    }
}

/// Checks one option against the publishing rules.
pub fn check_option(option: &CatalogOption) -> Result<(), OptionFault> {
    if option.id.is_empty() {
        return Err(OptionFault::EmptyId);
    }
    let id = || option.id.clone();
    if option.label.is_empty() {
        return Err(OptionFault::EmptyLabel { id: id() });
    }
    if !option.enabled && option.reason.as_deref().is_none_or(str::is_empty) {
        return Err(OptionFault::DisabledWithoutReason { id: id() });
    }
    let kind = OptionKind::try_from(option.kind).unwrap_or(OptionKind::Unspecified);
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

/// Checks a whole published list: every option, and no id twice.
pub fn check_options(options: &[CatalogOption]) -> Result<(), OptionFault> {
    let mut ids = BTreeSet::new();
    for o in options {
        check_option(o)?;
        if !ids.insert(o.id.as_str()) {
            return Err(OptionFault::DuplicateId { id: o.id.clone() });
        }
    }
    Ok(())
}

/// Resolves a client's requested values against the published options:
/// every requested id must be a known, enabled option and its value must
/// fit the option's kind. Returns the full map: the requested values plus,
/// for every other option, its default (or else its current value).
/// Options with neither are left out.
pub fn resolve_selection(
    options: &[CatalogOption],
    requested: &BTreeMap<String, String>,
) -> Result<BTreeMap<String, String>, CatalogError> {
    let by_id: BTreeMap<&str, &CatalogOption> =
        options.iter().map(|o| (o.id.as_str(), o)).collect();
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
        let kind = OptionKind::try_from(option.kind).unwrap_or(OptionKind::Unspecified);
        if !fits(option, kind, value) {
            return Err(CatalogError::CatalogBadValue {
                id: id.clone(),
                value: value.clone(),
            });
        }
    }
    let mut out = requested.clone();
    for o in options {
        if out.contains_key(&o.id) {
            continue;
        }
        if let Some(v) = o.default.as_ref().or(o.value.as_ref()) {
            out.insert(o.id.clone(), v.clone());
        }
    }
    Ok(out)
}

/// Whether `value` is allowed for an option of `kind`.
fn fits(option: &CatalogOption, kind: OptionKind, value: &str) -> bool {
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
