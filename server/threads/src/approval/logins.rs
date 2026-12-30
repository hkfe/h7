//! Tool calls that touch the user's logins (accounts.toml, login folders):
//! no kept rule and no plugin lets them through.
//!
//! It judges the paths a file tool names. A command in a shell is not
//! judged: whatever it opens cannot be told from its text, so that is left
//! to the prompt and to the agent's own sandbox.

use std::path::{Path, PathBuf};

use h7_accounts::{Reach, Shield};
use serde_json::Value;

use super::rules::PATCH;

/// Tools that read below a folder, and show what is in the files.
const SEARCH: &[&str] = &["Grep"];
const WRITE: &[&str] = &["Edit", "MultiEdit", "Write", "NotebookEdit", PATCH];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Touch {
    /// Nothing of the logins: the usual gate.
    None,
    /// A folder or file only a person's own yes opens: no rule, no offer.
    Ask,
    /// A login itself: refused.
    Login,
}

/// What `tool` with `input`, run in `cwd`, touches of the logins. Blocks.
pub fn touches(shield: &Shield, tool: &str, input: &Value, cwd: &Path) -> Touch {
    let mut named = Vec::new();
    for key in ["file_path", "notebook_path", "path"] {
        if let Some(path) = input.get(key).and_then(Value::as_str) {
            named.push(at(cwd, path));
        }
    }
    if tool == PATCH {
        changed(&input["changes"], cwd, &mut named);
    }
    if named.iter().any(|path| shield.is_login(path)) {
        return Touch::Login;
    }
    if SEARCH.contains(&tool) {
        if named.is_empty() {
            named.push(cwd.to_owned());
        }
        let reach = |r| named.iter().any(|path| shield.reach(path) == r);
        return if reach(Reach::Login) {
            Touch::Login
        } else if reach(Reach::Above) {
            Touch::Ask
        } else {
            Touch::None
        };
    }
    if WRITE.contains(&tool) && named.iter().any(|path| shield.guards(path, cwd)) {
        return Touch::Ask;
    }
    Touch::None
}

fn at(cwd: &Path, path: &str) -> PathBuf {
    let user = |rest: &str| {
        let rest = rest.strip_prefix(['/', '\\'])?;
        Some(std::env::home_dir()?.join(rest))
    };
    let from_user = path.strip_prefix('~').and_then(user);
    // `join` keeps an absolute path as it is.
    from_user.unwrap_or_else(|| cwd.join(path))
}

/// Every file a patch names, also where it moves one.
fn changed(changes: &Value, cwd: &Path, named: &mut Vec<PathBuf>) {
    match changes {
        Value::Array(all) => all.iter().for_each(|c| changed(c, cwd, named)),
        Value::Object(map) => {
            for (key, value) in map {
                match value.as_str() {
                    Some(path) if ["path", "move_path", "movePath"].contains(&key.as_str()) => {
                        named.push(at(cwd, path));
                    }
                    _ => changed(value, cwd, named),
                }
            }
        }
        _ => {}
    }
}
