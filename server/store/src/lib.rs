//! h7-store: the 0.6 store (spec section 6). One append-only, hash-chained
//! log per thread is the source of truth; blobs, the redb index and the
//! search index are derived or caches. Imports only `h7-kernel`.

pub mod actor_store;
pub mod atomic;
pub mod blob;
pub mod catchup;
pub mod config;
pub mod error;
pub mod frame;
pub mod import;
pub mod index;
pub mod kernel;
pub mod log;
pub mod search;
pub mod store;
#[cfg(feature = "testing")]
pub mod testing;

pub use config::StoreConfig;
pub use error::StoreError;
