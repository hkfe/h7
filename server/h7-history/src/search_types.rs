//! Results shared by the search index and plugins.

/// Totals in the index after the last batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexProgress {
    pub items: u64,
    pub chats: u64,
    /// Whether that scan caught up with all complete lines.
    pub done: bool,
}

/// A matching message, text block or tool name.
#[derive(Debug, Clone, PartialEq)]
pub struct SearchHit {
    pub chat_id: String,
    pub cwd: Option<String>,
    pub entry_id: Option<String>,
    pub at_ms: Option<u64>,
    pub role: String,
    /// A short passage with matches in square brackets.
    pub snippet: String,
    /// SQLite's BM25 score. Lower scores rank first.
    pub score: f64,
}
