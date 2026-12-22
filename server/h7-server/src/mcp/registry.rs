//! The hub's tool registry: every plugin's declared tools, by the name the
//! agent sees (spec §10.1).
//!
//! - A tool is exposed as `<plugin>_<tool>`; Claude shows it as
//!   `mcp__h7__<plugin>_<tool>`.
//! - A plugin's tools come from its manifest, so they are listed before the
//!   plugin loads. Declaring again replaces the plugin's whole set.
//! - Limits: [`MAX_TOOLS`] per plugin, [`MAX_SCHEMA`] bytes per schema, and
//!   a full name Claude accepts (letters, digits, `_` and `-`, at most
//!   [`MAX_NAME`] characters with the `mcp__h7__` prefix).
//! - A set that breaks a rule is refused whole, and the plugin keeps its
//!   earlier set.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt;

use serde_json::Value;

use super::shim::Tool;

/// Tools per plugin.
pub const MAX_TOOLS: usize = 32;
/// Bytes per input schema, as compact JSON.
pub const MAX_SCHEMA: usize = 16 * 1024;
/// Characters in a full tool name, prefix included.
pub const MAX_NAME: usize = 64;
/// What Claude puts before each of H7's tools.
pub const PREFIX: &str = "mcp__h7__";

/// One tool as a plugin declares it.
#[derive(Debug, Clone, PartialEq)]
pub struct ToolDecl {
    pub name: String,
    pub description: String,
    /// A JSON Schema with `"type": "object"`.
    pub input_schema: Value,
}

/// Why a plugin's tools were refused: text for the plugin's author.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeclareError {
    TooMany(usize),
    /// The plugin's name cannot start a tool name Claude accepts.
    BadPlugin(String),
    /// The tool's own name has a character Claude refuses, or is empty.
    BadName(String),
    /// `<plugin>_<tool>` is too long; `room` is what the plugin leaves.
    NameTooLong {
        name: String,
        room: usize,
    },
    Twice(String),
    /// Another plugin already has a tool of this exposed name.
    Taken {
        name: String,
        by: String,
    },
    SchemaTooBig(String),
    SchemaNotObject(String),
    /// A keyword at some depth has the wrong shape: a `type` that is not
    /// a JSON type, `properties` that are not schemas, `required` that is
    /// not a list of distinct strings, and so on.
    SchemaMalformed(String),
}

impl fmt::Display for DeclareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooMany(n) => write!(f, "{n} tools; a plugin may have {MAX_TOOLS}"),
            Self::BadPlugin(plugin) => write!(
                f,
                "plugin name {plugin:?} cannot name tools: {PREFIX}<plugin>_<tool> takes letters, digits, _ and -, at most {MAX_NAME} characters"
            ),
            Self::BadName(name) => {
                write!(f, "tool name {name:?}: use letters, digits, _ and -")
            }
            Self::NameTooLong { name, room } => write!(
                f,
                "tool name {name:?} is too long: this plugin's tool names may have at most {room} characters"
            ),
            Self::Twice(name) => write!(f, "tool {name:?} is declared twice"),
            Self::Taken { name, by } => {
                write!(f, "tool name {name:?} is already used by plugin {by:?}")
            }
            Self::SchemaTooBig(name) => {
                write!(
                    f,
                    "tool {name:?}: its input schema is over {MAX_SCHEMA} bytes"
                )
            }
            Self::SchemaNotObject(name) => write!(
                f,
                "tool {name:?}: its input schema must be an object with \"type\": \"object\""
            ),
            Self::SchemaMalformed(name) => write!(
                f,
                "tool {name:?}: its input schema is malformed: check type, properties, items, required and enum at every level"
            ),
        }
    }
}

/// A plugin's tool, found by its exposed name.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Found<'a> {
    pub plugin: &'a str,
    pub tool: &'a ToolDecl,
}

/// Every plugin's tools.
#[derive(Debug, Default)]
pub struct Registry {
    plugins: BTreeMap<String, Vec<ToolDecl>>,
}

impl Registry {
    pub fn new() -> Self {
        Self::default()
    }

