//! The per-plugin usage ledger (design spec 11): every `Model:Complete`
//! answer, by day, plugin and model, in `<home>/usage/plugins.jsonl`.
//! Only `/usage` → Plugins shows it (History's `PluginUsage`, M4.6);
//! nothing warns or caps (decision D11).
//!
//! One line is appended per answer, with `calls` 1. Appending never
//! rewrites what is there, so a full disk loses at most that one line and
//! the health signal says so; the next line starts on a line of its own.
//! [`Ledger::read`] sums the lines by day, plugin, backend and model, and
//! skips a line it cannot read (a cut one). [`Ledger::compact`] (once, as
//! the server starts) rewrites the file as those sums, so it grows by
//! rows, not by calls.

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use h7_lua::Origin;
use serde::{Deserialize, Serialize};

/// The ledger's file under the H7 home.
pub const FILE: &str = "usage/plugins.jsonl";

/// One day of one plugin's calls to one model.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Row {
    /// `yyyy-mm-dd`, UTC.
    pub day: String,
    pub plugin: String,
    /// `builtin`, `home`, or the project folder the plugin comes from.
    pub origin: String,
    pub backend: String,
    pub model: String,
    pub calls: u64,
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// `None` when no call of the row reported a cost.
    pub cost_usd: Option<f64>,
}

impl Row {
    fn key(&self) -> (String, String, String, String, String) {
        (
            self.day.clone(),
            self.plugin.clone(),
            self.origin.clone(),
            self.backend.clone(),
            self.model.clone(),
        )
    }

    fn add(&mut self, other: &Row) {
        self.calls += other.calls;
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cost_usd = match (self.cost_usd, other.cost_usd) {
            (None, None) => None,
            (a, b) => Some(a.unwrap_or(0.0) + b.unwrap_or(0.0)),
        };
    }
}

/// How a plugin's origin is written in the ledger.
pub fn origin_name(origin: &Origin) -> String {
    match origin {
        Origin::Builtin => "builtin".into(),
        Origin::Home => "home".into(),
        Origin::Folder(folder) => folder.display().to_string(),
        Origin::Dev(dir) => format!("dev:{}", dir.display()),
    }
}

/// The ledger of one H7 home. Clones share one lock, so lines from two
/// calls never interleave.
#[derive(Debug, Clone)]
pub struct Ledger {
    path: PathBuf,
    lock: Arc<Mutex<()>>,
}

impl Ledger {
    pub fn new(home: &Path) -> Ledger {
        Ledger {
            path: home.join(FILE),
            lock: Arc::default(),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Appends `row` as one line.
    pub fn record(&self, row: &Row) -> io::Result<()> {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let mut line = serde_json::to_string(row).map_err(io::Error::other)?;
        line.push('\n');
        let result = append(&self.path, line.as_bytes());
        h7_core::atomic::note(&self.path, &result);
        result
    }

    /// Every row, summed by day, plugin, origin, backend and model, in
    /// that order. No file is no rows.
    pub fn read(&self) -> io::Result<Vec<Row>> {
        Ok(self.sums()?.0)
    }

    /// Rewrites the file as [`Ledger::read`]'s rows, atomically, when it
    /// holds more lines than that.
    pub fn compact(&self) -> io::Result<()> {
        let _held = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        let (rows, lines) = self.sums()?;
        if lines <= rows.len() {
            return Ok(());
        }
        let mut text = String::new();
        for row in &rows {
            text.push_str(&serde_json::to_string(row).map_err(io::Error::other)?);
            text.push('\n');
        }
        h7_core::atomic::write(&self.path, text.as_bytes())
    }

    /// [`Ledger::read`]'s rows, and how many lines the file has.
    fn sums(&self) -> io::Result<(Vec<Row>, usize)> {
        // Bytes, not text: a line cut inside a character is not UTF-8,
        // and it must cost only that line.
        let bytes = match fs::read(&self.path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok((Vec::new(), 0)),
            Err(e) => return Err(e),
        };
        let lines: Vec<&[u8]> = bytes
            .split(|b| *b == b'\n')
            .filter(|l| !l.is_empty())
            .collect();
        let mut rows: BTreeMap<_, Row> = BTreeMap::new();
        for line in &lines {
            let Ok(row) = serde_json::from_slice::<Row>(line) else {
                continue;
            };
            match rows.get_mut(&row.key()) {
                Some(sum) => sum.add(&row),
                None => {
                    rows.insert(row.key(), row);
                }
            }
        }
        Ok((rows.into_values().collect(), lines.len()))
    }
}

fn append(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    let mut file = (OpenOptions::new().create(true).read(true).append(true)).open(path)?;
    // A line cut by a full disk must not swallow this one.
    let mut last = *b"\n";
    if file.metadata()?.len() > 0 {
        file.seek(SeekFrom::End(-1))?;
        file.read_exact(&mut last)?;
    }
    if last[0] != b'\n' {
        file.write_all(b"\n")?;
    }
    file.write_all(bytes)
}

/// The UTC day of Unix time `secs`: `yyyy-mm-dd`.
pub fn day(secs: u64) -> String {
    crate::crash::civil(secs).0
}
