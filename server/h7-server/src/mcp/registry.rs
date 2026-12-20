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

use std::collections::BTreeMap;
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
    BadName(String),
    Twice(String),
    /// Another plugin already has a tool of this exposed name.
    Taken {
        name: String,
        by: String,
    },
    SchemaTooBig(String),
    SchemaNotObject(String),
    /// `properties` is not an object of schemas, or `required` not a list
    /// of distinct strings.
    SchemaMalformed(String),
}

impl fmt::Display for DeclareError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooMany(n) => write!(f, "{n} tools; a plugin may have {MAX_TOOLS}"),
            Self::BadName(name) => write!(
                f,
                "tool name {name:?}: use letters, digits, _ and -, with {PREFIX}<plugin>_<tool> at most {MAX_NAME} characters"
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
                "tool {name:?}: in its input schema, \"properties\" must map names to schemas and \"required\" must list distinct strings"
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
        let mut names = Vec::with_capacity(tools.len());
        for tool in &tools {
            let exposed = exposed(plugin, &tool.name);
            if tool.name.is_empty() || !valid_name(&exposed) {
                return Err(DeclareError::BadName(tool.name.clone()));
            }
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

    /// Whether any plugin has a tool: a launch adds H7's server only then.
    pub fn is_empty(&self) -> bool {
        self.plugins.is_empty()
    }

    /// Every tool, as `tools/list` shows it, sorted by name.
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

    /// The tool the agent calls `name` (without the `mcp__h7__` prefix).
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

fn valid_name(exposed: &str) -> bool {
    PREFIX.len() + exposed.len() <= MAX_NAME
        && exposed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn check_schema(tool: &ToolDecl) -> Result<(), DeclareError> {
    let object = tool.input_schema.as_object();
    if object.and_then(|o| o.get("type")).and_then(Value::as_str) != Some("object") {
        return Err(DeclareError::SchemaNotObject(tool.name.clone()));
    }
    // One bad schema in `tools/list` could break every H7 tool: they all
    // share the one `h7` server.
    let properties_ok = object.and_then(|o| o.get("properties")).is_none_or(|p| {
        p.as_object()
            .is_some_and(|p| p.values().all(|v| v.is_object() || v.is_boolean()))
    });
    let required_ok = object.and_then(|o| o.get("required")).is_none_or(|r| {
        r.as_array().is_some_and(|r| {
            r.iter().all(Value::is_string)
                && r.iter().enumerate().all(|(i, name)| !r[..i].contains(name))
        })
    });
    if !properties_ok || !required_ok {
        return Err(DeclareError::SchemaMalformed(tool.name.clone()));
    }
    if tool.input_schema.to_string().len() > MAX_SCHEMA {
        return Err(DeclareError::SchemaTooBig(tool.name.clone()));
    }
    Ok(())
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
            "type": "object",
            "properties": {"path": {"type": "string"}, "any": true, "none": false},
            "required": ["path", "any"],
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
    fn names_claude_cannot_take_are_refused() {
        let mut registry = Registry::new();
        let longest = "t".repeat(MAX_NAME - PREFIX.len() - "p_".len());
        registry.declare("p", vec![tool(&longest)]).unwrap();
        let too_long = format!("{longest}t");
        for bad in [
            "",
            "has space",
            "dot.ted",
            "colon:x",
            "caf\u{e9}",
            too_long.as_str(),
        ] {
            assert_eq!(
                registry.declare("p", vec![tool(bad)]),
                Err(DeclareError::BadName(bad.into())),
                "{bad:?}"
            );
        }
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
