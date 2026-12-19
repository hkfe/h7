//! The drivers H7 links: the one [`BackendFactory`] h7-core runs its
//! sessions through (h7-core itself builds no driver, check-deps R10).

use std::path::PathBuf;
use std::sync::Arc;

use h7_acp::AcpBackend;
use h7_backend::{Backend, BackendFactory};
use h7_claude::ClaudeBackend;
use h7_codex::CodexBackend;

/// Claude Code, the Codex CLI, the Gemini CLI, OpenCode and any ACP agent.
#[derive(Debug, Clone, Copy, Default)]
pub struct Drivers;

impl BackendFactory for Drivers {
    fn default_backend(&self, program: PathBuf) -> Arc<dyn Backend> {
        Arc::new(ClaudeBackend::new(program))
    }

    fn built_in(&self) -> &[&str] {
        &["codex", "gemini", "opencode"]
    }

    fn backend(&self, id: &str, program: Option<PathBuf>) -> Option<Arc<dyn Backend>> {
        Some(match id {
            "codex" => Arc::new(CodexBackend::new(
                program.unwrap_or_else(|| on_path("codex")),
            )),
            "gemini" => Arc::new(AcpBackend::gemini(program)),
            "opencode" => Arc::new(AcpBackend::opencode(program)),
            _ => return None,
        })
    }

    fn acp(
        &self,
        id: &str,
        name: &str,
        command: &[String],
        env: &[(String, String)],
    ) -> Option<Arc<dyn Backend>> {
        Some(Arc::new(agent(id, name, command, env)))
    }
}

fn agent(id: &str, name: &str, command: &[String], env: &[(String, String)]) -> AcpBackend {
    AcpBackend::custom(id, name, command, env)
}

fn on_path(name: &str) -> PathBuf {
    h7_backend::proc::on_path(name, cfg!(windows), std::env::var_os("PATH"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_built_in_is_its_own_driver() {
        let drivers = Drivers;
        let claude = drivers.default_backend(PathBuf::from("claude"));
        assert_eq!((claude.id(), claude.name()), ("claude", "Claude Code"));
        let names: Vec<(String, String)> = (drivers.built_in().iter())
            .map(|id| {
                let backend = drivers.backend(id, Some(PathBuf::from(id))).unwrap();
                (backend.id().to_string(), backend.name().to_string())
            })
            .collect();
        let want = [
            ("codex", "Codex CLI"),
            ("gemini", "Gemini CLI"),
            ("opencode", "OpenCode"),
        ];
        let want: Vec<(String, String)> = (want.iter())
            .map(|(id, name)| (id.to_string(), name.to_string()))
            .collect();
        assert_eq!(names, want);
        assert!(drivers.backend("claude", None).is_none());
        assert!(drivers.backend("nope", None).is_none());
    }

    #[test]
    fn a_custom_agent_is_an_acp_driver() {
        let command: Vec<String> = vec!["my-agent".into(), "--acp".into(), "a b".into()];
        let env = vec![("TOKEN".to_string(), "t 1".to_string())];
        let acp = Drivers.acp("my-agent", "My agent", &command, &env).unwrap();
        assert_eq!((acp.id(), acp.name()), ("my-agent", "My agent"));
        // The arguments stay whole and the environment is kept.
        let built = agent("my-agent", "My agent", &command, &env);
        assert_eq!(built.args(), ["--acp", "a b"]);
        assert_eq!(built.env(), env.as_slice());
    }

    #[test]
    fn the_config_lists_the_real_drivers() {
        let table: toml::Value = toml::from_str("[codex]\nenabled = true\n").unwrap();
        let (backends, errors) = h7_core::backends::Backends::from_table(
            &Drivers,
            std::path::Path::new("claude"),
            Some(&table),
        );
        assert!(errors.is_empty(), "{errors:?}");
        let codex = backends.get("codex").map(|b| b.name().to_string());
        assert_eq!(codex.as_deref(), Some("Codex CLI"));
    }
}
