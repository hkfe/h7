//! The input-schema check, ported from 0.5's tool registry
//! (`h7-server/src/mcp/registry.rs`). Every tool's schema reaches agents
//! through one shared MCP server, so one bad schema would break every H7
//! tool: the whole schema is checked, not only its root.

use std::collections::{HashMap, HashSet};

use serde_json::Value;

use crate::MAX_SCHEMA;

/// Why a schema is refused. It becomes the `why` of `h7/tools_bad_tool`,
/// the coded error the caller gets; the text is for the tool's author.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Refused(pub(crate) &'static str);

pub(crate) const TOO_BIG: Refused = Refused("its input schema is over 16 KiB");
pub(crate) const NOT_JSON: Refused = Refused("its input schema is not JSON");
pub(crate) const NOT_OBJECT: Refused =
    Refused("its input schema must be an object with \"type\": \"object\"");
pub(crate) const MALFORMED: Refused = Refused(
    "its input schema is malformed: check type, properties, items, required and enum at every level",
);

/// Checks a tool's input schema, given as JSON text, and returns it in
/// canonical form: no spaces, every object's keys sorted, and a key given
/// twice kept once (the last, as the check saw it). What is stored is
/// what was checked, whatever parser reads it later.
pub(crate) fn check(schema_json: &str) -> Result<String, Refused> {
    // Size first, so the checks below never parse or walk a huge schema.
    if schema_json.len() > MAX_SCHEMA {
        return Err(TOO_BIG);
    }
    let schema: Value = serde_json::from_str(schema_json).map_err(|_| NOT_JSON)?;
    let object = schema.as_object();
    if object.and_then(|o| o.get("type")).and_then(Value::as_str) != Some("object") {
        return Err(NOT_OBJECT);
    }
    if !envelope_ok(&schema) || !schema_ok(&schema) {
        return Err(MALFORMED);
    }
    serde_json::to_string(&canonical(schema)).map_err(|_| NOT_JSON)
}

/// `value` with every object's keys in sorted order. Built by inserting
/// in order, so it holds with and without serde_json's `preserve_order`.
/// The depth is bounded: the check refused anything nested deeper than
/// [`MAX_DEPTH`] schemas, and serde_json refuses deep JSON when parsing.
fn canonical(value: Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut entries: Vec<(String, Value)> = map.into_iter().collect();
            entries.sort_by(|a, b| a.0.cmp(&b.0));
            Value::Object(
                entries
                    .into_iter()
                    .map(|(k, v)| (k, canonical(v)))
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(items.into_iter().map(canonical).collect()),
        other => other,
    }
}

/// What MCP and the Messages API ask of `inputSchema`, beyond JSON
/// Schema: a string `$schema`, an object (not `true` or `false`) for each
/// property, and no `anyOf`, `oneOf` or `allOf` at the root.
fn envelope_ok(schema: &Value) -> bool {
    let Some(object) = schema.as_object() else {
        return false;
    };
    !["anyOf", "oneOf", "allOf"]
        .iter()
        .any(|key| object.contains_key(*key))
        && object.get("$schema").is_none_or(Value::is_string)
        && object.get("properties").is_none_or(|p| {
            p.as_object()
                .is_some_and(|m| m.values().all(Value::is_object))
        })
}

/// Nesting allowed in a schema.
const MAX_DEPTH: usize = 32;

/// Whether `schema` uses the 2020-12 keywords correctly, at every depth.
/// Keywords not in 2020-12 or older drafts are left alone. Each `$ref`,
/// `$dynamicRef` and `$recursiveRef` (only `#`) must point at a part of the schema
/// that was checked as a schema (see [`Walk::resolve`]), and following refs
/// must always move into the instance: see [`acyclic`].
fn schema_ok(schema: &Value) -> bool {
    let mut walk = Walk::default();
    if !walk.schema(schema, "", 0) {
        return false;
    }
    let mut edges = std::mem::take(&mut walk.same);
    for (from, reference) in &walk.refs {
        let Some(to) = walk.resolve(reference) else {
            return false;
        };
        edges.push((from.clone(), to));
    }
    acyclic(&edges)
}

