//! A drawn tree, as `helpers.tree` resolved it (`{ t, k, p, c, e, h }`
//! per node), turned into the `UiNode`s of a `Mount` node in pre-order
//! (spec 9.6), with every check and limit. A refused tree is an
//! `h7/bad_argument` that names the mount, the node (by its path) and the
//! field at fault; the mount keeps its last good tree.
//!
//! Fields are read raw (no metamethods), so no Lua runs while a tree is
//! checked.

use std::collections::{BTreeMap, BTreeSet};

use h7_services_api::pb::plugins::{UiComponent, UiItem, UiMotion, UiNode, UiRow, UiSeries};
use mlua::{Table, Value};

use super::MAX_DEPTH;
use crate::error::bad_argument;

/// How many nodes one mount's tree holds.
pub const MAX_NODES: usize = 2048;

/// How many bytes of text one mount's tree holds in all: every string of
/// every node (text, labels, ids, cells, keys).
pub const MAX_MOUNT_TEXT: usize = 128 * 1024;

/// How many list entries one mount's tree holds in all: items, rows,
/// cells, chart values, legend entries and options. Text is bounded by
/// [`MAX_MOUNT_TEXT`]; this bounds what is not text (chart values).
pub const MAX_ENTRIES: usize = 65536;

/// The most rows of a grid, and the most cells in one row.
pub const MAX_GRID: usize = 256;

/// The longest node Key, in bytes.
pub const MAX_KEY: usize = 128;

/// The components `UI` offers (spec 9.6), by their Luau names. On the
/// wire each is a `UiComponent`.
pub const COMPONENTS: [&str; 21] = [
    "Stack", "Row", "Split", "Scroll", "Tabs", "Text", "Markdown", "Code", "Table", "List", "Tree",
    "Progress", "Badge", "Chart", "Grid", "Divider", "Button", "Toggle", "Select", "Input", "Form",
];

/// What a node's `Tone` may be: a meaning, not a colour.
pub const TONES: [&str; 6] = ["normal", "dim", "accent", "ok", "warn", "error"];

/// How a text or badge may move: presets the client runs (`UiMotion`).
pub const MOTIONS: [&str; 4] = ["spin", "pulse", "sweep", "twinkle"];

/// The kinds of chart.
pub const CHARTS: [&str; 3] = ["line", "bar", "sparkline"];

/// A component: its wire value, the props it takes besides `Fallback`,
/// the ones it needs, and whether it takes Children.
struct Shape {
    which: UiComponent,
    takes: &'static [&'static str],
    needs: &'static [&'static str],
    children: bool,
}

fn shape(name: &str) -> Option<Shape> {
    fn s(
        which: UiComponent,
        takes: &'static [&'static str],
        needs: &'static [&'static str],
        children: bool,
    ) -> Shape {
        Shape {
            which,
            takes,
            needs,
            children,
        }
    }
    Some(match name {
        "Stack" => s(UiComponent::Stack, &["Title"], &[], true),
        "Row" => s(UiComponent::Row, &[], &[], true),
        "Split" => s(UiComponent::Split, &["Ratio", "Vertical"], &[], true),
        "Scroll" => s(UiComponent::Scroll, &[], &[], true),
        "Tabs" => s(UiComponent::Tabs, &["Tabs", "Selected"], &["Tabs"], true),
        "Text" => s(
            UiComponent::Text,
            &["Text", "Tone", "Motion"],
            &["Text"],
            false,
        ),
        "Markdown" => s(UiComponent::Markdown, &["Text"], &["Text"], false),
        "Code" => s(UiComponent::Code, &["Text", "Language"], &["Text"], false),
        "Table" => s(
            UiComponent::Table,
            &["Columns", "Rows"],
            &["Columns", "Rows"],
            false,
        ),
        "List" => s(
            UiComponent::List,
            &["Items", "Selected", "OnActivate"],
            &["Items"],
            false,
        ),
        "Tree" => s(
            UiComponent::Tree,
            &["Items", "Selected", "OnActivate"],
            &["Items"],
            false,
        ),
        "Progress" => s(
            UiComponent::Progress,
            &["Value", "Label", "Detail"],
            &["Value"],
            false,
        ),
        "Badge" => s(
            UiComponent::Badge,
            &["Text", "Tone", "Motion"],
            &["Text"],
            false,
        ),
        "Chart" => s(
            UiComponent::Chart,
            &["Kind", "Series"],
            &["Kind", "Series"],
            false,
        ),
        "Grid" => s(
            UiComponent::Grid,
            &["Cells", "Legend", "Pixels"],
            &["Cells"],
            false,
        ),
        "Divider" => s(UiComponent::Divider, &["Text"], &[], false),
        "Button" => s(UiComponent::Button, &["Text", "OnPress"], &["Text"], false),
        "Toggle" => s(
            UiComponent::Toggle,
            &["Label", "Value", "OnChange"],
            &[],
            false,
        ),
        "Select" => s(
            UiComponent::Select,
            &["Label", "Items", "Value", "OnChange"],
            &["Items"],
            false,
        ),
        "Input" => s(
            UiComponent::Input,
            &["Label", "Value", "Placeholder", "Multiline", "OnSubmit"],
            &[],
            false,
        ),
        "Form" => s(
            UiComponent::Form,
            &["Options", "Submit", "OnSubmit"],
            &["Options"],
            false,
        ),
        _ => return None,
    })
}

