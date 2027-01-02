//! H7's own agent tools (plugin API v3 17.5): the agent makes and proves
//! a plugin with the author's commands, as a person would at a terminal.
//!
//! - **Which.** `h7.plugin_new` scaffolds a plugin into
//!   `<home>/plugins/dev/agent/<name>/`. `h7.plugin_check` runs
//!   `plugin check --strict` on it and returns the coded problems.
//!   `h7.plugin_test` runs its harness specs. `h7.plugin_dry_run` runs it
//!   dry on a scratch thread and returns the trace.
//! - **Where.** Each takes a plugin name, never a path, so the agent
//!   reaches only its own folder. It writes the plugin's files with its
//!   normal file tools and approvals.
//! - **How served.** [`WithCore`] lists them beside the thread's plugin
//!   tools and runs them itself. The MCP endpoint serves that list, so a
//!   backend that reads the endpoint gets them under one name each
//!   (`h7_plugin_new` on the wire). The `api` backend's native tool list
//!   does not have them yet: h7-server builds no `PluginToolSource` for
//!   it. When one is built server side, it should be built on
//!   [`WithCore`] so both lists stay the same.
//! - **Gate.** A core tool call is a tool call of the thread like any
//!   plugin tool's: the endpoint gates it on an `asked` backend, and the
//!   backend's own request on an `all` backend. None is asked twice.
//!
//! - **Install.** `h7.plugin_request_install` asks the person to install
//!   one of the agent's plugins. The plugin host draws the request in the
//!   person's window, never the agent ([`Installs`]). While the plugin is
//!   on probation the dry run runs first and its trace is in the request;
//!   once the person kept it, the request offers the dry run instead. The
//!   trace goes with the hash of the files it ran on: files changed since
//!   are run again before the person is asked. An install is recorded as
//!   a notice in the thread. No core tool answers
//!   a prompt: only a window does.
//!
//! They are core, not a plugin: making and installing plugins is an
//! authority no plugin holds.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use h7_errors::{Code, Coded, H7Error, codes};
use h7_kernel::Address;
use h7_kernel::store::BoxFuture;
use h7_plugins_host::host::HostError;
use h7_plugins_host::manifest;
use h7_plugins_host::probation::{self, Answered, DryRun};
use h7_services_api::pb::tools as t;
use serde_json::{Value, json};

use super::{McpError, ToolSource};
use crate::plugin_cmd::{self, PluginCmdError};

/// Scaffolds a plugin in the agent's dev folder.
pub const PLUGIN_NEW: &str = "h7.plugin_new";
/// Checks one of the agent's plugins, strictly.
pub const PLUGIN_CHECK: &str = "h7.plugin_check";
/// Runs one of the agent's plugins' specs.
pub const PLUGIN_TEST: &str = "h7.plugin_test";
/// Runs one of the agent's plugins dry.
pub const PLUGIN_DRY_RUN: &str = "h7.plugin_dry_run";
/// Asks the person to install one of the agent's plugins.
pub const PLUGIN_REQUEST_INSTALL: &str = "h7.plugin_request_install";

/// Every core tool, in the order they are listed.
pub const NAMES: [&str; 5] = [
    PLUGIN_NEW,
    PLUGIN_CHECK,
    PLUGIN_TEST,
    PLUGIN_DRY_RUN,
    PLUGIN_REQUEST_INSTALL,
];

/// `<home>/plugins/dev/agent`: where the agent's plugins are made. `dev`
/// is a name no plugin may take, so no installed plugin is in the way,
/// and the host and `h7 bug` skip it when they list installed folders.
pub fn agent_dir(home: &Path) -> PathBuf {
    h7_plugins_host::packages::lockfile::plugins_dir(home)
        .join("dev")
        .join("agent")
}

/// Whether `name` is one of H7's core tools.
pub fn is_core(name: &str) -> bool {
    NAMES.contains(&name)
}

