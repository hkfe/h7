//! `h7-server pair` and `unpair`: the paired clients in
//! `<home>/clients.toml` (the gateway's format, `h7_gateway::admit`). Only
//! a paired key may link, and only as `client/<its name>`.
//!
//! The file is rewritten whole through `toml::Table`: other clients and
//! `[websocket]` are kept, comments and key order are not. Each
//! read-modify-write holds `clients.toml.lock`: the TUI and the desktop app
//! each pair themselves at their first start, and may do so at once.

use std::path::Path;

use h7_identity::{ALL_TOOLS, Enforce, Level, PublicKey, is_named_only};
use h7_kernel::Address;
use toml::{Table, Value};

use crate::error::ServerError;

pub const FILE: &str = "clients.toml";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Pairing {
    pub name: String,
    /// Lower-case hex, the form `PublicKey::to_hex` writes.
    pub key: String,
    /// `["*"]`, `["*", <named-only tools>]` or a list of tool names.
    pub tools: Vec<String>,
    pub isolation: String,
}

fn bad(why: impl Into<String>) -> ServerError {
    ServerError::Pair(why.into())
}

/// The level, if 0.6.0 can run it (the same rule the gateway loads with).
fn level(text: &str) -> Option<Level> {
    text.parse::<Level>()
        .ok()
        .filter(|l| l.enforce(Enforce::V0_6).is_some())
}

impl Pairing {
    /// `tools`: `*` or a comma list (default `*`); `isolation`: a level
    /// 0.6.0 enforces (default I1). `*` does not cover the named-only tools
    /// (`logs:read`, `server:stop`, `thread:account`): `*,logs:read` keeps
    /// the one it names, other names beside `*` are dropped. So a device
    /// paired with the default cannot read server.log, stop the server or
    /// change a thread's account; the local owner's window pairs itself
    /// with `*,logs:read,server:stop,thread:account`.
    pub fn new(
        name: &str,
        key: &str,
        tools: Option<&str>,
        isolation: Option<&str>,
    ) -> Result<Pairing, ServerError> {
        Address::new("o", "n")
            .and_then(|n| n.child("client", name))
            .map_err(|_| {
                bad(format!(
                    "{name:?} is not a client name (letters, digits, - _ . ~)"
                ))
            })?;
        let key = PublicKey::from_hex(&key.trim().to_ascii_lowercase())
            .map_err(|_| bad("the key is not 64 hex characters of an ed25519 public key"))?
            .to_hex();
        let mut tools: Vec<String> = match tools {
            None => vec![ALL_TOOLS.to_string()],
            Some(list) => list
                .split(',')
                .map(str::trim)
                .filter(|t| !t.is_empty())
                .map(str::to_string)
                .collect(),
        };
        if tools.is_empty() {
            return Err(bad("--tools needs * or at least one tool"));
        }
        if tools.iter().any(|t| t == ALL_TOOLS) {
            // `*` covers every tool but the named-only ones; keep those.
            let mut kept = vec![ALL_TOOLS.to_string()];
            for t in tools {
                if is_named_only(&t) && !kept.contains(&t) {
                    kept.push(t);
                }
            }
            tools = kept;
        }
        let asked = isolation.unwrap_or("I1").trim().to_ascii_uppercase();
        let isolation = level(&asked)
            .ok_or_else(|| {
                bad(format!(
                    "--isolation {asked:?} is not available in 0.6.0; use I0, I1 or I2"
                ))
            })?
            .to_string();
        Ok(Pairing {
            name: name.to_string(),
            key,
            tools,
            isolation,
        })
    }

    fn to_table(&self) -> Table {
        let mut t = Table::new();
        t.insert("name".into(), Value::String(self.name.clone()));
        t.insert("key".into(), Value::String(self.key.clone()));
        t.insert(
            "tools".into(),
            Value::Array(self.tools.iter().cloned().map(Value::String).collect()),
        );
        t.insert("isolation".into(), Value::String(self.isolation.clone()));
        t
    }
}

fn read(path: &Path) -> Result<Table, ServerError> {
    match std::fs::read_to_string(path) {
        Ok(text) => text
            .parse::<Table>()
            .map_err(|e| bad(format!("{} does not parse: {e}", path.display()))),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Table::new()),
        Err(e) => Err(bad(format!("cannot read {}: {e}", path.display()))),
    }
}

fn write(path: &Path, table: &Table) -> Result<(), ServerError> {
    let text = toml::to_string(table).map_err(|e| bad(format!("cannot write {FILE}: {e}")))?;
    h7_store::atomic::write(path, text.as_bytes())
        .map_err(|e| bad(format!("cannot write {}: {e}", path.display())))
}

/// Takes the `[[client]]` array out of `table` (empty when absent).
fn clients(table: &mut Table) -> Result<Vec<Value>, ServerError> {
    match table.remove("client") {
        None => Ok(Vec::new()),
        Some(Value::Array(a)) => Ok(a),
        Some(_) => Err(bad(format!(
            "{FILE}: `client` must be an array of tables ([[client]])"
        ))),
    }
}

fn named(v: &Value, name: &str) -> bool {
    v.get("name").and_then(Value::as_str) == Some(name)
}

/// Runs `change` while this process holds `<home>/clients.toml.lock`, so
/// no other pair or unpair reads the file between its read and its write.
fn locked<T>(
    home: &Path,
    change: impl FnOnce() -> Result<T, ServerError>,
) -> Result<T, ServerError> {
    std::fs::create_dir_all(home)
        .map_err(|e| bad(format!("cannot make {}: {e}", home.display())))?;
    let path = home.join(format!("{FILE}.lock"));
    let file = std::fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(&path)
        .map_err(|e| bad(format!("cannot open {}: {e}", path.display())))?;
    file.lock()
        .map_err(|e| bad(format!("cannot lock {}: {e}", path.display())))?;
    let done = change();
    // Closing the file lets the lock go too; unlocking first says so.
    let _ = file.unlock();
    done
}

/// Adds or replaces the pairing of `p.name`. Returns whether one was replaced.
pub fn pair(home: &Path, p: &Pairing) -> Result<bool, ServerError> {
    locked(home, || pair_unlocked(home, p))
}

fn pair_unlocked(home: &Path, p: &Pairing) -> Result<bool, ServerError> {
    let path = home.join(FILE);
    let mut table = read(&path)?;
    let mut list = clients(&mut table)?;
    let before = list.len();
    list.retain(|v| !named(v, &p.name));
    let replaced = list.len() != before;
    list.push(Value::Table(p.to_table()));
    table.insert("client".into(), Value::Array(list));
    write(&path, &table)?;
    Ok(replaced)
}

/// Removes the pairing of `name`. Returns whether there was one.
pub fn unpair(home: &Path, name: &str) -> Result<bool, ServerError> {
    locked(home, || unpair_unlocked(home, name))
}

fn unpair_unlocked(home: &Path, name: &str) -> Result<bool, ServerError> {
    let path = home.join(FILE);
    let mut table = read(&path)?;
    let mut list = clients(&mut table)?;
    let before = list.len();
    list.retain(|v| !named(v, name));
    let removed = list.len() != before;
    if !list.is_empty() {
        table.insert("client".into(), Value::Array(list));
    }
    if removed {
        write(&path, &table)?;
    }
    Ok(removed)
}