    /// Sets `plugin`'s tools; an empty set removes them.
    pub fn declare(&mut self, plugin: &str, tools: Vec<ToolDecl>) -> Result<(), DeclareError> {
        if tools.len() > MAX_TOOLS {
            return Err(DeclareError::TooMany(tools.len()));
        }
        // What `mcp__h7__<plugin>_` leaves for a tool's name.
        let room = MAX_NAME.saturating_sub(PREFIX.len() + plugin.len() + 1);
        if !tools.is_empty() && (plugin.is_empty() || !valid_chars(plugin) || room == 0) {
            return Err(DeclareError::BadPlugin(plugin.to_owned()));
        }
        let mut names = Vec::with_capacity(tools.len());
        for tool in &tools {
            if tool.name.is_empty() || !valid_chars(&tool.name) {
                return Err(DeclareError::BadName(tool.name.clone()));
            }
            if tool.name.len() > room {
                return Err(DeclareError::NameTooLong {
                    name: tool.name.clone(),
                    room,
                });
            }
            let exposed = exposed(plugin, &tool.name);
            if names.contains(&exposed) {
                return Err(DeclareError::Twice(tool.name.clone()));
            }
            if let Some(by) = self.owner(&exposed).filter(|&by| by != plugin) {
                return Err(DeclareError::Taken {
                    name: exposed,
                    by: by.to_owned(),
                });
            }
            check_schema(tool)?;
            names.push(exposed);
        }
        if tools.is_empty() {
            self.plugins.remove(plugin);
        } else {
            self.plugins.insert(plugin.to_owned(), tools);
        }
        Ok(())
    }

    /// Forgets `plugin`'s tools (it was removed or disabled).
    pub fn remove(&mut self, plugin: &str) {
        self.plugins.remove(plugin);
    }

    /// Whether any plugin has a tool. This covers every plugin; the tools
    /// service checks only the plugins enabled for the thread's folder
    /// before it adds H7's server to a launch (spec §9.3, §10.1).
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Every plugin's tools, sorted by name. The tools service filters
    /// this to the plugins enabled for the thread's folder before
    /// `tools/list` shows it (spec §9.3, §10.1).
    pub fn list(&self) -> Vec<Tool> {
        let mut tools: Vec<Tool> = self
            .plugins
            .iter()
            .flat_map(|(plugin, tools)| {
                tools.iter().map(move |tool| Tool {
                    name: exposed(plugin, &tool.name),
                    description: tool.description.clone(),
                    input_schema: tool.input_schema.clone(),
                })
            })
            .collect();
        tools.sort_by(|a, b| a.name.cmp(&b.name));
        tools
    }

    /// The tool the agent calls `name` (without the `mcp__h7__` prefix),
    /// in any plugin. The tools service refuses a call to a plugin that is
    /// not enabled for the thread's folder.
    pub fn find(&self, name: &str) -> Option<Found<'_>> {
        self.plugins.iter().find_map(|(plugin, tools)| {
            let tool = tools
                .iter()
                .find(|tool| exposed(plugin, &tool.name) == name)?;
            Some(Found { plugin, tool })
        })
    }

    fn owner(&self, name: &str) -> Option<&str> {
        self.find(name).map(|found| found.plugin)
    }
}

/// The name the agent sees for `plugin`'s `tool`, without the prefix.
pub fn exposed(plugin: &str, tool: &str) -> String {
    format!("{plugin}_{tool}")
}

