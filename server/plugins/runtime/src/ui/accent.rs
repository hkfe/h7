//! Plugin accents (spec 9.6): `UI:Palette(id, { Label, Colors })`,
//! `UI:Words(id, { Label, Words })` and `UI:RemoveAccent(id)`.
//!
//! An accent is a named palette or a set of working-line words the person
//! can pick in a client. Palettes give colours only per tone, as
//! `#rrggbb`. Like panels, an accent is set whole, checked in Rust before
//! anything is posted, and posted as [`Outgoing::Accent`] only when it
//! differs from the last one sent for its id. Palettes and words share
//! one set of ids: each is the `Accent` node at `plugin/<name>/accent/<id>`.

use std::collections::BTreeMap;

use h7_services_api::pb::plugins::{AccentKind, UiColor};
use mlua::{Lua, Table, Value};

use super::{MAX_NAME, MAX_TITLE, ensure, valid_id};
use crate::error::bad_argument;
use crate::outbox::{AccentOut, Outbox, Outgoing};

/// How many accents one plugin offers at once (a replaced id counts once).
pub const MAX_ACCENTS: usize = 16;

/// The tones a palette gives colours for, in the order they are sent.
pub const COLOR_TONES: [&str; 8] = [
    "normal", "dim", "accent", "ok", "warn", "error", "bg", "border",
];

/// How many words one words accent holds.
pub const MAX_WORDS: usize = 64;

fn refused(method: &str, message: impl std::fmt::Display) -> mlua::Error {
    bad_argument(format!("UI:{method}: {message}"))
}

/// An accent id: one address segment.
fn accent_id(id: Value, method: &str) -> mlua::Result<String> {
    let id = match id {
        Value::String(s) => s.to_str()?.to_string(),
        other => {
            return Err(refused(
                method,
                format!("the id is a string, got {}", other.type_name()),
            ));
        }
    };
    if !valid_id(&id) || id == "." || id == ".." {
        return Err(refused(
            method,
            format!("the id is one address segment (A-Z a-z 0-9 - _ . ~), got {id:?}"),
        ));
    }
    Ok(id)
}

/// The named fields of `spec`, each one of `allowed`.
fn fields(method: &str, spec: &Table, allowed: &[&str]) -> mlua::Result<BTreeMap<String, Value>> {
    let mut out = BTreeMap::new();
    for pair in spec.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let name = match &key {
            Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
            _ => None,
        };
        match name {
            Some(name) if allowed.contains(&name.as_str()) => {
                out.insert(name, value);
            }
            _ => {
                return Err(refused(
                    method,
                    format!("it takes only {}", allowed.join(" and ")),
                ));
            }
        }
    }
    Ok(out)
}

/// A string of 1 to `max` bytes.
fn text(method: &str, value: Option<Value>, field: &str, max: usize) -> mlua::Result<String> {
    let s = match value {
        Some(Value::String(s)) => s
            .to_str()
            .map_err(|_| refused(method, format!("{field} is not UTF-8")))?
            .to_string(),
        None | Some(Value::Nil) => return Err(refused(method, format!("it needs {field}"))),
        Some(other) => {
            return Err(refused(
                method,
                format!("{field} is a string, got {}", other.type_name()),
            ));
        }
    };
    if s.is_empty() || s.len() > max {
        return Err(refused(
            method,
            format!("{field} is 1 to {max} bytes, got {}", s.len()),
        ));
    }
    Ok(s)
}

/// `#rrggbb`, in lower case.
fn color(method: &str, value: Value, field: &str) -> mlua::Result<String> {
    let s = match &value {
        Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
        _ => None,
    };
    match s {
        Some(s)
            if s.len() == 7
                && s.starts_with('#')
                && s[1..].bytes().all(|b| b.is_ascii_hexdigit()) =>
        {
            Ok(s.to_ascii_lowercase())
        }
        Some(s) => Err(refused(
            method,
            format!("{field} is a colour as #rrggbb, got {s:?}"),
        )),
        None => Err(refused(
            method,
            format!("{field} is a colour as #rrggbb, got {}", value.type_name()),
        )),
    }
}