const NAME_DOC: &str = "The plugin's name: a lowercase letter, then at most 39 lowercase \
                        letters, digits and dashes.";

/// The core tools as `svc/tools` describes a tool. `owner` is who runs
/// them: the endpoint's address.
pub fn infos(owner: &str) -> Vec<t::ToolInfo> {
    let name_only = json!({
        "type": "object",
        "properties": {"name": {"type": "string", "description": NAME_DOC}},
        "required": ["name"],
        "additionalProperties": false,
    });
    let with_filter = json!({
        "type": "object",
        "properties": {
            "name": {"type": "string", "description": NAME_DOC},
            "filter": {
                "type": "string",
                "description": "Run only the cases whose name contains this text.",
            },
        },
        "required": ["name"],
        "additionalProperties": false,
    });
    let info = |name: &str, description: &str, model_doc: &str, schema: &Value, confirm: &str| {
        t::ToolInfo {
            name: name.to_owned(),
            description: description.to_owned(),
            input_schema_json: schema.to_string(),
            owner: owner.to_owned(),
            model_doc: Some(model_doc.to_owned()),
            confirm: Some(confirm.to_owned()),
        }
    };
    vec![
        info(
            PLUGIN_NEW,
            "Make a new H7 plugin in the agent's dev folder.",
            "Make a new H7 plugin folder that checks clean and passes its own tests. \
             Returns the folder and its files; edit them with your file tools, then run \
             h7_plugin_check, h7_plugin_test and h7_plugin_dry_run on it. H7 does not load \
             it: the person installs it.",
            &name_only,
            "Make plugin {name}",
        ),
        info(
            PLUGIN_CHECK,
            "Check one of the agent's plugins, as plugin check --strict does.",
            "Check an H7 plugin you made with h7_plugin_new: manifest, layout, lints, docs, \
             and whether this H7 can start it. Returns each problem with its code and level; \
             ok is false when an error-level problem stops it.",
            &name_only,
            "Check plugin {name}",
        ),
        info(
            PLUGIN_TEST,
            "Run one of the agent's plugins' tests.",
            "Run the tests/*.spec.luau specs of an H7 plugin you made with h7_plugin_new \
             against a fake H7. Returns each case, passed or failed with why.",
            &with_filter,
            "Test plugin {name}",
        ),
        info(
            PLUGIN_DRY_RUN,
            "Run one of the agent's plugins dry on a scratch thread.",
            "Run an H7 plugin you made with h7_plugin_new dry on a fake H7's scratch \
             thread. Reads go through; every other call is held back and listed in order, \
             with what H7 refused and the faults it logged. Nothing is changed.",
            &name_only,
            "Dry run plugin {name}",
        ),
        info(
            PLUGIN_REQUEST_INSTALL,
            "Ask the person to install one of the agent's plugins.",
            "Ask the person to install an H7 plugin you made with h7_plugin_new. H7 shows \
             them its trust card, its source (or the diff from the copy that runs), its dry \
             run and a switch for each risky scope, all off; they decide in their own window \
             and you get their answer. After an install, any change you make to its files \
             waits for a new request: call this again to ask.",
            &name_only,
            "Ask to install plugin {name}",
        ),
    ]
}

/// What `h7.plugin_request_install` needs of the server: the plugin host,
/// which draws the request and installs, and the thread, where an install
/// is recorded.
pub trait Installs: Send + Sync + 'static {
    /// Whether the person kept the agent plugin `name`: its requests then
    /// offer the dry run instead of running it first.
    fn kept(&self, name: &str) -> bool;
    /// Asks the person to install `name`, with the dry run when one ran,
    /// and waits for their answer. `None` when no plugin host runs.
    fn request<'a>(
        &'a self,
        name: &'a str,
        dry: Option<DryRun>,
    ) -> BoxFuture<'a, Option<Result<Answered, HostError>>>;
    /// Writes `text` as a notice in `thread`'s conversation.
    fn tell<'a>(&'a self, thread: &'a Address, text: String) -> BoxFuture<'a, ()>;
}