/// The `UiNode`s of the resolved tree `root` of mount `mount`, in
/// pre-order; none when the Render returned no node.
pub(super) fn nodes(mount: &str, root: &Value) -> mlua::Result<Vec<UiNode>> {
    let mut c = Convert {
        mount,
        nodes: Vec::new(),
        text: 0,
        entries: 0,
    };
    if let Value::Table(t) = root {
        c.node(t, String::new(), 0)?;
    }
    Ok(c.nodes)
}

/// Where a refusal points: the mount, the component and the node's path.
struct At<'a> {
    mount: &'a str,
    name: &'a str,
    path: &'a str,
}

impl At<'_> {
    fn refuse(&self, message: impl std::fmt::Display) -> mlua::Error {
        let node = if self.path.is_empty() {
            "the root".to_string()
        } else {
            format!("node {}", self.path)
        };
        bad_argument(format!(
            "UI:Mount {:?}: UI.{} at {node}: {message}",
            self.mount, self.name
        ))
    }
}

struct Convert<'a> {
    mount: &'a str,
    nodes: Vec<UiNode>,
    text: usize,
    entries: usize,
}

impl Convert<'_> {
    fn node(&mut self, t: &Table, path: String, depth: usize) -> mlua::Result<()> {
        let name = match t.raw_get::<Value>("t")? {
            Value::String(s) => s.to_str()?.to_string(),
            _ => String::new(),
        };
        let at = At {
            mount: self.mount,
            name: &name,
            path: &path,
        };
        let Some(shape) = shape(&name) else {
            return Err(at.refuse(format!(
                "a node is one of the UI components ({})",
                COMPONENTS.join(", ")
            )));
        };
        if depth >= MAX_DEPTH {
            return Err(at.refuse(format!("a tree is at most {MAX_DEPTH} levels deep")));
        }
        if self.nodes.len() >= MAX_NODES {
            return Err(at.refuse(format!("a mount holds at most {MAX_NODES} nodes")));
        }
        let props: Table = t.raw_get("p")?;
        let mut allowed = vec!["Fallback"];
        allowed.extend_from_slice(shape.takes);
        let mut f = record(&at, &props, "the node", &allowed)?;
        for n in shape.needs {
            if !f.contains_key(*n) {
                return Err(at.refuse(format!("it needs {n}")));
            }
        }
        let mut n = UiNode {
            path: path.clone(),
            depth: u32::try_from(depth).unwrap_or(u32::MAX),
            component: shape.which as i32,
            ..UiNode::default()
        };
        n.key = match t.raw_get::<Value>("k")? {
            Value::Nil => String::new(),
            v => {
                let key = self.string(&at, v, "Key")?;
                if key.len() > MAX_KEY {
                    return Err(
                        at.refuse(format!("Key is at most {MAX_KEY} bytes, got {}", key.len()))
                    );
                }
                key
            }
        };
        n.fallback = self.optional(&at, f.remove("Fallback"), "Fallback")?;
        if let Some(events) = t.raw_get::<Option<Table>>("e")? {
            for e in events.sequence_values::<String>() {
                n.events.push(e?);
            }
        }
        self.fill(&at, shape.which, &mut f, &mut n, depth)?;
        let given: bool = t.raw_get::<Option<bool>>("h")?.unwrap_or(false);
        if given && !shape.children {
            return Err(at.refuse("it takes no Children"));
        }
        let kids: Vec<Table> = match t.raw_get::<Option<Table>>("c")? {
            Some(c) => c.sequence_values::<Table>().collect::<mlua::Result<_>>()?,
            None => Vec::new(),
        };
        match shape.which {
            UiComponent::Split if kids.len() != 2 => {
                return Err(at.refuse(format!(
                    "Children holds two nodes, one for each side, got {}",
                    kids.len()
                )));
            }
            UiComponent::Tabs if kids.len() != n.items.len() => {
                return Err(at.refuse(format!(
                    "Children holds one node per tab ({}), got {}",
                    n.items.len(),
                    kids.len()
                )));
            }
            _ => {}
        }
        self.nodes.push(n);
        for (i, kid) in kids.iter().enumerate() {
            let child = if path.is_empty() {
                i.to_string()
            } else {
                format!("{path}.{i}")
            };
            self.node(kid, child, depth + 1)?;
        }
        Ok(())
    }

    /// The fields of `which`, from its props `f` (`Fallback` is gone).
    fn fill(
        &mut self,
        at: &At,
        which: UiComponent,
        f: &mut BTreeMap<String, Value>,
        n: &mut UiNode,
        depth: usize,
    ) -> mlua::Result<()> {
        // A handler prop is `true` here: helpers.luau checked it.
        for h in ["OnPress", "OnChange", "OnActivate", "OnSubmit"] {
            f.remove(h);
        }
        match which {
            UiComponent::Stack => n.title = self.optional(at, f.remove("Title"), "Title")?,
            UiComponent::Split => {
                n.ratio = match f.remove("Ratio") {
                    None => 0.0,
                    Some(v) => self.share(at, v, "Ratio")?,
                };
                n.vertical = flag(at, f.remove("Vertical"), "Vertical")?;
            }
            UiComponent::Tabs => {
                n.items = self.items(at, need(f, "Tabs"), "Tabs", &["Id", "Label"], None)?;
                n.selected = self.optional(at, f.remove("Selected"), "Selected")?;
            }
            UiComponent::Text | UiComponent::Badge => {
                n.text = self.string(at, need(f, "Text"), "Text")?;
                n.tone = self.tone(at, f.remove("Tone"), "Tone")?;
                n.motion = match self.motion(at, f.remove("Motion"))? {
                    UiMotion::Unspecified => None,
                    m => Some(m as i32),
                };
            }
            UiComponent::Markdown => n.text = self.string(at, need(f, "Text"), "Text")?,
            UiComponent::Code => {
                n.text = self.string(at, need(f, "Text"), "Text")?;
                n.language = self.optional(at, f.remove("Language"), "Language")?;
            }
            UiComponent::Table => {
                for (i, c) in self
                    .list(at, need(f, "Columns"), "Columns")?
                    .into_iter()
                    .enumerate()
                {
                    n.columns
                        .push(self.string(at, c, &format!("Columns[{}]", i + 1))?);
                }
                for (i, row) in self
                    .list(at, need(f, "Rows"), "Rows")?
                    .into_iter()
                    .enumerate()
                {
                    let field = format!("Rows[{}]", i + 1);
                    let row = self.list(at, row, &field)?;
                    if row.len() != n.columns.len() {
                        return Err(at.refuse(format!(
                            "{field} has {} cells; each row has one cell per column ({})",
                            row.len(),
                            n.columns.len()
                        )));
                    }
                    let mut cells = Vec::with_capacity(row.len());
                    for (j, cell) in row.into_iter().enumerate() {
                        cells.push(self.string(at, cell, &format!("{field}[{}]", j + 1))?);
                    }
                    n.rows.push(UiRow { cells });
                }
            }
            UiComponent::List => {
                n.items = self.items(
                    at,
                    need(f, "Items"),
                    "Items",
                    &["Id", "Label", "Detail", "Tone"],
                    None,
                )?;
                n.selected = self.optional(at, f.remove("Selected"), "Selected")?;
            }
            UiComponent::Tree => {
                n.items = self.items(
                    at,
                    need(f, "Items"),
                    "Items",
                    &["Id", "Label", "Detail", "Tone", "Children"],
                    Some(depth),
                )?;
                n.selected = self.optional(at, f.remove("Selected"), "Selected")?;
            }
            UiComponent::Progress => {
                n.value = self.share(at, need(f, "Value"), "Value")?;
                n.label = self.optional(at, f.remove("Label"), "Label")?;
                n.detail = self.optional(at, f.remove("Detail"), "Detail")?;
            }
            UiComponent::Chart => {
                let kind = self.string(at, need(f, "Kind"), "Kind")?;
                if !CHARTS.contains(&kind.as_str()) {
                    return Err(at.refuse(format!(
                        "Kind is one of {}, got {kind:?}",
                        CHARTS.join(", ")
                    )));
                }
                n.chart = kind;
                for (i, s) in self
                    .list(at, need(f, "Series"), "Series")?
                    .into_iter()
                    .enumerate()
                {
                    let field = format!("Series[{}]", i + 1);
                    let mut g = record_of(at, s, &field, &["Label", "Values"])?;
                    let label = self.optional(at, g.remove("Label"), &format!("{field}.Label"))?;
                    let values_at = format!("{field}.Values");
                    let Some(values) = g.remove("Values") else {
                        return Err(at.refuse(format!("{field} needs Values")));
                    };
                    let mut out = Vec::new();
                    for (j, v) in self.list(at, values, &values_at)?.into_iter().enumerate() {
                        out.push(number(at, v, &format!("{values_at}[{}]", j + 1))?);
                    }
                    n.series.push(UiSeries { label, values: out });
                }
            }
            UiComponent::Grid => self.grid(at, f, n)?,
            UiComponent::Divider => n.text = self.optional(at, f.remove("Text"), "Text")?,
            UiComponent::Button => n.text = self.string(at, need(f, "Text"), "Text")?,
            UiComponent::Toggle => {
                n.label = self.optional(at, f.remove("Label"), "Label")?;
                n.on = flag(at, f.remove("Value"), "Value")?;
            }
            UiComponent::Select => {
                n.label = self.optional(at, f.remove("Label"), "Label")?;
                n.items = self.items(at, need(f, "Items"), "Items", &["Id", "Label"], None)?;
                n.selected = self.optional(at, f.remove("Value"), "Value")?;
            }
            UiComponent::Input => {
                n.label = self.optional(at, f.remove("Label"), "Label")?;
                n.text = self.optional(at, f.remove("Value"), "Value")?;
                n.placeholder = self.optional(at, f.remove("Placeholder"), "Placeholder")?;
                n.multiline = flag(at, f.remove("Multiline"), "Multiline")?;
            }
            UiComponent::Form => {
                for (i, o) in self
                    .list(at, need(f, "Options"), "Options")?
                    .into_iter()
                    .enumerate()
                {
                    let field = format!("Options[{}]", i + 1);
                    let o = self.string(at, o, &field)?;
                    if o.is_empty() {
                        return Err(at.refuse(format!("{field} is an Option id, got \"\"")));
                    }
                    n.options.push(o);
                }
                n.submit = self.optional(at, f.remove("Submit"), "Submit")?;
            }
            UiComponent::Row | UiComponent::Scroll | UiComponent::Unspecified => {}
        }
        Ok(())
    }

    fn grid(
        &mut self,
        at: &At,
        f: &mut BTreeMap<String, Value>,
        n: &mut UiNode,
    ) -> mlua::Result<()> {
        let rows = self.list(at, need(f, "Cells"), "Cells")?;
        if rows.len() > MAX_GRID {
            return Err(at.refuse(format!(
                "Cells holds at most {MAX_GRID} rows, got {}",
                rows.len()
            )));
        }
        for (i, row) in rows.into_iter().enumerate() {
            let field = format!("Cells[{}]", i + 1);
            let row = self.string(at, row, &field)?;
            let width = row.chars().count();
            if width > MAX_GRID {
                return Err(at.refuse(format!(
                    "{field} holds at most {MAX_GRID} cells, got {width}"
                )));
            }
            self.take(at, width)?;
            n.cells.push(row);
        }
        if let Some(legend) = f.remove("Legend") {
            let ty = legend.type_name();
            let Value::Table(legend) = legend else {
                return Err(at.refuse(format!(
                    "Legend maps a character to a tone, {{ [\"#\"] = \"accent\" }}, got {ty}"
                )));
            };
            let mut tones = BTreeMap::new();
            for pair in legend.pairs::<Value, Value>() {
                let (k, v) = pair?;
                let ch = match &k {
                    Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
                    _ => None,
                };
                let Some(ch) = ch.filter(|c| c.chars().count() == 1) else {
                    return Err(at.refuse(format!(
                        "Legend's keys are one character each, got a {}",
                        k.type_name()
                    )));
                };
                let tone = self.tone(at, Some(v), &format!("Legend[{ch:?}]"))?;
                self.take(at, 1)?;
                self.count(at, ch.len())?;
                tones.insert(ch, tone);
            }
            n.legend = tones
                .into_iter()
                .map(|(id, tone)| UiItem {
                    id,
                    tone,
                    ..UiItem::default()
                })
                .collect();
        }
        n.pixels = flag(at, f.remove("Pixels"), "Pixels")?;
        Ok(())
    }

    /// The entries of a list, tree, tabs or select node: records with an
    /// `Id` and a `Label` (and `Detail` and `Tone` where `takes` has
    /// them), each Id once. With `tree` (the node's depth), `Children`
    /// nest, flattened in order with their depth.
    fn items(
        &mut self,
        at: &At,
        list: Value,
        field: &str,
        takes: &[&str],
        tree: Option<usize>,
    ) -> mlua::Result<Vec<UiItem>> {
        let mut out = Vec::new();
        let mut ids = BTreeSet::new();
        self.walk(at, list, field, takes, tree, 0, &mut ids, &mut out)?;
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    fn walk(
        &mut self,
        at: &At,
        list: Value,
        field: &str,
        takes: &[&str],
        tree: Option<usize>,
        level: u32,
        ids: &mut BTreeSet<String>,
        out: &mut Vec<UiItem>,
    ) -> mlua::Result<()> {
        if let Some(depth) = tree
            && depth + level as usize >= MAX_DEPTH
        {
            return Err(at.refuse(format!(
                "{field}: a tree is at most {MAX_DEPTH} levels deep"
            )));
        }
        for (i, item) in self.list(at, list, field)?.into_iter().enumerate() {
            let here = format!("{field}[{}]", i + 1);
            let mut g = record_of(at, item, &here, takes)?;
            let Some(id) = g.remove("Id") else {
                return Err(at.refuse(format!("{here} needs Id")));
            };
            let id = self.string(at, id, &format!("{here}.Id"))?;
            if !ids.insert(id.clone()) {
                return Err(at.refuse(format!(
                    "{here}.Id {id:?} is used twice; each Id is unique in its node"
                )));
            }
            let label = self.optional(at, g.remove("Label"), &format!("{here}.Label"))?;
            let detail = self.optional(at, g.remove("Detail"), &format!("{here}.Detail"))?;
            let tone = self.tone(at, g.remove("Tone"), &format!("{here}.Tone"))?;
            out.push(UiItem {
                id,
                label,
                detail,
                depth: level,
                tone,
            });
            if let Some(children) = g.remove("Children") {
                self.walk(
                    at,
                    children,
                    &format!("{here}.Children"),
                    takes,
                    tree,
                    level + 1,
                    ids,
                    out,
                )?;
            }
        }
        Ok(())
    }

    /// A list: a table with keys 1 to n only. Its entries count against
    /// [`MAX_ENTRIES`].
    fn list(&mut self, at: &At, value: Value, field: &str) -> mlua::Result<Vec<Value>> {
        let ty = value.type_name();
        let Value::Table(t) = value else {
            return Err(at.refuse(format!("{field} is a list, got {ty}")));
        };
        let n = t.raw_len();
        self.take(at, n)?;
        let mut seen = 0;
        for pair in t.pairs::<Value, Value>() {
            pair?;
            seen += 1;
            if seen > n {
                return Err(at.refuse(format!("{field} is a list: keys 1 to {n} only")));
            }
        }
        (1..=n).map(|i| t.raw_get::<Value>(i)).collect()
    }

    fn take(&mut self, at: &At, n: usize) -> mlua::Result<()> {
        self.entries = self.entries.saturating_add(n);
        if self.entries > MAX_ENTRIES {
            return Err(at.refuse(format!(
                "a mount holds at most {MAX_ENTRIES} list entries in all"
            )));
        }
        Ok(())
    }

    fn count(&mut self, at: &At, bytes: usize) -> mlua::Result<()> {
        self.text = self.text.saturating_add(bytes);
        if self.text > MAX_MOUNT_TEXT {
            return Err(at.refuse(format!(
                "a mount holds at most {MAX_MOUNT_TEXT} bytes of text in all"
            )));
        }
        Ok(())
    }

    /// A string field (a number is written as Luau would), counted
    /// against [`MAX_MOUNT_TEXT`].
    fn string(&mut self, at: &At, value: Value, field: &str) -> mlua::Result<String> {
        let s = match value {
            Value::String(s) => s
                .to_str()
                .map_err(|_| at.refuse(format!("{field} is not UTF-8")))?
                .to_string(),
            Value::Integer(i) => i.to_string(),
            Value::Number(x) if x.is_finite() && x.fract() == 0.0 && x.abs() < 1e15 => {
                format!("{}", x as i64)
            }
            Value::Number(x) => format!("{x}"),
            other => {
                return Err(at.refuse(format!("{field} is a string, got {}", other.type_name())));
            }
        };
        self.count(at, s.len())?;
        Ok(s)
    }

    /// An optional string field: "" when it is not set.
    fn optional(&mut self, at: &At, value: Option<Value>, field: &str) -> mlua::Result<String> {
        match value {
            None | Some(Value::Nil) => Ok(String::new()),
            Some(v) => self.string(at, v, field),
        }
    }

    /// An optional tone: "" (normal) when it is not set.
    fn tone(&mut self, at: &At, value: Option<Value>, field: &str) -> mlua::Result<String> {
        let tone = self.optional(at, value, field)?;
        if !tone.is_empty() && !TONES.contains(&tone.as_str()) {
            return Err(at.refuse(format!(
                "{field} is one of {}, got {tone:?}",
                TONES.join(", ")
            )));
        }
        Ok(tone)
    }

    /// An optional motion preset: unspecified (still) when it is not set.
    fn motion(&mut self, at: &At, value: Option<Value>) -> mlua::Result<UiMotion> {
        let name = self.optional(at, value, "Motion")?;
        Ok(match name.as_str() {
            "" => UiMotion::Unspecified,
            "spin" => UiMotion::Spin,
            "pulse" => UiMotion::Pulse,
            "sweep" => UiMotion::Sweep,
            "twinkle" => UiMotion::Twinkle,
            _ => {
                return Err(at.refuse(format!(
                    "Motion is one of {}, got {name:?}",
                    MOTIONS.join(", ")
                )));
            }
        })
    }

    /// A number from 0 to 1.
    fn share(&mut self, at: &At, value: Value, field: &str) -> mlua::Result<f64> {
        let x = number(at, value, field)?;
        if !(0.0..=1.0).contains(&x) {
            return Err(at.refuse(format!("{field} is a number from 0 to 1, got {x}")));
        }
        Ok(x)
    }
}

