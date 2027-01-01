//! The plugin API types for luau-lsp: the shared Core and
//! the plugin's `h7` global.

/// `types/Core.d.luau`: the one Core, no copy.
pub const CORE_D_LUAU: &str = include_str!("../types/Core.d.luau");
/// The plugin's `h7` global, with every generated `GetService` overload.
pub const GLOBAL_D_LUAU: &str = include_str!("../types/Global.d.luau");
/// The plugin's `Secrets` (its own secret settings as handles).
pub const SECRETS_D_LUAU: &str = include_str!("../types/Secrets.d.luau");
/// The plugin's `Net`: the generated one, with a `Secret` header value.
pub const NET_D_LUAU: &str = include_str!("../types/Net.d.luau");
/// The plugin's `Log` (hand-written: a local service has no calls in the
/// schema).
pub const LOG_D_LUAU: &str = include_str!("../types/Log.d.luau");
/// The plugin's `Notices`: the generated one, whose `Raise` also takes an
/// `H7Error`.
pub const NOTICES_D_LUAU: &str = include_str!("../types/Notices.d.luau");
