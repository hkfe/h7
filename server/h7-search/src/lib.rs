//! A persistent full-text index of Claude Code's stored chats.
//! All operations block. The server serializes them on its history workers.

use std::fs;
use std::io::{self, ErrorKind};
use std::path::Path;
use std::time::Duration;

use h7_history::ScanBatch;
use rusqlite::{Connection, ErrorCode, OptionalExtension, params};

pub use h7_history::{IndexProgress as Progress, SearchHit as Hit};
pub use std::io::Error;

const FORMAT: &str = "1";

/// The most text kept of one message, in bytes: a long paste is found by
/// its start, and snippets stay small and quick.
pub const MAX_TEXT: usize = 16 * 1024;

/// The most a snippet shows, in characters.
pub const MAX_SNIPPET: usize = 300;

pub struct Index {
    conn: Connection,
}

impl Index {
    /// Opens the index of the chats in `source` (Claude's folder),
    /// recreating a corrupt database once. Other failures (in particular, a
    /// busy or inaccessible database) leave it in place. An index of
    /// another folder's chats is emptied first: it never answers for them.
    pub fn open(path: &Path, source: &Path) -> Result<Self, Error> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let source = source.to_string_lossy();
        let error = match Self::open_once(path, &source) {
            Ok(index) => return Ok(index),
            Err(error) => error,
        };
        if !matches!(
            error.sqlite_error_code(),
            Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
        ) {
            return Err(Error::other(error));
        }
        purge(path)?;
        Self::open_once(path, &source).map_err(Error::other)
    }

    fn open_once(path: &Path, source: &str) -> rusqlite::Result<Self> {
        let mut conn = Connection::open(path)?;
        conn.busy_timeout(Duration::from_secs(5))?;
        conn.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(()))?;
        let tx = conn.transaction()?;
        tx.execute_batch("CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY, value TEXT)")?;
        if meta(&tx, "format")?.as_deref() != Some(FORMAT) {
            tx.execute_batch(
                "DROP TABLE IF EXISTS docs;
                 DELETE FROM meta;
                 CREATE VIRTUAL TABLE docs USING fts5(
                     text, chat_id UNINDEXED, cwd UNINDEXED, entry_id UNINDEXED,
                     at_ms UNINDEXED, role UNINDEXED, tokenize='unicode61 remove_diacritics 2'
                 );",
            )?;
            tx.execute("INSERT INTO meta VALUES ('format', ?1)", [FORMAT])?;
        }
        if meta(&tx, "source")?.as_deref() != Some(source) {
            tx.execute_batch("DELETE FROM docs; DELETE FROM meta WHERE key <> 'format';")?;
            tx.execute("INSERT INTO meta VALUES ('source', ?1)", [source])?;
        }
        // Make SQLite open the virtual table while we can still recover.
        tx.execute_batch("SELECT rowid FROM docs LIMIT 0")?;
        tx.commit()?;
        Ok(Self { conn })
    }

    /// Applies one scan. The documents, totals and opaque cursor all advance
    /// together, even when the batch has no indexable messages.
    pub fn update(&mut self, claude_dir: &Path, max_bytes: u64) -> Result<Progress, Error> {
        let tx = self.conn.transaction().map_err(Error::other)?;
        let cursor = meta(&tx, "cursor").map_err(Error::other)?;
        let batch = h7_history::scan(claude_dir, cursor.as_deref(), max_bytes)?;
        apply(&tx, &batch).map_err(Error::other)?;
        let progress = totals(&tx).map_err(Error::other)?;
        tx.commit().map_err(Error::other)?;
        Ok(progress)
    }

    /// Returns the totals and completion flag of the last committed scan.
    pub fn stats(&self) -> Result<Progress, Error> {
        totals(&self.conn).map_err(Error::other)
    }

    /// Matches every term, with a prefix match on the last one.
    pub fn search(&self, query: &str, limit: usize) -> Result<Vec<Hit>, Error> {
        // FTS5 treats a NUL as the end of the expression, even inside quotes.
        let mut expression = query
            .replace('\0', " ")
            .split_whitespace()
            // The tokenizer drops a term of punctuation alone; so does this,
            // rather than let it quietly match anything.
            .filter(|term| term.chars().any(char::is_alphanumeric))
            .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
            .collect::<Vec<_>>()
            .join(" ");
        if expression.is_empty() {
            return Ok(Vec::new());
        }
        expression.push('*');

        let sql = "SELECT chat_id, cwd, entry_id, at_ms, role,
                          snippet(docs, 0, '[', ']', '...', 24), bm25(docs) AS score
                   FROM docs WHERE docs MATCH ?1 ORDER BY score, rowid LIMIT ?2";
        let mut statement = self.conn.prepare(sql).map_err(Error::other)?;
        let hits = statement
            .query_map(params![expression, limit.clamp(1, 200)], |row| {
                Ok(Hit {
                    chat_id: row.get(0)?,
                    cwd: row.get(1)?,
                    entry_id: row.get(2)?,
                    at_ms: row.get(3)?,
                    role: row.get(4)?,
                    snippet: cut(row.get(5)?, MAX_SNIPPET),
                    score: row.get(6)?,
                })
            })
            .map_err(Error::other)?;
        hits.collect::<rusqlite::Result<_>>().map_err(Error::other)
    }
}

