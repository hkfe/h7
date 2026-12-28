//! The recorded Claude Code streams, read in place: the 0.5 parser's
//! fixtures and the fake-claude scenarios. Nothing is copied.

use std::path::{Path, PathBuf};

/// One recorded stream.
pub struct Fixture {
    /// Its path from the repository root.
    pub name: String,
    pub bytes: Vec<u8>,
}

impl Fixture {
    /// Its lines, as the 0.5 driver handed them to its parser.
    pub fn lines(&self) -> Vec<String> {
        String::from_utf8_lossy(&self.bytes)
            .lines()
            .map(str::to_owned)
            .collect()
    }
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

fn read(path: PathBuf) -> Fixture {
    let bytes = std::fs::read(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let name = path
        .strip_prefix(repo())
        .unwrap_or(&path)
        .to_string_lossy()
        .replace('\\', "/");
    Fixture { name, bytes }
}

fn sorted(dir: PathBuf) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = std::fs::read_dir(&dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|entry| entry.unwrap().path())
        .collect();
    paths.sort();
    paths
}

/// Every `server/h7-claude/tests/fixtures/*.jsonl`.
pub fn recorded() -> Vec<Fixture> {
    sorted(repo().join("server/h7-claude/tests/fixtures"))
        .into_iter()
        .filter(|p| p.extension().is_some_and(|e| e == "jsonl"))
        .map(read)
        .collect()
}

/// Every `devtools/fake-claude/scenarios/*/fake-claude.jsonl`.
pub fn scenarios() -> Vec<Fixture> {
    sorted(repo().join("devtools/fake-claude/scenarios"))
        .into_iter()
        .map(|dir| dir.join("fake-claude.jsonl"))
        .filter(|p| p.is_file())
        .map(read)
        .collect()
}

/// The recorded fixtures, then the scenarios.
pub fn all() -> Vec<Fixture> {
    let mut all = recorded();
    all.extend(scenarios());
    all
}
