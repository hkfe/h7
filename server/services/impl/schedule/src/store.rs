//! The jobs log of each plugin, `svc/schedule/jobs/<plugin>`, and its fold.
//! The log is the state; the folded `JobBook` in redb
//! (`schedule/<plugin>`) is derived and caught up from it, so a start
//! folds only what was appended since the last one.

use std::collections::BTreeMap;

use h7_kernel::Address;
use h7_services_api::pb::schedule as s;
use h7_services_api::rt::ServiceError;
use h7_services_host::internal;
use h7_services_host::own_log::folded;
use h7_store::frame::StoredEntry;
use h7_store::store::Store;
use prost::Message;

pub const SET: &str = "schedule.job_set";
pub const CANCELLED: &str = "schedule.job_cancelled";
pub const ADVANCED: &str = "schedule.job_advanced";
pub const CLEARED: &str = "schedule.jobs_cleared";

/// One plugin's jobs, by name.
pub type Jobs = BTreeMap<String, s::JobRecord>;

/// The log of plugin `plugin`'s jobs.
pub fn log_of(node: &Address, plugin: &str) -> Result<Address, ServiceError> {
    node.child("svc", crate::KEY)
        .and_then(|a| a.child("jobs", plugin))
        .map_err(|e| internal(e.to_string()))
}

/// The plugin whose jobs `log` holds, if it is a jobs log on `node`.
pub fn plugin_of(node: &Address, log: &Address) -> Option<String> {
    if !log.is_within(node) {
        return None;
    }
    let pairs: Vec<(&str, &str)> = log.pairs().collect();
    match pairs.as_slice() {
        [("svc", key), ("jobs", plugin)] if *key == crate::KEY => Some((*plugin).to_owned()),
        _ => None,
    }
}

/// Folds one entry of a jobs log into its book.
pub fn apply(book: &mut s::JobBook, e: &StoredEntry) {
    let body = e.entry.payload.as_ref();
    match e.entry.kind.as_str() {
        SET => {
            if let Ok(ev) = s::JobSetEvent::decode(body) {
                book.jobs.insert(
                    ev.name,
                    s::JobRecord {
                        spec: ev.spec,
                        base_ms: ev.base_ms,
                        last_ms: None,
                        runs: 0,
                    },
                );
            }
        }
        CANCELLED => {
            if let Ok(ev) = s::JobCancelledEvent::decode(body) {
                book.jobs.remove(&ev.name);
            }
        }
        ADVANCED => {
            if let Ok(ev) = s::JobAdvancedEvent::decode(body) {
                advance(&mut book.jobs, &ev);
            }
        }
        CLEARED => book.jobs.clear(),
        _ => {}
    }
    book.seq = e.entry.seq;
    book.hash = e.hash.as_bytes().to_vec();
}

/// What a `job_advanced` entry does to the jobs: the log's fold and the
/// live service share it, so both agree.
pub fn advance(jobs: &mut Jobs, ev: &s::JobAdvancedEvent) {
    let Some(job) = jobs.get_mut(&ev.name) else {
        return;
    };
    if let Some(ran) = ev.ran_ms {
        job.runs = job.runs.saturating_add(1);
        job.last_ms = Some(ran);
    }
    match ev.base_ms {
        Some(base) => job.base_ms = base,
        None => {
            jobs.remove(&ev.name);
        }
    }
}

/// Plugin `plugin`'s jobs at the head of their log.
pub async fn fold(store: &Store, node: &Address, plugin: &str) -> Result<Jobs, ServiceError> {
    let log = log_of(node, plugin)?;
    let book: s::JobBook = folded(store, &log, &format!("schedule/{plugin}"), apply).await?;
    Ok(book.jobs)
}

/// Every plugin with a jobs log on `node`, and its jobs. A plugin whose
/// jobs all went is left out.
pub async fn fold_all(
    store: &Store,
    node: &Address,
) -> Result<BTreeMap<String, Jobs>, ServiceError> {
    let heads = store
        .logs()
        .durable_heads()
        .await
        .map_err(|e| h7_services_host::store_error(&e))?;
    let mut all = BTreeMap::new();
    for head in heads {
        let Some(plugin) = plugin_of(node, &head.address) else {
            continue;
        };
        let jobs = fold(store, node, &plugin).await?;
        if !jobs.is_empty() {
            all.insert(plugin, jobs);
        }
    }
    Ok(all)
}
