//! `plugin.toml`: what a plugin may use, approved by the user, checked on every call.

use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

use h7_protocol::net::{HostRule, allows};
use h7_protocol::paths;
use h7_protocol::plugin::{
    ClipboardAccess, MemoryScope, PLUGIN_API_VERSION, PermissionSet, SessionAccess, is_plugin_name,
};
use h7_protocol::version::{Version, VersionReq};
use serde::Deserialize;

use crate::error::{ErrorCode, HostError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub description: Option<String>,
    pub permissions: PermissionSet,
    /// `[plugin] api`; 1 when absent.
    pub api: u32,
    /// `[plugin] version`, if given.
    pub version: Option<Version>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct TomlManifest {
    plugin: Option<TomlPlugin>,
    permissions: Option<TomlPermissions>,
    dependencies: Option<BTreeMap<String, String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlPlugin {
    description: Option<String>,
    api: Option<u32>,
    version: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct TomlPermissions {
    #[serde(default)]
    fs: TomlFs,
    #[serde(default)]
    exec: Vec<String>,
    #[serde(default)]
    sessions: SessionAccess,
    #[serde(default)]
    memory: Vec<MemoryScope>,
    #[serde(default)]
    network: bool,
    #[serde(default)]
    net: Vec<String>,
    #[serde(default)]
    notify: bool,
    #[serde(default)]
    clipboard: ClipboardAccess,
    #[serde(default)]
    themes: bool,
    #[serde(default)]
    plugins: Vec<String>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct TomlFs {
    #[serde(default)]
    read: Vec<String>,
    #[serde(default)]
    write: Vec<String>,
}

/// `None`: the plugin has no `plugin.toml`. An error is the text for the plugin's `detail`.
pub fn read_manifest(dir: &Path) -> Result<Option<Manifest>, String> {
    let path = dir.join("plugin.toml");
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(format!("plugin.toml: {error}")),
    };
    let parsed: TomlManifest = toml::from_str(&text).map_err(|e| format!("plugin.toml: {e}"))?;
    let (description, api, version) = match parsed.plugin {
        Some(p) => (p.description, p.api.unwrap_or(1), p.version),
        None => (None, 1, None),
    };
    if api == 0 {
        return Err("plugin.toml: api must be at least 1".into());
    }
    if api > PLUGIN_API_VERSION {
        return Err(format!(
            "plugin.toml: needs H7 plugin API {api}; this H7 has {PLUGIN_API_VERSION}. Update H7 to use this plugin."
        ));
    }
    let version = version
        .map(|v| Version::parse(&v).map_err(|e| format!("plugin.toml: [plugin] {e}")))
        .transpose()?;
    let p = parsed.permissions.unwrap_or_default();
    let dependencies = parsed.dependencies.unwrap_or_default();
    if p.network {
        return Err(
            "plugin.toml: network = true is not a permission; list the hosts instead: net = [\"api.example.com\"]"
                .into(),
        );
    }
    if api < 2 {
        let needs = |what: &str| format!("plugin.toml: {what} needs api = 2 under [plugin]");
        if !p.net.is_empty() {
            return Err(needs("net"));
        }
        if p.notify {
            return Err(needs("notify"));
        }
        if !p.clipboard.is_none() {
            return Err(needs("clipboard"));
        }
        if p.themes {
            return Err(needs("themes"));
        }
        if !p.plugins.is_empty() {
            return Err(needs("plugins"));
        }
        if !dependencies.is_empty() {
            return Err(needs("[dependencies]"));
        }
    }
    for path in p.fs.read.iter().chain(&p.fs.write) {
        if !is_root_pattern(path) {
            return Err(format!(
                "plugin.toml: fs path {path:?} must be absolute or start with ~/, {{plugin}}, {{data}}, {{project}} or {{home}}"
            ));
        }
    }
    if p.exec.iter().any(|e| e.trim().is_empty()) {
        return Err("plugin.toml: exec entries must be program names or absolute paths".into());
    }
    for entry in &p.net {
        HostRule::parse(entry).map_err(|why| format!("plugin.toml: net entry {entry:?}: {why}"))?;
    }
    if let Some(bad) = p.plugins.iter().find(|n| !is_plugin_name(n)) {
        return Err(format!(
            "plugin.toml: plugins entry {bad:?} is not a plugin name"
        ));
    }
    if dependencies.len() > crate::limits::MAX_DEPENDENCIES {
        return Err(format!(
            "plugin.toml: at most {} [dependencies]",
            crate::limits::MAX_DEPENDENCIES
        ));
    }
    let mut deps = BTreeMap::new();
    for (name, req) in dependencies {
        if !is_plugin_name(&name) {
            return Err(format!(
                "plugin.toml: [dependencies] {name:?} is not a plugin name"
            ));
        }
        let req = VersionReq::parse(&req)
            .map_err(|e| format!("plugin.toml: [dependencies] {name}: {e}"))?;
        deps.insert(name, req.as_str().to_owned());
    }
    Ok(Some(Manifest {
        description,
        api,
        version,
        permissions: PermissionSet {
            fs_read: p.fs.read,
            fs_write: p.fs.write,
            exec: p.exec,
            sessions: p.sessions,
            memory: p.memory,
            net: p.net,
            notify: p.notify,
            clipboard: p.clipboard,
            themes: p.themes,
            plugins: p.plugins,
            dependencies: deps,
        }
        .normalized(),
    }))
}

const PLACEHOLDERS: [&str; 4] = ["{plugin}", "{data}", "{project}", "{home}"];

fn is_root_pattern(path: &str) -> bool {
    path == "~"
        || path.starts_with("~/")
        || PLACEHOLDERS.iter().any(|p| {
            path == *p
                || path
                    .strip_prefix(p)
                    .is_some_and(|rest| rest.starts_with(['/', '\\']))
        })
        || Path::new(path).is_absolute()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

/// What one plugin may do, as approved. Every `h7.*` call that reaches outside the sandbox asks it first.
#[derive(Debug, Clone)]
pub struct Grants {
    plugin: String,
    dir: PathBuf,
    set: PermissionSet,
}

fn quoted<'a>(items: impl IntoIterator<Item = &'a str>) -> String {
    let items: Vec<String> = items.into_iter().map(|i| format!("{i:?}")).collect();
    format!("[{}]", items.join(", "))
}

impl Grants {
    pub fn new(plugin: &str, dir: &Path, set: PermissionSet) -> Self {
        Grants {
            plugin: plugin.to_owned(),
            dir: dir.to_path_buf(),
            set,
        }
    }

    pub fn none(plugin: &str, dir: &Path) -> Self {
        Self::new(plugin, dir, PermissionSet::default())
    }

    pub fn plugin(&self) -> &str {
        &self.plugin
    }

    /// The `net` entries as approved; `h7.http` matches URLs against them (Task 10).
    pub fn net_rules(&self) -> &[String] {
        &self.set.net
    }

    /// The `net` entries as rules. They were checked when `plugin.toml` was read, so none is dropped.
    pub fn net_host_rules(&self) -> Vec<HostRule> {
        self.set
            .net
            .iter()
            .filter_map(|entry| HostRule::parse(entry).ok())
            .collect()
    }

    /// Whether `h7.http` may reach `scheme://host[:port]`.
    pub fn net(&self, scheme: &str, host: &str, port: Option<u16>) -> Result<(), HostError> {
        allows(&self.net_host_rules(), scheme, host, port).map_err(|refusal| {
            self.denied(
                format!("connect to {refusal}"),
                format!("net = {}", quoted(self.set.net.iter().map(String::as_str))),
            )
        })
    }

    pub fn notify(&self) -> Result<(), HostError> {
        if self.set.notify {
            return Ok(());
        }
        Err(self.denied("show desktop notifications".into(), "notify = false".into()))
    }

    pub fn themes(&self) -> Result<(), HostError> {
        if self.set.themes {
            return Ok(());
        }
        Err(self.denied(
            "change the terminal UI's theme".into(),
            "themes = false".into(),
        ))
    }

    pub fn clipboard(&self, write: bool) -> Result<(), HostError> {
        let have = self.set.clipboard;
        if (write && have.can_write()) || (!write && have.can_read()) {
            return Ok(());
        }
        let verb = if write { "write" } else { "read" };
        Err(self.denied(
            format!("{verb} the clipboard"),
            format!("clipboard = {:?}", have.as_str()),
        ))
    }

    /// Calls to and events of `plugin` (`h7.plugins.call`, `h7.on("<plugin>:…")`).
    pub fn peer(&self, plugin: &str) -> Result<(), HostError> {
        if self.set.plugins.iter().any(|p| p == plugin) {
            return Ok(());
        }
        Err(self.denied(
            format!("call or hear plugin {plugin}"),
            format!(
                "plugins = {}",
                quoted(self.set.plugins.iter().map(String::as_str))
            ),
        ))
    }

    pub fn set(&self) -> &PermissionSet {
        &self.set
    }

    fn denied(&self, what: String, grants: String) -> HostError {
        HostError::new(
            ErrorCode::PermissionDenied,
            format!(
                "plugin {} may not {what} (plugin.toml grants: {grants})",
                self.plugin
            ),
        )
    }

    /// `Read` is satisfied by `read` or `drive`.
    pub fn sessions(&self, need: SessionAccess) -> Result<(), HostError> {
        if self.set.sessions >= need {
            return Ok(());
        }
        let what = match need {
            SessionAccess::Drive => "drive sessions",
            _ => "read sessions",
        };
        let have = match self.set.sessions {
            SessionAccess::None => "none",
            SessionAccess::Read => "read",
            SessionAccess::Drive => "drive",
        };
        Err(self.denied(what.into(), format!("sessions = {have:?}")))
    }

    pub fn memory(&self, scope: MemoryScope) -> Result<(), HostError> {
        if self.set.memory.contains(&scope) {
            return Ok(());
        }
        Err(self.denied(
            format!("use {} memory", scope.as_str()),
            format!(
                "memory = {}",
                quoted(self.set.memory.iter().map(|s| s.as_str()))
            ),
        ))
    }

    pub fn any_memory(&self) -> bool {
        !self.set.memory.is_empty()
    }

    /// The program, if granted (exact name as listed, or the same absolute path), resolved on PATH.
    pub fn exec(&self, program: &str) -> Result<PathBuf, HostError> {
        if !self.set.exec.iter().any(|e| e == program) {
            return Err(self.denied(
                format!("run {program}"),
                format!(
                    "exec = {}",
                    quoted(self.set.exec.iter().map(String::as_str))
                ),
            ));
        }
        h7_server::exec::resolve_program(program).ok_or_else(|| {
            HostError::new(
                ErrorCode::NotFound,
                format!("program {program} not found on PATH"),
            )
        })
    }

    /// The canonical path, if it lies inside a granted root. `projects`: the project roots of the open sessions.
    pub fn fs(
        &self,
        path: &str,
        access: Access,
        projects: &[PathBuf],
    ) -> Result<PathBuf, HostError> {
        let wanted = expand_home(path);
        if !wanted.is_absolute() {
            return Err(HostError::invalid_argument(format!(
                "path {path:?} must be absolute or start with ~/"
            )));
        }
        if !matches!(wanted.components().next_back(), Some(Component::Normal(_))) {
            return Err(HostError::invalid_argument(format!(
                "path {path:?} must end in a file or directory name"
            )));
        }
        // Roots first: `{data}` is created on demand, so a new file in it has a parent to resolve.
        let granted: Vec<&String> = match access {
            Access::Read => self.set.fs_read.iter().chain(&self.set.fs_write).collect(),
            Access::Write => self.set.fs_write.iter().collect(),
        };
        let roots: Vec<PathBuf> = granted
            .iter()
            .flat_map(|root| self.expand_root(root, projects))
            .filter_map(|root| std::fs::canonicalize(root).ok())
            .collect();
        let canonical = canonical_target(&wanted)?;
        if roots.iter().any(|root| canonical.starts_with(root)) {
            return Ok(canonical);
        }
        let verb = match access {
            Access::Read => "read",
            Access::Write => "write",
        };
        Err(self.denied(
            format!("{verb} {path}"),
            format!(
                "fs.read = {}, fs.write = {}",
                quoted(self.set.fs_read.iter().map(String::as_str)),
                quoted(self.set.fs_write.iter().map(String::as_str))
            ),
        ))
    }

    fn expand_root(&self, root: &str, projects: &[PathBuf]) -> Vec<PathBuf> {
        let placeholder = PLACEHOLDERS.iter().find(|p| {
            root.strip_prefix(**p)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(['/', '\\']))
        });
        let Some(placeholder) = placeholder else {
            return vec![expand_home(root)];
        };
        let rest = root[placeholder.len()..].trim_start_matches(['/', '\\']);
        let bases: Vec<PathBuf> = match *placeholder {
            "{plugin}" => vec![self.dir.clone()],
            "{data}" => {
                let data = paths::plugin_data_dir(&self.plugin);
                if let Err(error) = std::fs::create_dir_all(&data) {
                    tracing::warn!(plugin = %self.plugin, %error, "cannot create the plugin's data directory");
                }
                vec![data]
            }
            "{home}" => vec![paths::home_dir()],
            _ => projects.to_vec(),
        };
        bases
            .into_iter()
            .map(|base| {
                if rest.is_empty() {
                    base
                } else {
                    base.join(rest)
                }
            })
            .collect()
    }
}

fn expand_home(path: &str) -> PathBuf {
    let rest = path
        .strip_prefix("~/")
        .or_else(|| path.strip_prefix("~\\"))
        .or_else(|| (path == "~").then_some(""));
    match rest {
        Some(rest) => {
            let home = std::env::home_dir().unwrap_or_default();
            if rest.is_empty() {
                home
            } else {
                home.join(rest)
            }
        }
        None => PathBuf::from(path),
    }
}

/// The path with symlinks and `..` resolved. A file that does not exist yet is its parent's canonical path plus its name.
fn canonical_target(path: &Path) -> Result<PathBuf, HostError> {
    match std::fs::canonicalize(path) {
        Ok(canonical) => return Ok(canonical),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(HostError::new(
                ErrorCode::Internal,
                format!("cannot resolve {}: {error}", path.display()),
            ));
        }
    }
    let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
        return Err(HostError::invalid_argument(format!(
            "bad path {}",
            path.display()
        )));
    };
    let parent = std::fs::canonicalize(parent).map_err(|error| {
        HostError::new(
            ErrorCode::NotFound,
            format!("{}: {error}", parent.display()),
        )
    })?;
    Ok(parent.join(name))
}

