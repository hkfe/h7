//! The props each view component takes, as data (`components.json`), and
//! the server's check of a plugin's tree against them before it is sent.
//!
//! The wire node is generic ([`Node`]), so a component's props are not
//! types here: they are a schema. `components.json` is the apigen output
//! for `apis/ui/View.d.luau` (design §12.2); the TUI and the desktop app
//! hold the same data in their `src/view/components.ts`.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;

use super::Node;

/// The component schemas, as JSON.
pub const COMPONENTS_JSON: &str = include_str!("components.json");

/// The most problems [`check`] reports for one tree; it still fixes the
/// rest.
pub const MAX_PROBLEMS: usize = 64;

/// What a prop holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    String,
    Number,
    Boolean,
    /// A theme token: one of [`TOKENS`], never a colour value.
    Token,
    /// Cells, `fill` or `fit`.
    Length,
    /// A motion preset: one of [`PRESETS`]. The server never sends frames
    /// or anim objects.
    Anim,
    /// Key hints: a list of `[key, label]` pairs.
    Keys,
    /// One of the prop's `values`.
    Enum,
    /// A List's or Tree's items: `{id, depth?, heading?, dim?}`. Their
    /// content is the node's children, in the same order.
    Items,
    /// A Tree's open nodes: a map of ids to true or false.
    Open,
    /// A Table's columns: `{key, title?, align?, min?, max?, flex?, drop?}`.
    Columns,
    /// A Table's rows: `{id, cells, glyph?, mark?, depth?, heading?, dim?}`;
    /// a cell, glyph or mark is text or `{node: i}`, child `i`.
    Rows,
    /// Tabs' titles: `{id, title, badge?}`.
    Tabs,
    /// A Select's choices: `{value, label}`.
    Options,
}

/// One prop of a component.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Prop {
    #[serde(rename = "type")]
    pub kind: Kind,
    #[serde(default)]
    pub required: bool,
    #[serde(default)]
    pub values: Vec<String>,
}

/// One component: its own props (the common ones are in [`Schema`]) and
/// whether it takes children.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Component {
    pub children: bool,
    pub props: BTreeMap<String, Prop>,
}

/// `components.json`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Schema {
    pub version: u32,
    /// The props every component takes.
    pub common: BTreeMap<String, Prop>,
    pub components: BTreeMap<String, Component>,
}

/// The schemas, read once. `components.json` is built in and tested to
/// read, so a bad one is a bug: it panics rather than pass every tree.
pub fn schema() -> &'static Schema {
    static SCHEMA: OnceLock<Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| match serde_json::from_str(COMPONENTS_JSON) {
        Ok(schema) => schema,
        Err(e) => panic!("components.json does not read: {e}"),
    })
}

/// What is wrong with one node of a tree: its path of child indices from
/// the root, as in an op, and a plain message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub path: Vec<u32>,
    pub message: String,
}

/// Checks `tree` against the schemas and fixes it in place, so the client
/// gets only props it can read:
///
/// - a prop that is not its component's, or of the wrong type, is removed;
/// - a `null` prop is removed, without a problem (it is no prop);
/// - the children of a component that takes none are removed;
/// - a missing required prop, and a component that is not in the schemas,
///   are reported but left: the client draws such a node's fallback (a
///   required prop of the wrong type is reported as wrong, once).
///
/// Returns at most [`MAX_PROBLEMS`] problems, for the plugin.
pub fn check(tree: &mut Node) -> Vec<Problem> {
    let mut out = Vec::new();
    let mut path = Vec::new();
    walk(tree, &mut path, schema(), &mut out);
    out
}

