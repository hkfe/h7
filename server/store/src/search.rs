//! Full-text search over log entries, behind a trait so the search service
//! (Plan 7) does not depend on tantivy. Derived data: rebuildable from logs.

use std::path::Path;
use std::sync::{Mutex, MutexGuard};

use tantivy::collector::TopDocs;
use tantivy::directory::MmapDirectory;
use tantivy::query::{BooleanQuery, Occur, Query, QueryParser, TermQuery};
use tantivy::schema::{Field, INDEXED, IndexRecordOption, STORED, STRING, Schema, TEXT, Value};
use tantivy::{Index, IndexReader, IndexWriter, ReloadPolicy, TantivyDocument, Term, doc};

use crate::error::{Cause, StoreError};

/// The smallest per-thread writer heap tantivy accepts.
const MIN_HEAP_BYTES: usize = 15_000_000;

/// The most hits one search returns. tantivy preallocates collector memory
/// in proportion to the limit, so a client-supplied `usize::MAX` would
/// otherwise panic or abort the process.
pub const MAX_HITS: usize = 10_000;

/// One log entry's searchable text and the pointer back into its log.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SearchDoc {
    pub thread: String,
    pub seq: u64,
    pub kind: String,
    pub text: String,
}

/// A match: the pointer back into the log, and its relevance within this
/// result set (scores are not comparable across indexes).
#[derive(Clone, Debug, PartialEq)]
pub struct SearchHit {
    pub thread: String,
    pub seq: u64,
    pub kind: String,
    pub score: f32,
}

pub trait SearchIndex: Send + Sync {
    /// Buffers docs; visible after `commit`. Not atomic: a failed add may
    /// leave earlier docs of the batch buffered for the next `commit`.
    fn add(&self, docs: &[SearchDoc]) -> Result<(), StoreError>;
    /// Makes every buffered add and delete visible to `search`.
    fn commit(&self) -> Result<(), StoreError>;
    /// Removes every doc of `thread`, applied at the next `commit`.
    fn delete_thread(&self, thread: &str) -> Result<(), StoreError>;
    /// Best matches first; `thread` limits to one thread's docs. User text
    /// never errors: queries are parsed leniently. At most `limit` hits,
    /// capped at [`MAX_HITS`]. User text may name other fields
    /// (`thread:b`), but the `thread` filter still holds, so callers scope
    /// through `thread`, not by filtering hits afterwards.
    fn search(
        &self,
        query: &str,
        thread: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError>;
}

fn se(e: impl Into<Cause>) -> StoreError {
    StoreError::from_search(e)
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn schema() -> Schema {
    let mut b = Schema::builder();
    b.add_text_field("thread", STRING | STORED);
    b.add_u64_field("seq", INDEXED | STORED);
    b.add_text_field("kind", STRING | STORED);
    b.add_text_field("text", TEXT);
    b.build()
}

/// The tantivy index: on disk under `store/search`, or in memory for tests.
pub struct TantivySearch {
    index: Index,
    writer: Mutex<IndexWriter>,
    reader: IndexReader,
    thread: Field,
    seq: Field,
    kind: Field,
    text: Field,
}

impl TantivySearch {
    /// Opens the index in `dir`, creating it when missing.
    pub fn open(dir: &Path, heap_bytes: usize) -> Result<Self, StoreError> {
        std::fs::create_dir_all(dir)?;
        let directory = MmapDirectory::open(dir).map_err(se)?;
        let index = Index::open_or_create(directory, schema()).map_err(se)?;
        Self::with_index(index, heap_bytes)
    }

    pub fn in_memory(heap_bytes: usize) -> Result<Self, StoreError> {
        Self::with_index(Index::create_in_ram(schema()), heap_bytes)
    }

    fn with_index(index: Index, heap_bytes: usize) -> Result<Self, StoreError> {
        let s = index.schema();
        let field = |name: &str| s.get_field(name).map_err(se);
        let (thread, seq, kind, text) = (
            field("thread")?,
            field("seq")?,
            field("kind")?,
            field("text")?,
        );
        let writer: IndexWriter = index
            .writer_with_num_threads(1, heap_bytes.max(MIN_HEAP_BYTES))
            .map_err(se)?;
        // Manual reloads after each commit make visibility deterministic.
        let reader = index
            .reader_builder()
            .reload_policy(ReloadPolicy::Manual)
            .try_into()
            .map_err(se)?;
        Ok(Self {
            index,
            writer: Mutex::new(writer),
            reader,
            thread,
            seq,
            kind,
            text,
        })
    }
}

impl SearchIndex for TantivySearch {
    fn add(&self, docs: &[SearchDoc]) -> Result<(), StoreError> {
        let w = lock(&self.writer);
        for d in docs {
            w.add_document(doc!(
                self.thread => d.thread.as_str(),
                self.seq => d.seq,
                self.kind => d.kind.as_str(),
                self.text => d.text.as_str(),
            ))
            .map_err(se)?;
        }
        Ok(())
    }

    fn commit(&self) -> Result<(), StoreError> {
        lock(&self.writer).commit().map_err(se)?;
        self.reader.reload().map_err(se)
    }

    fn delete_thread(&self, thread: &str) -> Result<(), StoreError> {
        lock(&self.writer).delete_term(Term::from_field_text(self.thread, thread));
        Ok(())
    }

    fn search(
        &self,
        query: &str,
        thread: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        // tantivy allocates collector memory per segment in proportion to
        // the limit, and `TopDocs::with_limit(0)` panics: clamp to the docs
        // there are and to `MAX_HITS`, then return early on zero.
        let searcher = self.reader.searcher();
        let docs = usize::try_from(searcher.num_docs()).unwrap_or(usize::MAX);
        let limit = limit.min(docs).min(MAX_HITS);
        if limit == 0 || query.trim().is_empty() {
            return Ok(Vec::new());
        }
        let parser = QueryParser::for_index(&self.index, vec![self.text]);
        let (text_query, _ignored) = parser.parse_query_lenient(query);
        let q: Box<dyn Query> = match thread {
            None => text_query,
            Some(t) => {
                let term = Term::from_field_text(self.thread, t);
                Box::new(BooleanQuery::new(vec![
                    (Occur::Must, text_query),
                    (
                        Occur::Must,
                        Box::new(TermQuery::new(term, IndexRecordOption::Basic)),
                    ),
                ]))
            }
        };
        let top = searcher
            .search(&q, &TopDocs::with_limit(limit).order_by_score())
            .map_err(se)?;
        let mut hits = Vec::with_capacity(top.len());
        for (score, addr) in top {
            let d: TantivyDocument = searcher.doc(addr).map_err(se)?;
            let text_of = |f: Field| {
                d.get_first(f)
                    .and_then(|v| v.as_str())
                    .unwrap_or_default()
                    .to_string()
            };
            let thread = text_of(self.thread);
            let kind = text_of(self.kind);
            let seq = d.get_first(self.seq).and_then(|v| v.as_u64()).unwrap_or(0);
            hits.push(SearchHit {
                thread,
                seq,
                kind,
                score,
            });
        }
        Ok(hits)
    }
}

/// Search turned off: accepts everything, finds nothing.
pub struct NullSearch;

impl SearchIndex for NullSearch {
    fn add(&self, _docs: &[SearchDoc]) -> Result<(), StoreError> {
        Ok(())
    }

    fn commit(&self) -> Result<(), StoreError> {
        Ok(())
    }

    fn delete_thread(&self, _thread: &str) -> Result<(), StoreError> {
        Ok(())
    }

    fn search(
        &self,
        _query: &str,
        _thread: Option<&str>,
        _limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        Ok(Vec::new())
    }
}