/// What checking a schema found: the JSON pointer of every value checked
/// as a schema, the anchors those declare, the refs to resolve once the
/// walk is done (a `#` ref checked on the spot would recurse), and the
/// schemas each one applies to the same instance.
#[derive(Default)]
struct Walk {
    schemas: HashSet<String>,
    /// Anchor name to the pointer of the schema that declares it.
    anchors: HashMap<String, String>,
    /// `(where, ref)` for each `$ref`, `$dynamicRef` and `$recursiveRef`.
    refs: Vec<(String, String)>,
    /// `(from, to)`: `from` applies `to` to the same instance, through
    /// `allOf`, `anyOf`, `oneOf`, `not`, `if`, `then`, `else`,
    /// `dependentSchemas` or `dependencies`.
    same: Vec<(String, String)>,
}

impl Walk {
    /// Checks `schema`, found at the JSON pointer `at`.
    fn schema(&mut self, schema: &Value, at: &str, depth: usize) -> bool {
        if depth > MAX_DEPTH {
            return false;
        }
        if !schema.is_boolean() && !schema.is_object() {
            return false;
        }
        self.schemas.insert(at.to_owned());
        let Some(object) = schema.as_object() else {
            return true;
        };
        object.iter().all(|(key, value)| {
            let child = format!("{at}/{}", pointer_token(key));
            match key.as_str() {
                "type" => type_ok(value),
                "properties" | "patternProperties" | "$defs" | "definitions"
                | "dependentSchemas" => value.as_object().is_some_and(|m| {
                    m.iter().all(|(k, v)| {
                        let to = format!("{child}/{}", pointer_token(k));
                        if key == "dependentSchemas" {
                            self.same.push((at.to_owned(), to.clone()));
                        }
                        self.schema(v, &to, depth + 1)
                    })
                }),
                "not" | "if" | "then" | "else" => {
                    self.same.push((at.to_owned(), child.clone()));
                    self.schema(value, &child, depth + 1)
                }
                // 2020-12, MCP's default dialect, has no tuple form of `items`.
                "items"
                | "additionalProperties"
                | "contains"
                | "propertyNames"
                | "additionalItems"
                | "unevaluatedProperties"
                | "unevaluatedItems"
                | "contentSchema" => self.schema(value, &child, depth + 1),
                "prefixItems" | "anyOf" | "oneOf" | "allOf" => value.as_array().is_some_and(|a| {
                    !a.is_empty()
                        && a.iter().enumerate().all(|(i, v)| {
                            let to = format!("{child}/{i}");
                            if key != "prefixItems" {
                                self.same.push((at.to_owned(), to.clone()));
                            }
                            self.schema(v, &to, depth + 1)
                        })
                }),
                "required" => distinct_strings(value),
                "dependentRequired" => value
                    .as_object()
                    .is_some_and(|m| m.values().all(distinct_strings)),
                // Older drafts: each value is a schema or a list of names.
                "dependencies" => value.as_object().is_some_and(|m| {
                    m.iter().all(|(k, v)| {
                        if distinct_strings(v) {
                            return true;
                        }
                        let to = format!("{child}/{}", pointer_token(k));
                        self.same.push((at.to_owned(), to.clone()));
                        self.schema(v, &to, depth + 1)
                    })
                }),
                "enum" => value.is_array(),
                "$ref" | "$dynamicRef" => value.as_str().is_some_and(|r| {
                    self.refs.push((at.to_owned(), r.to_owned()));
                    true
                }),
                // `$recursiveRef` (2019-09) must be `#`: validators ignore
                // its value and, with no nested `$id`, always land on `#`.
                "$recursiveRef" => {
                    value.as_str() == Some("#") && {
                        self.refs.push((at.to_owned(), "#".to_owned()));
                        true
                    }
                }
                // A name may be declared once; `$anchor` and
                // `$dynamicAnchor` on one schema may share it.
                "$anchor" | "$dynamicAnchor" => value.as_str().is_some_and(|a| {
                    anchor_ok(a)
                        && *self
                            .anchors
                            .entry(a.to_owned())
                            .or_insert_with(|| at.to_owned())
                            == at
                }),
                // A nested `$id` would move where its refs resolve, and an
                // `$id` may not have a fragment.
                "$id" => {
                    depth == 0
                        && value
                            .as_str()
                            .is_some_and(|id| id.split_once('#').is_none_or(|(_, f)| f.is_empty()))
                }
                "title" | "description" | "pattern" | "format" | "$schema" | "$comment"
                | "contentEncoding" | "contentMediaType" => value.is_string(),
                "readOnly" | "writeOnly" | "deprecated" | "$recursiveAnchor" => value.is_boolean(),
                "examples" => value.is_array(),
                "$vocabulary" => value
                    .as_object()
                    .is_some_and(|m| m.values().all(Value::is_boolean)),
                "minimum" | "maximum" | "exclusiveMinimum" | "exclusiveMaximum" => {
                    value.is_number()
                }
                "multipleOf" => value.as_f64().is_some_and(|n| n > 0.0),
                "minLength" | "maxLength" | "minItems" | "maxItems" | "minProperties"
                | "maxProperties" | "minContains" | "maxContains" => count_ok(value),
                "uniqueItems" => value.is_boolean(),
                _ => true,
            }
        })
    }