/// `UI:Palette(id, { Label, Colors })`.
pub(super) fn palette(lua: &Lua, id: Value, spec: Value) -> mlua::Result<()> {
    const M: &str = "Palette";
    let id = accent_id(id, M)?;
    let Value::Table(spec) = spec else {
        return Err(refused(
            M,
            "it takes an id and a table: UI:Palette(\"id\", { Label = ..., Colors = { accent = \"#rrggbb\" } })",
        ));
    };
    let mut f = fields(M, &spec, &["Label", "Colors"])?;
    let label = text(M, f.remove("Label"), "Label", MAX_TITLE)?;
    let Some(Value::Table(given)) = f.remove("Colors") else {
        return Err(refused(
            M,
            format!(
                "Colors is a table from tone to #rrggbb; the tones are {}",
                COLOR_TONES.join(", ")
            ),
        ));
    };
    let mut by_tone = BTreeMap::new();
    for pair in given.pairs::<Value, Value>() {
        let (k, v) = pair?;
        let tone = match &k {
            Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
            _ => None,
        };
        let tone = match tone {
            Some(t) if COLOR_TONES.contains(&t.as_str()) => t,
            other => {
                let got =
                    other.map_or_else(|| format!("a {} key", k.type_name()), |t| format!("{t:?}"));
                return Err(refused(
                    M,
                    format!(
                        "Colors has a colour for a tone only ({}), got {got}",
                        COLOR_TONES.join(", ")
                    ),
                ));
            }
        };
        let c = color(M, v, &format!("Colors.{tone}"))?;
        by_tone.insert(tone, c);
    }
    if by_tone.is_empty() {
        return Err(refused(M, "Colors gives at least one colour"));
    }
    let colors = COLOR_TONES
        .iter()
        .filter_map(|tone| {
            by_tone.get(*tone).map(|c| UiColor {
                tone: (*tone).to_string(),
                color: c.clone(),
            })
        })
        .collect();
    set(
        lua,
        M,
        id,
        AccentOut {
            kind: AccentKind::Palette,
            label,
            colors,
            words: Vec::new(),
        },
    )
}

/// `UI:Words(id, { Label, Words })`.
pub(super) fn words(lua: &Lua, id: Value, spec: Value) -> mlua::Result<()> {
    const M: &str = "Words";
    let id = accent_id(id, M)?;
    let Value::Table(spec) = spec else {
        return Err(refused(
            M,
            "it takes an id and a table: UI:Words(\"id\", { Label = ..., Words = { ... } })",
        ));
    };
    let mut f = fields(M, &spec, &["Label", "Words"])?;
    let label = text(M, f.remove("Label"), "Label", MAX_TITLE)?;
    let Some(Value::Table(list)) = f.remove("Words") else {
        return Err(refused(M, "Words is a list of words"));
    };
    let n = list.raw_len();
    if n == 0 || n > MAX_WORDS {
        return Err(refused(
            M,
            format!("Words holds 1 to {MAX_WORDS} words, got {n}"),
        ));
    }
    if list.pairs::<Value, Value>().count() != n {
        return Err(refused(M, format!("Words is a list: keys 1 to {n} only")));
    }
    let mut words = Vec::with_capacity(n);
    for i in 1..=n {
        let w: Value = list.raw_get(i)?;
        words.push(text(M, Some(w), &format!("Words[{i}]"), MAX_NAME)?);
    }
    set(
        lua,
        M,
        id,
        AccentOut {
            kind: AccentKind::Words,
            label,
            colors: Vec::new(),
            words,
        },
    )
}

/// Posts `accent` when it differs from the last one sent for `id`.
fn set(lua: &Lua, method: &str, id: String, accent: AccentOut) -> mlua::Result<()> {
    let ui = ensure(lua)?;
    {
        let accents = ui.accents.borrow();
        match accents.get(&id) {
            Some(last) if *last == accent => return Ok(()),
            None if accents.len() >= MAX_ACCENTS => {
                return Err(refused(
                    method,
                    format!("a plugin has at most {MAX_ACCENTS} accents; remove one first"),
                ));
            }
            _ => {}
        }
    }
    Outbox::post(
        lua,
        Outgoing::Accent {
            id: id.clone(),
            accent: Some(Box::new(accent.clone())),
        },
    )?;
    ui.accents.borrow_mut().insert(id, accent);
    Ok(())
}

/// `UI:RemoveAccent(id)`: posts the removal of an accent that was sent.
/// An id with no accent does nothing.
pub(super) fn remove(lua: &Lua, id: Value) -> mlua::Result<()> {
    let id = accent_id(id, "RemoveAccent")?;
    let ui = ensure(lua)?;
    if !ui.accents.borrow().contains_key(&id) {
        return Ok(());
    }
    Outbox::post(
        lua,
        Outgoing::Accent {
            id: id.clone(),
            accent: None,
        },
    )?;
    ui.accents.borrow_mut().remove(&id);
    Ok(())
}
