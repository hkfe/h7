//! Plugin host (spec 12): each plugin is a supervised kernel actor at
//! `h7://<owner>/<node>/plugin/<name>` with its own Luau VM, mailbox,
//! budget and grant.

pub mod actor;
pub mod audit;
pub mod backends;
pub mod books;
pub mod catalog;
pub mod clock;
pub mod codes;
pub mod consent;
pub mod context;
pub mod derive;
pub mod dry;
pub mod events;
pub mod first_use;
pub mod folders;
pub mod grant;
pub mod grant_diff;
pub mod health;
pub mod hooks;
pub mod host;
pub mod interfaces;
pub mod language;
pub mod listing;
pub mod manifest;
pub mod packages;
pub mod packs;
pub mod pump;
pub mod redact;
pub mod reports;
pub mod schedule;
pub mod secrets;
pub mod service;
pub mod settings;
#[cfg(feature = "testing")]
pub mod testing;
pub mod tools;
pub mod trust_card;
pub mod ui;
pub mod watch;
pub mod workspaces;