#[cfg(test)]
mod tests {
    use super::*;
    use h7_protocol::plugin::ClipboardAccess;

    fn manifest(text: &str) -> Result<Option<Manifest>, String> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("plugin.toml"), text).unwrap();
        read_manifest(dir.path())
    }

    #[test]
    fn net_entries_are_host_rules() {
        let api2 =
            |net: &str| manifest(&format!("[plugin]\napi = 2\n[permissions]\nnet = {net}\n"));
        assert!(api2("[\"api.example.com\", \"*.example.org\", \"[::1]:8080\"]").is_ok());
        assert_eq!(
            api2("[\"*.com\"]").unwrap_err(),
            "plugin.toml: net entry \"*.com\": *.com is too wide: a wildcard needs a domain of two labels or more, as *.example.com"
        );
        assert!(
            api2("[\"::1\"]")
                .unwrap_err()
                .starts_with("plugin.toml: net entry \"::1\": ")
        );
        assert!(
            api2("[\"example.com:0\"]")
                .unwrap_err()
                .contains("1 to 65535")
        );
    }

    #[test]
    fn net_grants_check_scheme_host_and_port() {
        let g = Grants::new(
            "p",
            Path::new("/p"),
            PermissionSet {
                net: vec!["api.example.com".into(), "127.0.0.1:11434".into()],
                ..Default::default()
            },
        );
        assert_eq!(g.net_host_rules().len(), 2);
        assert!(g.net("https", "api.example.com", None).is_ok());
        assert!(g.net("http", "127.0.0.1", Some(11434)).is_ok());
        let e = g.net("http", "api.example.com", None).unwrap_err();
        assert_eq!(e.code, ErrorCode::PermissionDenied);
        assert_eq!(
            e.message,
            "plugin p may not connect to http://api.example.com: needs https; plain http is allowed only to localhost, 127.0.0.1 and [::1] (plugin.toml grants: net = [\"api.example.com\", \"127.0.0.1:11434\"])"
        );
        assert!(
            g.net("https", "evil.example.com", None)
                .unwrap_err()
                .message
                .contains("https://evil.example.com: not in the plugin's net list")
        );
        assert!(
            Grants::none("q", Path::new("/q"))
                .net("https", "example.com", None)
                .is_err()
        );
    }

    #[test]
    fn a_full_manifest() {
        let m = manifest(
            r#"
            [plugin]
            description = "git in the status line"
            [permissions]
            fs = { read = ["{project}", "~/notes"], write = ["{data}"] }
            exec = ["git", "git"]
            sessions = "read"
            memory = ["project", "global"]
            network = false
        "#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(m.description.as_deref(), Some("git in the status line"));
        assert_eq!(
            m.permissions,
            PermissionSet {
                fs_read: vec!["{project}".into(), "~/notes".into()],
                fs_write: vec!["{data}".into()],
                exec: vec!["git".into()],
                sessions: SessionAccess::Read,
                memory: vec![MemoryScope::Global, MemoryScope::Project],
                ..Default::default()
            }
        );
    }

    #[test]
    fn no_file_and_empty_files_grant_nothing() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_manifest(dir.path()).unwrap(), None);
        assert!(manifest("").unwrap().unwrap().permissions.is_empty());
        assert!(
            manifest("[permissions]\n")
                .unwrap()
                .unwrap()
                .permissions
                .is_empty()
        );
    }

    #[test]
    fn mistakes_fail_the_load() {
        assert!(
            manifest("[permissions]\nexecs = [\"git\"]")
                .unwrap_err()
                .contains("execs")
        );
        assert!(
            manifest("[permissions]\nsessions = \"write\"")
                .unwrap_err()
                .contains("sessions")
        );
        assert!(
            manifest("[permissions]\nnetwork = true")
                .unwrap_err()
                .contains("net = [")
        );
        assert!(
            manifest("[permissions]\nfs = { read = [\"relative/path\"] }")
                .unwrap_err()
                .contains("relative/path")
        );
        assert!(
            manifest("[permissions]\nexec = [\"\"]")
                .unwrap_err()
                .contains("exec")
        );
        assert!(manifest("not toml =").unwrap_err().contains("plugin.toml"));
    }

    #[test]
    fn an_api_2_manifest() {
        let m = manifest(
            r#"
            [plugin]
            description = "d"
            api = 2
            version = "1.4.0"
            [permissions]
            net = ["api.example.com", "127.0.0.1:11434"]
            notify = true
            clipboard = "read"
            plugins = ["mylib"]
            [dependencies]
            mylib = "^1.2"
        "#,
        )
        .unwrap()
        .unwrap();
        assert_eq!(m.api, 2);
        assert_eq!(
            m.version,
            Some(h7_protocol::version::Version {
                major: 1,
                minor: 4,
                patch: 0
            })
        );
        assert_eq!(m.permissions.net, ["127.0.0.1:11434", "api.example.com"]);
        assert!(m.permissions.notify);
        assert_eq!(m.permissions.clipboard, ClipboardAccess::Read);
        assert_eq!(m.permissions.plugins, ["mylib"]);
        assert_eq!(
            m.permissions.dependencies.get("mylib").map(String::as_str),
            Some("^1.2")
        );
    }

    #[test]
    fn api_versions_and_api_2_keys_are_checked() {
        assert_eq!(manifest("").unwrap().unwrap().api, 1);
        assert_eq!(manifest("[plugin]\napi = 1").unwrap().unwrap().api, 1);
        assert_eq!(
            manifest("[plugin]\napi = 3").unwrap_err(),
            "plugin.toml: needs H7 plugin API 3; this H7 has 2. Update H7 to use this plugin."
        );
        assert!(manifest("[plugin]\napi = 0").unwrap_err().contains("api"));
        assert_eq!(
            manifest("[permissions]\nnet = [\"a.example.com\"]").unwrap_err(),
            "plugin.toml: net needs api = 2 under [plugin]"
        );
        assert!(
            manifest("[permissions]\nnotify = true")
                .unwrap_err()
                .contains("notify needs api = 2")
        );
        assert!(
            manifest("[dependencies]\nx = \"1\"")
                .unwrap_err()
                .contains("[dependencies] needs api = 2")
        );
        assert!(
            manifest("[permissions]\nnetwork = true")
                .unwrap_err()
                .contains("net = [")
        );
        assert!(
            manifest("[permissions]\nnetwork = false")
                .unwrap()
                .unwrap()
                .permissions
                .is_empty()
        );
        let api2 = |rest: &str| manifest(&format!("[plugin]\napi = 2\n{rest}"));
        assert!(
            api2("[permissions]\nnet = [\"https://a.example.com\"]")
                .unwrap_err()
                .contains("net")
        );
        assert!(
            api2("[permissions]\nnet = [\"a.example.com/x\"]")
                .unwrap_err()
                .contains("net")
        );
        assert!(
            api2("[permissions]\nnet = [\"\"]")
                .unwrap_err()
                .contains("net")
        );
        assert!(
            api2("[permissions]\nclipboard = \"all\"")
                .unwrap_err()
                .contains("clipboard")
        );
        assert!(
            api2("[permissions]\nplugins = [\"Bad Name\"]")
                .unwrap_err()
                .contains("plugins")
        );
        assert!(
            api2("[dependencies]\n\"Bad\" = \"1\"")
                .unwrap_err()
                .contains("dependencies")
        );
        assert!(
            api2("[dependencies]\nx = \"1.x\"")
                .unwrap_err()
                .contains("x")
        );
        assert!(api2("[plugin]\nversion = \"1.0\"").is_err()); // duplicate table: a TOML error
        assert!(
            manifest("[plugin]\napi = 2\nversion = \"1.0\"")
                .unwrap_err()
                .contains("version")
        );
    }

    #[test]
    fn api_2_grants() {
        let g = Grants::new(
            "p",
            Path::new("/p"),
            PermissionSet {
                net: vec!["a.example.com".into()],
                notify: true,
                clipboard: ClipboardAccess::Read,
                plugins: vec!["lib".into()],
                ..Default::default()
            },
        );
        assert_eq!(g.plugin(), "p");
        assert_eq!(g.net_rules(), ["a.example.com"]);
        assert!(g.notify().is_ok());
        assert!(g.clipboard(false).is_ok());
        assert_eq!(
            g.clipboard(true).unwrap_err().message,
            "plugin p may not write the clipboard (plugin.toml grants: clipboard = \"read\")"
        );
        assert!(g.peer("lib").is_ok());
        assert_eq!(
            g.peer("other").unwrap_err().message,
            "plugin p may not call or hear plugin other (plugin.toml grants: plugins = [\"lib\"])"
        );
        let none = Grants::none("q", Path::new("/q"));
        assert_eq!(
            none.notify().unwrap_err().message,
            "plugin q may not show desktop notifications (plugin.toml grants: notify = false)"
        );
        assert_eq!(none.notify().unwrap_err().code, ErrorCode::PermissionDenied);
    }

    #[test]
    fn session_and_memory_grants() {
        let g = Grants::new(
            "p",
            Path::new("/p"),
            PermissionSet {
                sessions: SessionAccess::Read,
                memory: vec![MemoryScope::Project],
                ..Default::default()
            },
        );
        assert!(g.sessions(SessionAccess::Read).is_ok());
        let e = g.sessions(SessionAccess::Drive).unwrap_err();
        assert_eq!(e.code, ErrorCode::PermissionDenied);
        assert_eq!(
            e.message,
            "plugin p may not drive sessions (plugin.toml grants: sessions = \"read\")"
        );
        assert!(g.memory(MemoryScope::Project).is_ok());
        assert_eq!(
            g.memory(MemoryScope::Global).unwrap_err().message,
            "plugin p may not use global memory (plugin.toml grants: memory = [\"project\"])"
        );
        assert!(
            Grants::none("q", Path::new("/q"))
                .sessions(SessionAccess::Read)
                .is_err()
        );
    }

    #[test]
    fn exec_grants_name_programs() {
        let g = Grants::new(
            "p",
            Path::new("/p"),
            PermissionSet {
                exec: vec!["git".into()],
                ..Default::default()
            },
        );
        assert!(g.exec("git").is_ok());
        assert_eq!(
            g.exec("curl").unwrap_err().code,
            ErrorCode::PermissionDenied
        );
        assert_eq!(
            g.exec("/usr/bin/git").unwrap_err().code,
            ErrorCode::PermissionDenied
        ); // grant by name only
        let missing = Grants::new(
            "p",
            Path::new("/p"),
            PermissionSet {
                exec: vec!["no-such-program-h7".into()],
                ..Default::default()
            },
        );
        assert_eq!(
            missing.exec("no-such-program-h7").unwrap_err().code,
            ErrorCode::NotFound
        );
    }

    #[test]
    fn fs_grants_are_canonical_prefixes() {
        let _home = h7_protocol::test_support::TempHome::new();
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("proj");
        let outside = root.path().join("outside");
        std::fs::create_dir_all(project.join("src")).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(project.join("src").join("a.txt"), "a").unwrap();
        std::fs::write(outside.join("secret"), "s").unwrap();
        let plugin_dir = root.path().join("plugin");
        std::fs::create_dir(&plugin_dir).unwrap();
        let g = Grants::new(
            "p",
            &plugin_dir,
            PermissionSet {
                fs_read: vec!["{project}".into()],
                fs_write: vec!["{data}".into()],
                ..Default::default()
            },
        );
        let projects = [std::fs::canonicalize(&project).unwrap()];
        let a = project.join("src").join("a.txt");
        assert!(
            g.fs(&a.display().to_string(), Access::Read, &projects)
                .is_ok()
        );
        assert_eq!(
            g.fs(&a.display().to_string(), Access::Write, &projects)
                .unwrap_err()
                .code,
            ErrorCode::PermissionDenied
        );
        // `..` cannot climb out.
        let climb = project
            .join("src")
            .join("..")
            .join("..")
            .join("outside")
            .join("secret");
        assert_eq!(
            g.fs(&climb.display().to_string(), Access::Read, &projects)
                .unwrap_err()
                .code,
            ErrorCode::PermissionDenied
        );
        // {data} is created on demand and writable, also for a file that does not exist yet.
        let data = h7_protocol::paths::plugin_data_dir("p");
        let new_file = data.join("state.json");
        assert!(
            g.fs(&new_file.display().to_string(), Access::Write, &projects)
                .is_ok()
        );
        assert!(data.is_dir());
        // Relative paths are refused.
        assert_eq!(
            g.fs("src/a.txt", Access::Read, &projects).unwrap_err().code,
            ErrorCode::InvalidArgument
        );
        // Without open sessions, {project} grants nothing.
        assert!(g.fs(&a.display().to_string(), Access::Read, &[]).is_err());
    }

    #[test]
    fn the_home_placeholder_is_the_h7_home() {
        let _home = h7_protocol::test_support::TempHome::new();
        let home = h7_protocol::paths::home_dir();
        std::fs::create_dir_all(home.join("notes")).unwrap();
        std::fs::write(home.join("notes").join("n.md"), "n").unwrap();
        let toml = r#"
            [permissions]
            fs = { read = ["{home}/notes"] }
        "#;
        let m = manifest(toml).unwrap().unwrap();
        let g = Grants::new("p", &home, m.permissions);
        let note = home.join("notes").join("n.md");
        assert!(g.fs(&note.display().to_string(), Access::Read, &[]).is_ok());
        let outside = home.join("plugins.json");
        std::fs::write(&outside, "{}").unwrap();
        assert!(
            g.fs(&outside.display().to_string(), Access::Read, &[])
                .is_err()
        );
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_a_root_is_refused() {
        let root = tempfile::tempdir().unwrap();
        let granted = root.path().join("granted");
        std::fs::create_dir(&granted).unwrap();
        std::fs::write(root.path().join("secret"), "s").unwrap();
        std::os::unix::fs::symlink(root.path().join("secret"), granted.join("link")).unwrap();
        let g = Grants::new(
            "p",
            root.path(),
            PermissionSet {
                fs_read: vec![granted.display().to_string()],
                ..Default::default()
            },
        );
        assert_eq!(
            g.fs(
                &granted.join("link").display().to_string(),
                Access::Read,
                &[]
            )
            .unwrap_err()
            .code,
            ErrorCode::PermissionDenied
        );
    }
}