/// A field the node needs; [`Convert::node`] checked that it is there.
fn need(f: &mut BTreeMap<String, Value>, name: &str) -> Value {
    f.remove(name).unwrap_or(Value::Nil)
}

/// A finite number.
fn number(at: &At, value: Value, field: &str) -> mlua::Result<f64> {
    let x = match value {
        Value::Integer(i) => i as f64,
        Value::Number(x) => x,
        other => {
            return Err(at.refuse(format!("{field} is a number, got {}", other.type_name())));
        }
    };
    if !x.is_finite() {
        return Err(at.refuse(format!("{field} is a finite number, got {x}")));
    }
    Ok(x)
}

/// An optional boolean: false when it is not set.
fn flag(at: &At, value: Option<Value>, field: &str) -> mlua::Result<bool> {
    match value {
        None | Some(Value::Nil) => Ok(false),
        Some(Value::Boolean(b)) => Ok(b),
        Some(other) => Err(at.refuse(format!(
            "{field} is true or false, got {}",
            other.type_name()
        ))),
    }
}

/// A record `value` with only named fields from `allowed`.
fn record_of(
    at: &At,
    value: Value,
    field: &str,
    allowed: &[&str],
) -> mlua::Result<BTreeMap<String, Value>> {
    let ty = value.type_name();
    let Value::Table(t) = value else {
        return Err(at.refuse(format!(
            "{field} is a table {{ {} }}, got {ty}",
            allowed.join(", ")
        )));
    };
    record(at, &t, field, allowed)
}

/// A record's fields, by name. A key that is not a string in `allowed`
/// is refused; nil fields do not appear.
fn record(
    at: &At,
    t: &Table,
    what: &str,
    allowed: &[&str],
) -> mlua::Result<BTreeMap<String, Value>> {
    let mut out = BTreeMap::new();
    for pair in t.pairs::<Value, Value>() {
        let (key, value) = pair?;
        let name = match &key {
            Value::String(s) => s.to_str().ok().map(|s| s.to_string()),
            _ => None,
        };
        match name {
            Some(name) if allowed.contains(&name.as_str()) => {
                out.insert(name, value);
            }
            Some(name) => {
                return Err(at.refuse(format!(
                    "{what} has no field {name}; it takes {}",
                    allowed.join(", ")
                )));
            }
            None => {
                return Err(at.refuse(format!(
                    "{what} has only named fields ({}), got a {} key",
                    allowed.join(", "),
                    key.type_name()
                )));
            }
        }
    }
    Ok(out)
}