fn walk(node: &mut Node, path: &mut Vec<u32>, schema: &Schema, out: &mut Vec<Problem>) {
    let mut report = |path: &[u32], message: String| {
        if out.len() < MAX_PROBLEMS {
            out.push(Problem {
                path: path.to_vec(),
                message,
            });
        }
    };
    match schema.components.get(&node.t) {
        None => report(path, format!("`{}`: no such component", short(&node.t))),
        Some(component) => {
            let name = &node.t;
            // A required prop of the wrong type is reported once, as wrong.
            let missing: Vec<&String> = component
                .props
                .iter()
                .filter(|(prop, spec)| {
                    spec.required && node.p.get(*prop).is_none_or(Value::is_null)
                })
                .map(|(prop, _)| prop)
                .collect();
            node.p.retain(|prop, value| {
                if value.is_null() {
                    return false;
                }
                let Some(spec) = component
                    .props
                    .get(prop)
                    .or_else(|| schema.common.get(prop))
                else {
                    report(path, format!("`{name}.{}`: no such prop", short(prop)));
                    return false;
                };
                if fits(spec, value) {
                    return true;
                }
                report(path, format!("`{name}.{prop}`: wants {}", wants(spec)));
                false
            });
            for prop in missing {
                report(path, format!("`{name}.{prop}`: required"));
            }
            if !component.children && !node.c.is_empty() {
                report(path, format!("`{name}`: takes no children"));
                node.c.clear();
            }
        }
    }
    for (i, child) in node.c.iter_mut().enumerate() {
        path.push(i as u32);
        walk(child, path, schema, out);
        path.pop();
    }
}

/// A name from a plugin, cut for a message.
fn short(name: &str) -> String {
    const MOST: usize = 32;
    match name.char_indices().nth(MOST) {
        Some((at, _)) => format!("{}…", &name[..at]),
        None => name.to_string(),
    }
}

/// Whether `value` is what `spec` holds.
pub fn fits(spec: &Prop, value: &Value) -> bool {
    match spec.kind {
        Kind::String => value.is_string(),
        Kind::Number => value.is_number(),
        Kind::Boolean => value.is_boolean(),
        Kind::Token => value.as_str().is_some_and(is_token),
        Kind::Length => {
            value.as_f64().is_some_and(|n| n >= 0.0)
                || matches!(value.as_str(), Some("fill" | "fit"))
        }
        Kind::Anim => value.as_str().is_some_and(is_preset),
        Kind::Keys => value.as_array().is_some_and(|keys| {
            keys.iter().all(|pair| {
                pair.as_array()
                    .is_some_and(|p| (1..=2).contains(&p.len()) && p.iter().all(Value::is_string))
            })
        }),
        Kind::Enum => value
            .as_str()
            .is_some_and(|s| spec.values.iter().any(|v| v == s)),
        Kind::Items => records(
            value,
            &[
                ("id", true, Value::is_string),
                ("depth", false, is_cells),
                ("heading", false, Value::is_boolean),
                ("dim", false, Value::is_boolean),
            ],
        ),
        Kind::Open => value
            .as_object()
            .is_some_and(|open| open.values().all(Value::is_boolean)),
        Kind::Columns => records(
            value,
            &[
                ("key", true, Value::is_string),
                ("title", false, Value::is_string),
                ("align", false, |v| {
                    matches!(v.as_str(), Some("left" | "right"))
                }),
                ("min", false, is_cells),
                ("max", false, is_cells),
                ("flex", false, Value::is_boolean),
                ("drop", false, Value::is_number),
            ],
        ),
        Kind::Rows => records(
            value,
            &[
                ("id", true, Value::is_string),
                ("cells", true, |v| {
                    v.as_object()
                        .is_some_and(|cells| cells.values().all(is_cell))
                }),
                ("glyph", false, is_cell),
                ("mark", false, is_cell),
                ("depth", false, is_cells),
                ("heading", false, Value::is_boolean),
                ("dim", false, Value::is_boolean),
            ],
        ),
        Kind::Tabs => records(
            value,
            &[
                ("id", true, Value::is_string),
                ("title", true, Value::is_string),
                ("badge", false, Value::is_string),
            ],
        ),
        Kind::Options => records(
            value,
            &[
                ("value", true, Value::is_string),
                ("label", true, Value::is_string),
            ],
        ),
    }
}