fn valid_chars(name: &str) -> bool {
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn check_schema(tool: &ToolDecl) -> Result<(), DeclareError> {
    // Size first, so the checks below never walk a huge schema.
    let mut size = SizeLimit(0);
    if serde_json::to_writer(&mut size, &tool.input_schema).is_err() {
        return Err(DeclareError::SchemaTooBig(tool.name.clone()));
    }
    let object = tool.input_schema.as_object();
    if object.and_then(|o| o.get("type")).and_then(Value::as_str) != Some("object") {
        return Err(DeclareError::SchemaNotObject(tool.name.clone()));
    }
    // One bad schema in `tools/list` could break every H7 tool: they all
    // share the one `h7` server.
    if !envelope_ok(&tool.input_schema) || !schema_ok(&tool.input_schema) {
        return Err(DeclareError::SchemaMalformed(tool.name.clone()));
    }
    Ok(())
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

/// Counts bytes written and fails past [`MAX_SCHEMA`].
struct SizeLimit(usize);

impl std::io::Write for SizeLimit {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0 += buf.len();
        if self.0 > MAX_SCHEMA {
            return Err(std::io::ErrorKind::Other.into());
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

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

    fn tool(name: &str) -> ToolDecl {
        ToolDecl {
            name: name.into(),
            description: format!("does {name}"),
            input_schema: json!({"type": "object"}),
        }
    }

    #[test]
    fn tools_are_listed_and_found_by_plugin_and_name() {
        let mut registry = Registry::new();
        assert!(registry.is_empty());
        registry
            .declare("git", vec![tool("status"), tool("log")])
            .unwrap();
        registry.declare("usage", vec![tool("limits")]).unwrap();
        let names: Vec<String> = registry.list().into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["git_log", "git_status", "usage_limits"]);
        let found = registry.find("git_status").unwrap();
        assert_eq!((found.plugin, found.tool.name.as_str()), ("git", "status"));
        assert!(registry.find("git_push").is_none());
        assert!(registry.find("mcp__h7__git_status").is_none());
    }

    #[test]
    fn declaring_again_replaces_the_set_and_empty_or_remove_forgets_it() {
        let mut registry = Registry::new();
        registry.declare("git", vec![tool("status")]).unwrap();
        registry.declare("git", vec![tool("log")]).unwrap();
        assert!(registry.find("git_status").is_none());
        assert!(registry.find("git_log").is_some());
        registry.declare("git", Vec::new()).unwrap();
        assert!(registry.is_empty());
        registry.declare("git", vec![tool("log")]).unwrap();
        registry.remove("git");
        assert!(registry.is_empty());
    }

    #[test]
    fn a_set_over_a_limit_is_refused_whole_and_the_old_one_stays() {
        let mut registry = Registry::new();
        registry.declare("p", vec![tool("keep")]).unwrap();
        let many: Vec<ToolDecl> = (0..=MAX_TOOLS).map(|i| tool(&format!("t{i}"))).collect();
        assert_eq!(
            registry.declare("p", many),
            Err(DeclareError::TooMany(MAX_TOOLS + 1))
        );
        let mut big = tool("big");
        big.input_schema = json!({"type": "object", "description": "x".repeat(MAX_SCHEMA)});
        assert_eq!(
            registry.declare("p", vec![tool("ok"), big]),
            Err(DeclareError::SchemaTooBig("big".into()))
        );
        let mut loose = tool("loose");
        loose.input_schema = json!({"type": "string"});
        assert_eq!(
            registry.declare("p", vec![loose]),
            Err(DeclareError::SchemaNotObject("loose".into()))
        );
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
            let mut bad = tool("bad");
            bad.input_schema = schema.clone();
            assert_eq!(
                registry.declare("p", vec![tool("ok"), bad]),
                Err(DeclareError::SchemaMalformed("bad".into())),
                "{schema}"
            );
        }
        let mut good = tool("good");
        good.input_schema = json!({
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
        Registry::new().declare("p", vec![good]).unwrap();
        assert_eq!(
            registry.declare("p", vec![tool("a"), tool("a")]),
            Err(DeclareError::Twice("a".into()))
        );
        let names: Vec<String> = registry.list().into_iter().map(|t| t.name).collect();
        assert_eq!(names, ["p_keep"]);
        // Exactly at the limits is fine.
        let most: Vec<ToolDecl> = (0..MAX_TOOLS).map(|i| tool(&format!("t{i}"))).collect();
        registry.declare("p", most).unwrap();
    }

    #[test]
    fn a_refused_schema_keeps_the_previous_set() {
        let mut registry = Registry::new();
        let mut valid = tool("read");
        valid.input_schema = json!({
            "type": "object",
            "properties": {"path": {"type": "string"}},
            "required": ["path"],
        });
        registry.declare("fs", vec![valid.clone()]).unwrap();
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
            let mut bad = tool("read");
            bad.input_schema = schema.clone();
            assert_eq!(
                registry.declare("fs", vec![bad]),
                Err(DeclareError::SchemaMalformed("read".into())),
                "{schema}"
            );
            let found = registry.find("fs_read").unwrap();
            assert_eq!(found.tool, &valid, "{schema}");
        }
    }

    #[test]
    fn refs_inside_the_schema_are_taken() {
        let mut t = tool("t");
        t.input_schema = json!({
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
        t.input_schema["$defs"]["tree"] = json!({
            "$dynamicAnchor": "node",
            "$anchor": "node",
            "type": "object",
            "properties": {"kids": {"type": "array", "items": {"$ref": "#node"}}},
            "anyOf": [{"required": ["kids"]}, {"$ref": "#/$defs/path"}],
        });
        Registry::new().declare("p", vec![t]).unwrap();
    }

    #[test]
    fn size_is_checked_before_shape() {
        let mut registry = Registry::new();
        let mut huge = tool("huge");
        let required: Vec<Value> = (0..MAX_SCHEMA).map(|_| json!("a")).collect();
        huge.input_schema = json!({"type": "object", "required": required});
        assert_eq!(
            registry.declare("p", vec![huge]),
            Err(DeclareError::SchemaTooBig("huge".into()))
        );
    }

    #[test]
    fn schemas_nested_too_deep_are_refused() {
        let mut nested = json!({"type": "string"});
        for _ in 0..=MAX_DEPTH {
            nested = json!({"type": "array", "items": nested});
        }
        let mut deep = tool("deep");
        deep.input_schema = json!({"type": "object", "properties": {"x": nested}});
        assert_eq!(
            Registry::new().declare("p", vec![deep]),
            Err(DeclareError::SchemaMalformed("deep".into()))
        );
    }

    /// A tool whose schema has `leaf` at `depth` (the root is depth 0).
    fn leaf_at(leaf: Value, depth: usize) -> ToolDecl {
        let mut schema = leaf;
        for _ in 1..depth {
            schema = json!({"not": schema});
        }
        let mut t = tool("t");
        t.input_schema = json!({"type": "object", "properties": {"x": schema}});
        t
    }

    #[test]
    fn the_depth_limit_holds_for_boolean_schemas_too() {
        for leaf in [json!(true), json!(false), json!({})] {
            Registry::new()
                .declare("p", vec![leaf_at(leaf.clone(), MAX_DEPTH)])
                .unwrap();
            assert_eq!(
                Registry::new().declare("p", vec![leaf_at(leaf.clone(), MAX_DEPTH + 1)]),
                Err(DeclareError::SchemaMalformed("t".into())),
                "{leaf}"
            );
        }
    }

    #[test]
    fn names_claude_cannot_take_are_refused() {
        let mut registry = Registry::new();
        let longest = "t".repeat(MAX_NAME - PREFIX.len() - "p_".len());
        registry.declare("p", vec![tool(&longest)]).unwrap();
        let too_long = format!("{longest}t");
        for bad in ["", "has space", "dot.ted", "colon:x", "caf\u{e9}"] {
            assert_eq!(
                registry.declare("p", vec![tool(bad)]),
                Err(DeclareError::BadName(bad.into())),
                "{bad:?}"
            );
        }
        assert_eq!(
            registry.declare("p", vec![tool(&too_long)]),
            Err(DeclareError::NameTooLong {
                name: too_long.clone(),
                room: longest.len()
            })
        );
        // The plugin's name is the problem, not the tool's: a dotted
        // legacy name, or one that leaves no room for any tool.
        let no_room = "p".repeat(MAX_NAME - PREFIX.len() - 1);
        for plugin in ["tool.v1", "", no_room.as_str()] {
            let refused = registry.declare(plugin, vec![tool("status")]);
            assert_eq!(refused, Err(DeclareError::BadPlugin(plugin.into())));
            assert!(
                refused.unwrap_err().to_string().contains("plugin name"),
                "{plugin:?}"
            );
            // Removing such a plugin's tools is never refused.
            registry.declare(plugin, Vec::new()).unwrap();
        }
        // A long plugin name gets a message with the room it leaves.
        let long_plugin = "p".repeat(40);
        let message = registry
            .declare(&long_plugin, vec![tool(&"t".repeat(20))])
            .unwrap_err()
            .to_string();
        assert!(message.contains("at most 14 characters"), "{message}");
    }

    #[test]
    fn two_plugins_cannot_expose_the_same_name() {
        let mut registry = Registry::new();
        registry.declare("a_b", vec![tool("c")]).unwrap();
        assert_eq!(
            registry.declare("a", vec![tool("b_c")]),
            Err(DeclareError::Taken {
                name: "a_b_c".into(),
                by: "a_b".into()
            })
        );
    }
}
