//! `plugin.toml`: what a plugin may use, approved by the user, checked on every call.

use std::path::{Component, Path, PathBuf};

use h7_protocol::paths;
use h7_protocol::plugin::{MemoryScope, PermissionSet, SessionAccess};
use serde::Deserialize;

use crate::error::{ErrorCode, HostError};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Manifest {
    pub description: Option<String>,
    pub permissions: PermissionSet,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct TomlManifest {
    plugin: Option<TomlPlugin>,
    permissions: Option<TomlPermissions>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TomlPlugin {
    description: Option<String>,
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
    let p = parsed.permissions.unwrap_or_default();
    if p.network {
        return Err("plugin.toml: network access is reserved and cannot be granted yet".into());
    }
    for path in p.fs.read.iter().chain(&p.fs.write) {
        if !is_root_pattern(path) {
            return Err(format!(
                "plugin.toml: fs path {path:?} must be absolute or start with ~/, {{plugin}}, {{data}} or {{project}}"
            ));
        }
    }
    if p.exec.iter().any(|e| e.trim().is_empty()) {
        return Err("plugin.toml: exec entries must be program names or absolute paths".into());
    }
    Ok(Some(Manifest {
        description: parsed.plugin.and_then(|p| p.description),
        permissions: PermissionSet {
            fs_read: p.fs.read,
            fs_write: p.fs.write,
            exec: p.exec,
            sessions: p.sessions,
            memory: p.memory,
        }
        .normalized(),
    }))
}

const PLACEHOLDERS: [&str; 3] = ["{plugin}", "{data}", "{project}"];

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

    fn manifest(text: &str) -> Result<Option<Manifest>, String> {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("plugin.toml"), text).unwrap();
        read_manifest(dir.path())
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
                .contains("network access is reserved")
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