/// Runs the core tools for one H7 home.
#[derive(Clone)]
pub struct CoreTools {
    /// `<home>/plugins/dev/agent` ([`agent_dir`]).
    pub dir: PathBuf,
    /// Who runs them, as listed: the endpoint's address.
    pub owner: String,
    /// Where install requests go; `None` answers every request that no
    /// plugin host runs.
    pub installs: Option<Arc<dyn Installs>>,
}

/// Why a core tool did not run.
#[derive(Debug, thiserror::Error)]
enum CoreError {
    #[error(transparent)]
    Cmd(#[from] PluginCmdError),
    #[error("there is no agent plugin {name}: make it with h7_plugin_new")]
    Missing { name: String },
    #[error("the tool stopped before it finished: {0}")]
    Stopped(String),
    #[error(transparent)]
    Host(#[from] HostError),
    #[error("no plugin host runs here, so nothing can be installed")]
    NoHost,
    #[error("the files of {name} kept changing while its dry run ran")]
    Changing { name: String },
}

impl Coded for CoreError {
    fn code(&self) -> Code {
        match self {
            CoreError::Cmd(e) => e.code(),
            CoreError::Missing { .. } | CoreError::Changing { .. } => codes::PLUGIN_FOLDER,
            CoreError::Stopped(_) => codes::TOOLS_FAILED,
            CoreError::Host(e) => e.code(),
            CoreError::NoHost => codes::PLUGIN_INSTALL,
        }
    }

    fn next_step(&self) -> Option<String> {
        match self {
            CoreError::Cmd(e) => e.next_step(),
            CoreError::Host(e) => e.next_step(),
            CoreError::Changing { .. } => {
                Some("finish changing the plugin's files, then ask again".into())
            }
            _ => None,
        }
    }
}

impl CoreTools {
    pub fn new(home: &Path, owner: impl Into<String>) -> CoreTools {
        CoreTools {
            dir: agent_dir(home),
            owner: owner.into(),
            installs: None,
        }
    }

    /// The same, with install requests going to `installs`.
    pub fn with_installs(mut self, installs: Arc<dyn Installs>) -> CoreTools {
        self.installs = Some(installs);
        self
    }

    /// Runs the core tool `name` with `input` for `thread`: its output and
    /// whether that output is an error. `None` when `name` is no core
    /// tool. The work runs off the async threads: the plugin host runs
    /// Luau and its own runtime.
    pub async fn run(&self, name: &str, input: &Value, thread: &Address) -> Option<(String, bool)> {
        if !is_core(name) {
            return None;
        }
        let done = if name == PLUGIN_REQUEST_INSTALL {
            self.request_install(input, thread).await
        } else {
            let (me, name, input) = (self.clone(), name.to_owned(), input.clone());
            let done = tokio::task::spawn_blocking(move || me.run_blocking(&name, &input)).await;
            done.unwrap_or_else(|e| Err(CoreError::Stopped(e.to_string())))
        };
        Some(match done {
            Ok(answer) => answer,
            Err(e) => (h7_svc_tools::model_text(&H7Error::from(e)), true),
        })
    }

    /// `h7.plugin_request_install`: the dry run first while the plugin is
    /// on probation, then the request, again with the trace when the
    /// person asks for it, and the thread's notice of an install.
    async fn request_install(
        &self,
        input: &Value,
        thread: &Address,
    ) -> Result<(String, bool), CoreError> {
        let name = plugin_name(input)?;
        let installs = self.installs.clone().ok_or(CoreError::NoHost)?;
        let dir = self.dir.join(&name);
        if !dir.join("plugin.toml").is_file() {
            return Err(CoreError::Missing { name });
        }
        let mut dry = if installs.kept(&name) {
            None
        } else {
            Some(dry_run(&name, &dir).await?)
        };
        // The files changed after the dry run: it runs again, a few times.
        let mut runs = 1;
        loop {
            let answered =
                (installs.request(&name, dry.clone()).await).ok_or(CoreError::NoHost)??;
            match answered {
                Answered::DryRun if dry.is_none() => dry = Some(dry_run(&name, &dir).await?),
                Answered::Changed if runs < DRY_RUNS => {
                    runs += 1;
                    dry = Some(dry_run(&name, &dir).await?);
                }
                Answered::Changed => return Err(CoreError::Changing { name }),
                Answered::Installed { version, on } => {
                    let text = probation::installed_text(&name, &version, &on);
                    installs.tell(thread, text).await;
                    let out =
                        json!({"installed": true, "name": name, "version": version, "on": on});
                    return Ok((out.to_string(), false));
                }
                Answered::NoWindow => {
                    let why =
                        "no window of the person's is open to ask: try again when they are here";
                    let out = json!({"installed": false, "name": name, "why": why});
                    return Ok((out.to_string(), true));
                }
                Answered::Refused | Answered::DryRun => {
                    let why = "the person did not install it";
                    let out = json!({"installed": false, "name": name, "why": why});
                    return Ok((out.to_string(), false));
                }
            }
        }
    }

    fn run_blocking(&self, tool: &str, input: &Value) -> Result<(String, bool), CoreError> {
        let name = plugin_name(input)?;
        if tool == PLUGIN_NEW {
            let dir = plugin_cmd::create(&name, &self.dir)?;
            let files: Vec<String> = (plugin_cmd::new_files(&name).into_iter())
                .map(|(rel, _)| rel)
                .collect();
            let out = json!({"name": name, "dir": dir, "files": files});
            return Ok((out.to_string(), false));
        }
        let dir = self.dir.join(&name);
        if !dir.join("plugin.toml").is_file() {
            return Err(CoreError::Missing { name });
        }
        match tool {
            PLUGIN_CHECK => {
                let checked = plugin_cmd::check_dirs(&[dir], true, &plugin_cmd::this_h7());
                let failed = checked.iter().any(plugin_cmd::Checked::failed);
                let out = match plugin_cmd::checked_json(&checked) {
                    Value::Array(mut folders) if folders.len() == 1 => folders.remove(0),
                    other => other,
                };
                Ok((out.to_string(), failed))
            }
            PLUGIN_TEST => {
                let filter = input.get("filter").and_then(Value::as_str);
                let report =
                    crate::plugin_test::run(&dir, filter).map_err(PluginCmdError::Tests)?;
                let out = serde_json::to_string(&report).unwrap_or_else(|_| "{}".into());
                Ok((out, report.failed > 0))
            }
            _ => {
                let trace = plugin_cmd::dry_run::trace(&dir)?;
                Ok((plugin_cmd::dry_run::to_json(&trace).to_string(), false))
            }
        }
    }
}

/// How many times one request runs the dry run of files that change.
const DRY_RUNS: usize = 3;

/// The dry run of the plugin `name` at `dir`, as the person reads it,
/// with the hash of the files it ran on. The files are hashed before and
/// after it runs; a change between runs it again, a few times.
async fn dry_run(name: &str, dir: &Path) -> Result<DryRun, CoreError> {
    for _ in 0..DRY_RUNS {
        let dir = dir.to_path_buf();
        let done = tokio::task::spawn_blocking(move || {
            let hash = |dir: &Path| {
                let files = probation::read_files(dir).map_err(|source| PluginCmdError::Read {
                    path: dir.to_path_buf(),
                    source,
                })?;
                Ok::<_, PluginCmdError>(probation::hash_of(&files))
            };
            let before = hash(&dir)?;
            let trace = plugin_cmd::dry_run::trace(&dir)?;
            let after = hash(&dir)?;
            Ok::<_, PluginCmdError>((before == after).then_some((trace, after)))
        })
        .await;
        let done = done.map_err(|e| CoreError::Stopped(e.to_string()))??;
        if let Some((trace, hash)) = done {
            let trace = plugin_cmd::dry_run::render(&trace, &crate::term::Term::PLAIN);
            return Ok(DryRun { trace, hash });
        }
    }
    Err(CoreError::Changing {
        name: name.to_string(),
    })
}

/// The `name` the input gives, when it is a plugin name. Checked before
/// it touches a path, so no input reaches outside the agent's folder.
fn plugin_name(input: &Value) -> Result<String, PluginCmdError> {
    match input.get("name") {
        Some(Value::String(name)) if manifest::valid_name(name) => Ok(name.clone()),
        Some(Value::String(name)) => Err(PluginCmdError::BadName { name: name.clone() }),
        other => Err(PluginCmdError::BadName {
            name: other.map_or_else(String::new, Value::to_string),
        }),
    }
}

/// A tool source with H7's core tools beside the thread's plugin tools.
/// A listed tool of the inner source with a core tool's name is dropped:
/// no plugin may be named `h7`, so none should be there.
pub struct WithCore {
    pub core: CoreTools,
    pub inner: Arc<dyn ToolSource>,
}

impl ToolSource for WithCore {
    fn list(&self) -> BoxFuture<'_, Result<Vec<t::ToolInfo>, McpError>> {
        Box::pin(async move {
            let mut tools = infos(&self.core.owner);
            let inner = self.inner.list().await?;
            tools.extend(inner.into_iter().filter(|t| !is_core(&t.name)));
            Ok(tools)
        })
    }

    fn invoke<'a>(
        &'a self,
        name: &'a str,
        input_json: &'a str,
        thread: &'a Address,
    ) -> BoxFuture<'a, Result<(String, bool), McpError>> {
        Box::pin(async move {
            if !is_core(name) {
                return self.inner.invoke(name, input_json, thread).await;
            }
            let input = serde_json::from_str::<Value>(input_json).unwrap_or(Value::Null);
            match self.core.run(name, &input, thread).await {
                Some(answer) => Ok(answer),
                None => self.inner.invoke(name, input_json, thread).await,
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_core_tool_is_listed_with_an_object_schema_and_a_wire_name() {
        let listed = infos("h7://you/laptop/system/mcp");
        let names: Vec<&str> = listed.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, NAMES);
        for t in &listed {
            let schema: Value = serde_json::from_str(&t.input_schema_json).unwrap_or_default();
            assert_eq!(schema["type"], "object", "{}", t.name);
            assert_eq!(schema["required"], json!(["name"]), "{}", t.name);
            let wire = super::super::server::mcp_name(&t.name);
            assert_eq!(wire, Some(t.name.replace('.', "_")), "{}", t.name);
            assert!(t.confirm.as_deref().is_some_and(|c| c.contains("{name}")));
        }
    }

    #[test]
    fn a_name_that_is_no_plugin_name_never_becomes_a_path() {
        for bad in [
            json!({"name": "../escape"}),
            json!({"name": "a/b"}),
            json!({"name": "C:\\x"}),
            json!({"name": "h7"}),
            json!({"name": 3}),
            json!({}),
        ] {
            let e = plugin_name(&bad).err();
            assert!(
                matches!(e, Some(PluginCmdError::BadName { .. })),
                "{bad}: {e:?}"
            );
        }
        assert_eq!(
            plugin_name(&json!({"name": "notes"})).ok().as_deref(),
            Some("notes")
        );
    }

    #[test]
    fn the_agent_folder_is_under_the_reserved_dev_name() {
        let dir = agent_dir(Path::new("/h"));
        assert_eq!(
            dir,
            Path::new("/h").join("plugins").join("dev").join("agent")
        );
        assert!(!manifest::valid_name("dev"));
    }
}
