//! The backend side of the services (Plan 7 decision 11): only `backends/`
//! names an agent (spec 15), so what turns backend data into service
//! messages lives here, never in `services/impl`.

mod codec;
pub mod offers;

pub use codec::SchemaCodec;