    /// The pointer of the checked schema `reference` points at: `#`, a JSON
    /// pointer such as `#/$defs/path`, or `#name` for an `$anchor` or
    /// `$dynamicAnchor`. Nothing outside the schema can be fetched, and a
    /// ref that points nowhere breaks the schema for every H7 tool.
    fn resolve(&self, reference: &str) -> Option<String> {
        let fragment = reference.strip_prefix('#')?;
        if fragment.is_empty() || fragment.starts_with('/') {
            return percent_decoded(fragment).filter(|p| self.schemas.contains(p));
        }
        self.anchors.get(fragment).cloned()
    }
}

/// Whether following `edges` (schemas applied to the same instance)
/// always ends. A cycle, such as `{"$ref": "#"}` at the root, makes a
/// validator recurse until its stack runs out.
fn acyclic(edges: &[(String, String)]) -> bool {
    let mut next: HashMap<&str, Vec<&str>> = HashMap::new();
    for (from, to) in edges {
        next.entry(from.as_str()).or_default().push(to.as_str());
    }
    // `false` while on the path being followed, `true` once done.
    let mut done: HashMap<&str, bool> = HashMap::new();
    for &start in next.keys() {
        if done.contains_key(start) {
            continue;
        }
        done.insert(start, false);
        let mut path = vec![(start, 0)];
        while let Some(top) = path.last_mut() {
            let (node, i) = *top;
            top.1 += 1;
            match next.get(node).and_then(|n| n.get(i)) {
                Some(&to) => match done.get(to) {
                    Some(false) => return false,
                    Some(true) => {}
                    None => {
                        done.insert(to, false);
                        path.push((to, 0));
                    }
                },
                None => {
                    done.insert(node, true);
                    path.pop();
                }
            }
        }
    }
    true
}

