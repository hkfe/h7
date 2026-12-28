//! The H7 state tree (spec 9.2): threads, agents, workflows, notices,
//! prompts, plugin views and presence as nodes with typed properties,
//! derived from thread logs by the replicator and checkpointed in the
//! store. Every node type and property is replicated or server-only.

pub mod checkpoint;
pub mod codec;
pub mod derive;
pub mod error;
pub mod image;
pub mod replicator;
pub mod schema;
pub mod source;
pub mod summary;
#[cfg(feature = "testing")]
pub mod testing;
pub mod traits;
pub mod tree;
pub mod value;

pub use error::TreeError;
pub use image::{Mark, Src};
pub use value::{Value, ValueKind};