/// A field of a record: its name, whether it must be there, and what it holds.
type Field = (&'static str, bool, fn(&Value) -> bool);

/// Whether `value` is a list of objects with only `fields`, each of its kind.
fn records(value: &Value, fields: &[Field]) -> bool {
    value.as_array().is_some_and(|items| {
        items.iter().all(|item| {
            item.as_object().is_some_and(|o| {
                o.keys().all(|k| fields.iter().any(|(name, ..)| name == k))
                    && fields
                        .iter()
                        .all(|(name, required, ok)| match o.get(*name) {
                            Some(v) => ok(v),
                            None => !required,
                        })
            })
        })
    })
}

/// Cells: a number, not below 0.
fn is_cells(v: &Value) -> bool {
    v.as_f64().is_some_and(|n| n >= 0.0)
}

/// A Table cell, glyph or mark: text, or `{node: i}`.
fn is_cell(v: &Value) -> bool {
    v.is_string()
        || v.as_object()
            .is_some_and(|o| o.len() == 1 && o.get("node").is_some_and(Value::is_u64))
}

fn wants(spec: &Prop) -> String {
    match spec.kind {
        Kind::String => "a string".into(),
        Kind::Number => "a number".into(),
        Kind::Boolean => "true or false".into(),
        Kind::Token => "a theme token (a palette name such as `accent`)".into(),
        Kind::Length => "cells, `fill` or `fit`".into(),
        Kind::Anim => "a motion preset (such as `pulse`)".into(),
        Kind::Keys => "a list of `[key, label]` pairs".into(),
        Kind::Enum => {
            let values: Vec<String> = spec.values.iter().map(|v| format!("`{v}`")).collect();
            format!("one of {}", values.join(", "))
        }
        Kind::Items => "a list of items `{id, depth?, heading?, dim?}`".into(),
        Kind::Open => "a map of ids to true or false".into(),
        Kind::Columns => "a list of columns `{key, title?, align?, min?, max?, flex?, drop?}`".into(),
        Kind::Rows => {
            "a list of rows `{id, cells, glyph?, mark?, depth?, heading?, dim?}`, each cell text or `{node: i}`".into()
        }
        Kind::Tabs => "a list of tabs `{id, title, badge?}`".into(),
        Kind::Options => "a list of options `{value, label}`".into(),
    }
}

/// The theme tokens, as `Token` in `apis/theme/Theme.d.luau`. Kept by hand
/// until apigen (M1.2) emits it.
pub const TOKENS: &[&str] = &[
    "fg",
    "t0",
    "t0b",
    "t1",
    "t2",
    "t3",
    "t4",
    "hair",
    "faint",
    "cursor",
    "accent",
    "accent_dim",
    "accent_deep",
    "ok",
    "warn",
    "err",
    "err_dim",
    "user_bg",
    "user_mark",
    "user_fg",
    "assistant",
    "strong",
    "code",
    "heading",
    "code_kw",
    "code_str",
    "lnum",
    "tool_text",
    "look",
    "edit",
    "create",
    "run",
    "fail",
    "web",
    "mcp",
    "agent",
    "think",
    "think_txt",
    "plan",
    "add_fg",
    "del_fg",
    "add_bg",
    "del_bg",
    "diff_txt",
    "sel_bg",
    "meter_on",
    "meter_off",
    "agent_band",
    "agent_rail",
    "head_bg",
    "badge_bg",
    "badge_fg",
    "gold",
    "forge_1",
    "forge_2",
    "forge_3",
    "forge_4",
    "forge_light",
];

/// The motion presets, as `Preset` in `apis/theme/Theme.d.luau`. Kept by
/// hand until apigen (M1.2) emits it.
pub const PRESETS: &[&str] = &[
    "spinner",
    "spinner_dots",
    "spinner_line",
    "twinkle",
    "flicker",
    "pulse",
    "ember_sweep",
    "bead",
    "bead_idle",
    "sparkle_text",
    "sparkle_star",
    "fade_in",
    "fade_out",
    "tween",
];

/// A theme token: one of [`TOKENS`].
pub fn is_token(s: &str) -> bool {
    TOKENS.contains(&s)
}

/// A motion preset: one of [`PRESETS`].
pub fn is_preset(s: &str) -> bool {
    PRESETS.contains(&s)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn node(v: Value) -> Node {
        serde_json::from_value(v).unwrap()
    }

    fn messages(problems: &[Problem]) -> Vec<&str> {
        problems.iter().map(|p| p.message.as_str()).collect()
    }

    #[test]
    fn the_schemas_have_waves_a_b_and_c() {
        let names: Vec<&str> = schema().components.keys().map(String::as_str).collect();
        assert_eq!(
            names,
            [
                "Badge",
                "Box",
                "Code",
                "Column",
                "Diff",
                "Form",
                "KeyHint",
                "List",
                "Markdown",
                "NumberField",
                "Progress",
                "Row",
                "Select",
                "Spacer",
                "Spinner",
                "Stack",
                "Table",
                "Tabs",
                "Text",
                "TextField",
                "Time",
                "Toggle",
                "Tree"
            ]
        );
        assert_eq!(schema().version, 1);
        for c in schema().components.values() {
            for p in c.props.values() {
                assert_eq!(p.kind == Kind::Enum, !p.values.is_empty());
            }
        }
    }

    #[test]
    fn a_good_tree_is_left_as_it_is() {
        let good = json!({"t": "Row", "p": {"gap": 1, "width": "fill"}, "c": [
            {"t": "Text", "p": {"text": "main", "color": "accent", "overflow": "clip", "anim": "pulse"}},
            {"t": "Badge", "p": {"text": "dev", "bg": "badge_bg"}},
            {"t": "KeyHint", "p": {"keys": [["enter", "open"], ["esc"]]}},
            {"t": "Time", "p": {"at_ms": 1_700_000_000_000_i64, "format": "ago"}},
            {"t": "Spinner", "p": {"preset": "spinner_dots", "spinning": false}},
            {"t": "Progress", "p": {"progress": 0.5, "label": "50%", "track": "meter_off"}},
            {"t": "Spacer", "p": {"grow": 2}},
        ]});
        let mut tree = node(good.clone());
        assert_eq!(check(&mut tree), []);
        assert_eq!(tree, node(good));
    }

    #[test]
    fn wrong_props_are_removed_and_reported() {
        let mut tree = node(json!({"t": "Text", "p": {
            "text": "x", "color": "#ff0000", "bold": "yes", "overflow": "scroll", "width": -1, "colour": "accent", "dim": null
        }}));
        let problems = check(&mut tree);
        assert_eq!(
            messages(&problems),
            [
                "`Text.bold`: wants true or false",
                "`Text.color`: wants a theme token (a palette name such as `accent`)",
                "`Text.colour`: no such prop",
                "`Text.overflow`: wants one of `wrap`, `clip`, `ellipsis`",
                "`Text.width`: wants cells, `fill` or `fit`",
            ]
        );
        assert_eq!(tree, node(json!({"t": "Text", "p": {"text": "x"}})));
    }

    #[test]
    fn a_missing_required_prop_is_reported_and_the_node_kept() {
        let mut tree = node(
            json!({"t": "Column", "c": [{"t": "Text"}, {"t": "Progress", "p": {"label": "x"}}]}),
        );
        let problems = check(&mut tree);
        assert_eq!(
            messages(&problems),
            ["`Text.text`: required", "`Progress.progress`: required"]
        );
        assert_eq!(problems[0].path, [0]);
        assert_eq!(problems[1].path, [1]);
        assert_eq!(tree.c.len(), 2);
    }

    #[test]
    fn a_leaf_loses_its_children() {
        let mut tree = node(
            json!({"t": "Badge", "p": {"text": "a"}, "c": [{"t": "Text", "p": {"text": "b"}}]}),
        );
        assert_eq!(messages(&check(&mut tree)), ["`Badge`: takes no children"]);
        assert!(tree.c.is_empty());
    }

    #[test]
    fn an_unknown_component_is_reported_and_kept_for_its_fallback() {
        let mut tree = node(json!({"t": "Row", "c": [
            {"t": "Gauge", "p": {"fallback": "70%", "anything": 1}, "c": [{"t": "Text", "p": {"text": 3}}]}
        ]}));
        let problems = check(&mut tree);
        assert_eq!(
            messages(&problems),
            ["`Gauge`: no such component", "`Text.text`: wants a string"]
        );
        assert_eq!(problems[1].path, [0, 0]);
        assert_eq!(tree.c[0].p.len(), 2);
    }

    #[test]
    fn key_hints_are_pairs_of_strings() {
        let keys = &schema().components["KeyHint"].props["keys"];
        assert!(fits(keys, &json!([])));
        assert!(fits(keys, &json!([["q", "quit"], ["?"]])));
        assert!(!fits(keys, &json!([["q", "quit", "now"]])));
        assert!(!fits(keys, &json!([[]])));
        assert!(!fits(keys, &json!([["q", 1]])));
        assert!(!fits(keys, &json!("q quit")));
    }

    #[test]
    fn good_collections_are_left_as_they_are() {
        let good = json!({"t": "Tabs", "p": {"tabs": [{"id": "a", "title": "A", "badge": "3"}], "selected": "a"}, "c": [
            {"t": "Column", "c": [
                {"t": "List", "p": {"items": [{"id": "h", "heading": true}, {"id": "x", "depth": 1, "dim": false}], "selected": "x", "empty": "none"},
                 "c": [{"t": "Text", "p": {"text": "h"}}, {"t": "Text", "p": {"text": "x"}}]},
                {"t": "Tree", "p": {"items": [{"id": "src"}, {"id": "a.rs", "depth": 1}], "open": {"src": true, "b": false}}},
                {"t": "Table", "p": {
                    "columns": [{"key": "name", "title": "Name", "flex": true, "min": 4, "max": 20}, {"key": "age", "align": "right", "drop": 1}],
                    "rows": [{"id": "r", "cells": {"name": "git", "age": {"node": 0}}, "glyph": "●", "mark": {"node": 1}, "depth": 0, "heading": false}],
                    "header": true
                }, "c": [{"t": "Time", "p": {"at_ms": 1}}, {"t": "Text", "p": {"text": "*"}}]},
            ]},
        ]});
        let mut tree = node(good.clone());
        assert_eq!(check(&mut tree), []);
        assert_eq!(tree, node(good));
    }

    #[test]
    fn collection_props_are_records_of_the_right_fields() {
        let prop = |c: &str, p: &str| &schema().components[c].props[p];
        let items = prop("List", "items");
        assert!(fits(items, &json!([])));
        assert!(!fits(items, &json!([{"depth": 1}])));
        assert!(!fits(items, &json!([{"id": 1}])));
        assert!(!fits(items, &json!([{"id": "a", "depth": -1}])));
        assert!(!fits(items, &json!([{"id": "a", "colour": "x"}])));
        assert!(!fits(items, &json!([{"id": "a", "heading": null}])));
        assert!(!fits(items, &json!({"id": "a"})));
        let open = prop("Tree", "open");
        assert!(fits(open, &json!({})));
        assert!(!fits(open, &json!({"a": 1})));
        assert!(!fits(open, &json!(["a"])));
        let columns = prop("Table", "columns");
        assert!(!fits(columns, &json!([{"title": "x"}])));
        assert!(!fits(columns, &json!([{"key": "x", "align": "center"}])));
        assert!(!fits(columns, &json!([{"key": "x", "flex": 1}])));
        let rows = prop("Table", "rows");
        assert!(fits(rows, &json!([{"id": "a", "cells": {}}])));
        assert!(!fits(rows, &json!([{"id": "a"}])));
        assert!(!fits(rows, &json!([{"id": "a", "cells": {"x": 3}}])));
        assert!(!fits(
            rows,
            &json!([{"id": "a", "cells": {"x": {"node": -1}}}])
        ));
        assert!(!fits(
            rows,
            &json!([{"id": "a", "cells": {"x": {"node": 0, "more": 1}}}])
        ));
        assert!(!fits(
            rows,
            &json!([{"id": "a", "cells": {}, "glyph": {"t": "Text"}}])
        ));
        let tabs = prop("Tabs", "tabs");
        assert!(!fits(tabs, &json!([{"id": "a"}])));
        assert!(!fits(tabs, &json!([{"id": "a", "title": "A", "badge": 3}])));
    }

    #[test]
    fn good_content_and_forms_are_left_as_they_are() {
        let good = json!({"t": "Column", "c": [
            {"t": "Markdown", "p": {"text": "# Hi"}},
            {"t": "Code", "p": {"text": "let a = 1", "language": "rust", "line_numbers": true, "start_line": 9}},
            {"t": "Diff", "p": {"patch": "@@ -1 +1 @@\n-a\n+b", "path": "a.rs", "context": 1}},
            {"t": "Form", "p": {"submit_label": "Save"}, "c": [
                {"t": "TextField", "p": {"label": "Name", "value": "", "placeholder": "you", "multiline": false, "help": "h", "error": "e"}},
                {"t": "NumberField", "p": {"label": "Width", "value": 3, "min": 1, "max": 9, "step": 1}},
                {"t": "Toggle", "p": {"label": "On", "value": true}},
                {"t": "Select", "p": {"label": "Theme", "value": "ash", "options": [{"value": "ash", "label": "Ash"}]}},
            ]},
        ]});
        let mut tree = node(good.clone());
        assert_eq!(check(&mut tree), []);
        assert_eq!(tree, node(good));
    }

    #[test]
    fn options_are_values_with_labels() {
        let options = &schema().components["Select"].props["options"];
        assert!(fits(options, &json!([])));
        assert!(fits(options, &json!([{"value": "a", "label": "A"}])));
        assert!(!fits(options, &json!([{"value": "a"}])));
        assert!(!fits(options, &json!([{"value": 1, "label": "A"}])));
        assert!(!fits(
            options,
            &json!([{"value": "a", "label": "A", "help": "x"}])
        ));
        assert!(!fits(options, &json!(["a"])));
        let mut tree =
            node(json!({"t": "Select", "p": {"label": "x", "value": "a", "options": "a,b"}}));
        assert_eq!(
            messages(&check(&mut tree)),
            ["`Select.options`: wants a list of options `{value, label}`"]
        );
    }

    #[test]
    fn fields_take_no_children_and_need_a_label_and_value() {
        let mut tree = node(json!({"t": "Form", "c": [
            {"t": "Toggle", "p": {"label": "x"}, "c": [{"t": "Text", "p": {"text": "y"}}]},
            {"t": "TextField", "p": {"value": 1}},
        ]}));
        assert_eq!(
            messages(&check(&mut tree)),
            [
                "`Toggle.value`: required",
                "`Toggle`: takes no children",
                "`TextField.value`: wants a string",
                "`TextField.label`: required",
            ]
        );
    }

    #[test]
    fn a_bad_collection_prop_is_removed_and_reported() {
        let mut tree = node(json!({"t": "List", "p": {"items": "a,b", "selected": 1}}));
        assert_eq!(
            messages(&check(&mut tree)),
            [
                "`List.items`: wants a list of items `{id, depth?, heading?, dim?}`",
                "`List.selected`: wants a string",
            ]
        );
        assert!(tree.p.is_empty());
    }

    #[test]
    fn tokens_are_palette_names() {
        assert!(is_token("accent"));
        assert!(is_token("t3"));
        assert!(is_token("badge_bg"));
        assert!(!is_token(""));
        assert!(!is_token("#ff0000"));
        assert!(!is_token("Accent"));
        assert!(!is_token("3t"));
        assert!(!is_token("acent"));
        assert!(!is_token("pulse"));
    }

    #[test]
    fn anims_are_preset_names() {
        let mut tree = node(json!({"t": "Column", "c": [
            {"t": "Text", "p": {"text": "a", "anim": "pulse"}},
            {"t": "Text", "p": {"text": "b", "anim": "puls"}},
            {"t": "Text", "p": {"text": "c", "anim": {"kind": "spin", "frames": ["x"]}}},
            {"t": "Spinner", "p": {"preset": "spinner_line"}},
            {"t": "Spinner", "p": {"preset": "accent"}},
        ]}));
        assert_eq!(
            messages(&check(&mut tree)),
            [
                "`Text.anim`: wants a motion preset (such as `pulse`)",
                "`Text.anim`: wants a motion preset (such as `pulse`)",
                "`Spinner.preset`: wants a motion preset (such as `pulse`)",
            ]
        );
        assert_eq!(tree.c[0].p["anim"], "pulse");
        assert_eq!(tree.c[3].p["preset"], "spinner_line");
    }

    #[test]
    fn problems_are_capped_but_every_node_is_fixed() {
        let kids: Vec<Value> = (0..100)
            .map(|_| json!({"t": "Text", "p": {"text": "x", "bold": 1}}))
            .collect();
        let mut tree = node(json!({"t": "Column", "c": kids}));
        assert_eq!(check(&mut tree).len(), MAX_PROBLEMS);
        assert!(tree.c.iter().all(|c| !c.p.contains_key("bold")));
    }

    #[test]
    fn a_long_name_is_cut_in_the_message() {
        let mut tree = node(json!({"t": "x".repeat(100)}));
        let problems = check(&mut tree);
        assert_eq!(
            problems[0].message,
            format!("`{}…`: no such component", "x".repeat(32))
        );
    }
}
