//! The catalog service (client parity design, section 2): what a person can
//! pick, published in the state tree so every client draws the same lists.
//!
//! The service keeps its state as entries in its own log at
//! `h7://<owner>/<node>/catalog/main` (Plan 7 decision 7):
//!
//! - inputs: `provider_set` / `provider_removed` (from the backends, through
//!   [`Catalog::offer_provider`] and [`Catalog::remove_provider`]),
//!   `plugin_commands_set` / `plugin_options_set` / `plugin_actions_set`
//!   (the plugin calls, and the plugin host's manifest offers through
//!   [`Catalog::offer_plugins`]),
//!   `setting_changed` (`set` on a builtin setting) and `selected`
//!   (`select`);
//! - outputs: `commands_set`, `settings_set`, `actions_set` and
//!   `conflicts_set`, the whole merged lists, written only when they
//!   change.
//!
//! [`CatalogDeriver`] turns that log into the tree: the `commands`,
//! `settings`, `actions` and `conflicts` lists of `catalog/main`,
//! `catalog/main/provider/<id>` and its `model/<m>` nodes, and
//! `thread/<id>/selection/current`. Every write is a
//! whole list or a whole node, never a partial merge.
//!
//! Merge order (contract spec 6.5): the client commands come first, then
//! builtin, then plugin commands, then provider commands
//! (`skill:<provider>`). The first command with a name keeps it, so between
//! plugins the first by name wins. A plugin command or skill that loses
//! its name is still listed, as `<plugin>:<name>` or `<provider>:<name>`
//! with `shadowed_by` set. Skills are listed per provider. Settings are
//! builtin, then plugins by name; a plugin's setting is listed as
//! `<plugin>/<key>` (contract spec 8.8), so no two sources share an id.
//! Actions merge first-wins: the schema's client actions, then each
//! plugin's `<plugin>.<name>` actions by plugin name.
//!
//! Loud name collisions (contract spec 8.8): a name precedence does not
//! settle (two plugins' commands, an id offered twice, a default key two
//! actions want where both act) is listed in `conflicts` and raised once as
//! `h7/catalog_name_collision` on the sink of [`Catalog::attach_notices`].

mod book;
mod derive;
mod service;
mod settings;

pub use derive::{CatalogDeriver, KINDS, RULES};
pub use service::{
    AppendHook, Builtins, Catalog, KeyBindings, LOG_ID, PluginOffer, builtin_actions,
};
pub use settings::{
    MAX_PER_TURN, MAX_PER_TURN_DEFAULT, MAX_PER_TURN_RANGE, PluginSettings, SEED_FILL,
    SEED_FILL_DEFAULT, SEED_FILL_RANGE, TomlSettings, local_key, max_per_turn, seed_fill,
    setting_id, valid_plugin,
};