/// An anchor name as 2020-12 allows it: `^[A-Za-z_][-A-Za-z0-9._]*$`.
fn anchor_ok(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

/// `key` as one JSON pointer token: `~` and `/` escaped.
fn pointer_token(key: &str) -> String {
    key.replace('~', "~0").replace('/', "~1")
}

/// A URI fragment with its `%XX` escapes decoded; `None` if one is bad.
fn percent_decoded(fragment: &str) -> Option<String> {
    let bytes = fragment.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = std::str::from_utf8(bytes.get(i + 1..i + 3)?).ok()?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A non-negative integer; JSON Schema counts `3.0` as one.
fn count_ok(value: &Value) -> bool {
    value.is_u64() || value.as_f64().is_some_and(|n| n >= 0.0 && n.fract() == 0.0)
}

fn type_ok(value: &Value) -> bool {
    const TYPES: [&str; 7] = [
        "object", "array", "string", "number", "integer", "boolean", "null",
    ];
    match value {
        Value::String(name) => TYPES.contains(&name.as_str()),
        Value::Array(names) => {
            !names.is_empty()
                && distinct_strings(value)
                && names
                    .iter()
                    .all(|n| n.as_str().is_some_and(|n| TYPES.contains(&n)))
        }
        _ => false,
    }
}

fn distinct_strings(value: &Value) -> bool {
    let Some(items) = value.as_array() else {
        return false;
    };
    let mut seen = HashSet::with_capacity(items.len());
    items
        .iter()
        .all(|item| item.as_str().is_some_and(|s| seen.insert(s)))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn checked(schema: &Value) -> Result<(), Refused> {
        check(&schema.to_string()).map(|_| ())
    }

    #[test]
    fn the_checked_schema_is_returned_in_canonical_form() {
        let spaced = "{ \"type\" : \"object\",\n  \"properties\": {\"b\": {\"type\":\"string\"}, \"a\": {}} }";
        let packed = r#"{"properties":{"a":{},"b":{"type":"string"}},"type":"object"}"#;
        assert_eq!(check(spaced).unwrap(), packed);
        assert_eq!(check(packed).unwrap(), packed);
        // A key given twice: what is stored is what was checked, the last.
        let twice = r#"{"type":"object","properties":{"a":42},"properties":{}}"#;
        assert_eq!(
            check(twice).unwrap(),
            r#"{"properties":{},"type":"object"}"#
        );
        let twice_bad = r#"{"type":"object","properties":{},"properties":{"a":42}}"#;
        assert_eq!(check(twice_bad), Err(MALFORMED));
    }

    #[test]
    fn a_schema_of_exactly_the_limit_is_taken() {
        let wrapper = r#"{"type":"object","description":""}"#;
        let exact = format!(
            r#"{{"type":"object","description":"{}"}}"#,
            "x".repeat(MAX_SCHEMA - wrapper.len())
        );
        assert_eq!(exact.len(), MAX_SCHEMA);
        check(&exact).unwrap();
        let over = format!(
            r#"{{"type":"object","description":"{}"}}"#,
            "x".repeat(MAX_SCHEMA - wrapper.len() + 1)
        );
        assert_eq!(check(&over), Err(TOO_BIG));
    }

    #[test]
    fn size_and_root_shape_are_checked_first() {
        let big = json!({"type": "object", "description": "x".repeat(MAX_SCHEMA)});
        assert_eq!(checked(&big), Err(TOO_BIG));
        assert_eq!(checked(&json!({"type": "string"})), Err(NOT_OBJECT));
        assert_eq!(checked(&json!({})), Err(NOT_OBJECT));
        assert_eq!(checked(&json!([1])), Err(NOT_OBJECT));
        assert_eq!(check("{\"type\":"), Err(NOT_JSON));
        assert_eq!(check(""), Err(NOT_JSON));
        checked(&json!({"type": "object"})).unwrap();
    }

    #[test]
    fn keywords_are_checked_at_every_depth() {
        for schema in [
            json!({"type": "object", "properties": [], "required": "path"}),
            json!({"type": "object", "properties": []}),
            json!({"type": "object", "properties": "x"}),
            json!({"type": "object", "required": "path"}),
            json!({"type": "object", "required": ["path", 1]}),
            json!({"type": "object", "properties": {"path": 42}}),
            json!({"type": "object", "properties": {"path": "string"}}),
            json!({"type": "object", "properties": {"path": null}}),
            json!({"type": "object", "required": ["a", "a"]}),
            json!({"type": "object", "properties": {"path": {"type": 42}}}),
            json!({"type": "object", "properties": {"path": {"type": "text"}}}),
            json!({"type": "object", "properties": {"path": {"type": []}}}),
            json!({"type": "object", "properties": {"o": {"type": "object", "properties": {"x": {"type": "nope"}}}}}),
            json!({"type": "object", "properties": {"o": {"type": "object", "required": ["x", "x"]}}}),
            json!({"type": "object", "properties": {"l": {"type": "array", "items": 7}}}),
            json!({"type": "object", "properties": {"l": {"type": "array", "items": {"type": 1}}}}),
            json!({"type": "object", "properties": {"e": {"enum": "a"}}}),
            json!({"type": "object", "properties": {"u": {"anyOf": []}}}),
            json!({"type": "object", "properties": {"u": {"anyOf": [{"type": false}]}}}),
            json!({"type": "object", "additionalProperties": {"type": "nope"}}),
            json!({"type": "object", "properties": {"s": {"type": "string", "maxLength": -1}}}),
            json!({"type": "object", "properties": {"d": {"description": 3}}}),
            json!({"type": "object", "if": {"type": 42}}),
            json!({"type": "object", "then": {"type": "nope"}, "else": true}),
            json!({"type": "object", "dependentSchemas": {"a": 42}}),
            json!({"type": "object", "dependentSchemas": [{"type": "object"}]}),
            json!({"type": "object", "dependentRequired": {"a": ["b", "b"]}}),
            json!({"type": "object", "dependencies": {"a": ["b", 1]}}),
            json!({"type": "object", "dependencies": {"a": {"type": "x"}}}),
            json!({"type": "object", "unevaluatedProperties": {"type": "x"}}),
            json!({"type": "object", "properties": {"l": {"unevaluatedItems": 3}}}),
            json!({"type": "object", "properties": {"s": {"contentSchema": {"type": 1}}}}),
            // MCP's own rules for the root.
            json!({"type": "object", "$schema": false}),
            json!({"type": "object", "$schema": 7}),
            json!({"type": "object", "properties": {"any": true}}),
            json!({"type": "object", "properties": {"none": false}}),
            json!({"type": "object", "properties": {"o": {"$schema": false}}}),
            json!({"type": "object", "properties": {"l": {"minContains": -1}}}),
            json!({"type": "object", "properties": {"l": {"maxContains": 1.5}}}),
            json!({"type": "object", "properties": {"l": {"maxContains": "2"}}}),
            json!({"type": "object", "properties": {"s": {"minLength": 2.5}}}),
            json!({"type": "object", "properties": {"s": {"minLength": -1.0}}}),
        ] {
            assert_eq!(checked(&schema), Err(MALFORMED), "{schema}");
        }
        let good = json!({
            "$schema": "https://json-schema.org/draft/2020-12/schema",
            "type": "object",
            "properties": {
                "path": {"type": "string", "description": "where", "maxLength": 200, "minLength": 3.0},
                "mode": {"enum": ["a", "b"]},
                "inner": {"type": "object", "properties": {"any": true, "none": false}},
                "list": {"type": "array", "contains": {"type": "string"}, "minContains": 1, "maxContains": 2.0},
                "n": {"type": ["integer", "null"], "minimum": 0},
                "tags": {"type": "array", "items": {"type": "string"}},
                "opt": {"type": "object", "properties": {"x": {"type": "boolean"}}, "required": ["x"]},
                "either": {"anyOf": [{"type": "string"}, {"type": "number"}]},
                "step": {"type": "number", "multipleOf": 0.5},
                "cond": {"if": {"type": "string"}, "then": {"maxLength": 3}, "else": true},
            },
            "dependentSchemas": {"path": {"required": ["mode"]}},
            "dependentRequired": {"path": ["mode"]},
            "dependencies": {"n": ["path"], "tags": {"required": ["opt"]}},
            "unevaluatedProperties": false,
            "required": ["path", "inner"],
            "additionalProperties": false,
        });
        checked(&good).unwrap();
    }

    /// The schema half of 0.5's `a_refused_schema_keeps_the_previous_set`.
    #[test]
    fn refs_anchors_and_ids_are_checked() {
        for schema in [
            json!({"type": "object", "properties": {"path": 42}}),
            json!({"type": "object", "required": ["path", "path"]}),
            json!({"type": "object", "properties": {"path": {"type": 42}}}),
            json!({"type": "object", "properties": {"l": {"type": "array", "items": {"type": "x"}}}}),
            json!({"type": "object", "properties": {"l": {"type": "array", "items": [{"type": "string"}]}}}),
            json!({"type": "object", "properties": {"n": {"type": "number", "multipleOf": 0}}}),
            json!({"type": "object", "properties": {"n": {"type": "number", "multipleOf": -2}}}),
            json!({"type": "object", "anyOf": [{"required": ["path"]}]}),
            json!({"type": "object", "oneOf": [{"required": ["path"]}]}),
            json!({"type": "object", "allOf": [{"required": ["path"]}]}),
            json!({"type": "object", "$id": 7}),
            json!({"type": "object", "properties": {"path": {"readOnly": "yes"}}}),
            json!({"type": "object", "properties": {"path": {"deprecated": 1}}}),
            json!({"type": "object", "properties": {"path": {"examples": "a"}}}),
            json!({"type": "object", "properties": {"path": {"$ref": "#/$defs/nowhere"}}}),
            json!({"type": "object", "properties": {"path": {"$ref": "#/required/0"}}, "required": ["path"]}),
            json!({"type": "object", "properties": {"path": {"$ref": "#nowhere"}}}),
            json!({"type": "object", "properties": {"path": {"$ref": "other.json#/$defs/p"}}}),
            json!({"type": "object", "properties": {"path": {"$ref": "#/%zz"}}}),
            json!({"type": "object", "properties": {"path": {"$dynamicRef": "#/$defs/nowhere"}}}),
            json!({"type": "object", "x": {"type": 42}, "properties": {"path": {"$ref": "#/x"}}}),
            json!({"type": "object", "properties": {"path": {"default": {"$anchor": "a"}, "$ref": "#a"}}}),
            json!({"type": "object", "properties": {"path": {"$id": "p.json", "type": "string"}}}),
            // Refs that never move into the instance: a validator recurses
            // until its stack runs out.
            json!({"type": "object", "$ref": "#"}),
            json!({"type": "object", "properties": {"p": {"$ref": "#/properties/p"}}}),
            json!({"type": "object", "$defs": {"a": {"$ref": "#/$defs/b"}, "b": {"allOf": [{"$ref": "#/$defs/a"}]}}}),
            json!({"type": "object", "$defs": {"a": {"not": {"$ref": "#/$defs/a"}}}}),
            json!({"type": "object", "$defs": {"a": {"$anchor": "a", "if": {"$ref": "#a"}}}}),
            json!({"type": "object", "dependentSchemas": {"x": {"$ref": "#"}}}),
            json!({"type": "object", "$schema": "https://json-schema.org/draft/2019-09/schema", "$recursiveRef": "#"}),
            json!({"type": "object", "$schema": "https://json-schema.org/draft/2019-09/schema", "$defs": {"a": {"type": "string"}}, "not": {"$recursiveRef": "#/$defs/a"}}),
            json!({"type": "object", "properties": {"x": {"$recursiveRef": "#/$defs/a"}}, "$defs": {"a": {"type": "string"}}}),
            json!({"type": "object", "$recursiveAnchor": "yes"}),
            // Identifiers 2020-12 refuses.
            json!({"type": "object", "$defs": {"a": {"$anchor": ""}}}),
            json!({"type": "object", "$defs": {"a": {"$anchor": "a/b"}}}),
            json!({"type": "object", "$defs": {"a": {"$anchor": "1a"}}}),
            json!({"type": "object", "$defs": {"a": {"$dynamicAnchor": "a b"}}}),
            json!({"type": "object", "$defs": {"a": {"$anchor": "x"}, "b": {"$anchor": "x"}}}),
            json!({"type": "object", "$defs": {"a": {"$anchor": "x"}, "b": {"$dynamicAnchor": "x"}}}),
            json!({"type": "object", "$id": "x.json#frag"}),
        ] {
            assert_eq!(checked(&schema), Err(MALFORMED), "{schema}");
        }
    }

    #[test]
    fn refs_inside_the_schema_are_taken() {
        let mut schema = json!({
            "type": "object",
            "$defs": {
                "path": {"type": "string"},
                "a b": {"type": "string"},
                "named": {"$anchor": "name", "type": "string"},
            },
            "properties": {
                "p": {"$ref": "#/$defs/path"},
                "q": {"$ref": "#/$defs/a%20b"},
                "r": {"$ref": "#name"},
                "self": {"$ref": "#"},
                "rec": {"$recursiveRef": "#", "$recursiveAnchor": true},
                "any": {"$ref": "#/properties/p"},
                "tree": {"$ref": "#/$defs/tree"},
            },
            // Recursion through a keyword that moves into the instance.
            "$id": "https://example.com/t.json#",
        });
        schema["$defs"]["tree"] = json!({
            "$dynamicAnchor": "node",
            "$anchor": "node",
            "type": "object",
            "properties": {"kids": {"type": "array", "items": {"$ref": "#node"}}},
            "anyOf": [{"required": ["kids"]}, {"$ref": "#/$defs/path"}],
        });
        checked(&schema).unwrap();
    }

    #[test]
    fn size_is_checked_before_shape() {
        let required: Vec<Value> = (0..MAX_SCHEMA).map(|_| json!("a")).collect();
        let huge = json!({"type": "object", "required": required});
        assert_eq!(checked(&huge), Err(TOO_BIG));
    }

    #[test]
    fn schemas_nested_too_deep_are_refused() {
        let mut nested = json!({"type": "string"});
        for _ in 0..=MAX_DEPTH {
            nested = json!({"type": "array", "items": nested});
        }
        let deep = json!({"type": "object", "properties": {"x": nested}});
        assert_eq!(checked(&deep), Err(MALFORMED));
    }

    /// A schema with `leaf` at `depth` (the root is depth 0).
    fn leaf_at(leaf: Value, depth: usize) -> Value {
        let mut schema = leaf;
        for _ in 1..depth {
            schema = json!({"not": schema});
        }
        json!({"type": "object", "properties": {"x": schema}})
    }

    #[test]
    fn the_depth_limit_holds_for_boolean_schemas_too() {
        for leaf in [json!(true), json!(false), json!({})] {
            checked(&leaf_at(leaf.clone(), MAX_DEPTH)).unwrap();
            assert_eq!(
                checked(&leaf_at(leaf.clone(), MAX_DEPTH + 1)),
                Err(MALFORMED),
                "{leaf}"
            );
        }
    }
}