fn meta(conn: &Connection, key: &str) -> rusqlite::Result<Option<String>> {
    let sql = "SELECT value FROM meta WHERE key = ?1 AND value IS NOT NULL";
    conn.query_row(sql, [key], |row| row.get(0)).optional()
}

fn apply(conn: &rusqlite::Transaction<'_>, batch: &ScanBatch) -> rusqlite::Result<()> {
    if batch.restarted {
        conn.execute_batch("DELETE FROM docs; DELETE FROM meta WHERE key GLOB 'chat:*';")?;
    } else if !batch.reset.is_empty() || !batch.gone.is_empty() {
        let mut forget = conn.prepare("DELETE FROM meta WHERE key = 'chat:' || ?1")?;
        for id in batch.reset.iter().chain(&batch.gone) {
            forget.execute([id])?;
        }
        // chat_id is unindexed. Clear all affected chats in a single pass.
        conn.execute(
            "DELETE FROM docs WHERE NOT EXISTS (
                 SELECT 1 FROM meta WHERE key = 'chat:' || docs.chat_id
             )",
            [],
        )?;
    }

    let mut insert = conn.prepare(
        "INSERT INTO docs(text, chat_id, cwd, entry_id, at_ms, role)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    // Keep an item count per chat so reporting progress after each batch
    // doesn't need to read all previously indexed text.
    let mut count = conn.prepare(
        "INSERT INTO meta VALUES ('chat:' || ?1, ?2)
         ON CONFLICT(key) DO UPDATE SET value = value + excluded.value",
    )?;
    for chat in batch.items.chunk_by(|a, b| a.chat_id == b.chat_id) {
        for item in chat {
            insert.execute(params![
                kept_text(&item.text),
                item.chat_id,
                item.cwd,
                item.entry_id,
                item.at_ms,
                item.role,
            ])?;
        }
        count.execute(params![chat[0].chat_id, chat.len()])?;
    }
    conn.execute(
        "INSERT OR REPLACE INTO meta VALUES ('cursor', ?1), ('done', ?2)",
        params![batch.cursor, batch.done],
    )?;
    Ok(())
}

/// A message's text as indexed: at most [`MAX_TEXT`] bytes, NULs as
/// spaces (a snippet would stop at one).
fn kept_text(text: &str) -> String {
    let mut end = text.len().min(MAX_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].replace('\0', " ")
}

/// At most `max` characters, `…` at the end when cut.
fn cut(text: String, max: usize) -> String {
    if text.chars().count() <= max {
        return text;
    }
    let mut kept: String = text.chars().take(max.saturating_sub(1)).collect();
    kept.push('…');
    kept
}

/// Whether `error` says the database is damaged: purge it and index again.
pub fn is_corrupt(error: &Error) -> bool {
    let code = (error.get_ref())
        .and_then(|e| e.downcast_ref::<rusqlite::Error>())
        .and_then(|e| e.sqlite_error_code());
    matches!(
        code,
        Some(ErrorCode::DatabaseCorrupt | ErrorCode::NotADatabase)
    )
}

fn totals(conn: &Connection) -> rusqlite::Result<Progress> {
    conn.query_row(
        "SELECT coalesce(sum(CAST(value AS INTEGER)), 0), count(*),
                EXISTS (SELECT 1 FROM meta WHERE key = 'done' AND value = '1')
         FROM meta WHERE key GLOB 'chat:*'",
        [],
        |row| {
            Ok(Progress {
                items: row.get(0)?,
                chats: row.get(1)?,
                done: row.get(2)?,
            })
        },
    )
}

/// Removes a closed index and its WAL files. A missing file is harmless.
pub fn purge(path: &Path) -> io::Result<()> {
    for suffix in ["", "-wal", "-shm"] {
        let mut file = path.as_os_str().to_owned();
        file.push(suffix);
        if let Err(e) = fs::remove_file(file)
            && e.kind() != ErrorKind::NotFound
        {
            return Err(e);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
