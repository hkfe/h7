//! H7's tracing (spec 10.3): a rotating `server.log`, each envelope's
//! `cause` as its span's parent (so a thread and all its subagents are one
//! trace), and exporters for Jaeger/OTLP and Perfetto.

pub mod cause;
mod coded;
mod logfile;
mod report;
pub mod setup;

pub use logfile::{LogRotation, RotatingLog};
pub use report::{rendered_for_log, report, report_once};
