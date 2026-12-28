//! The plugin API types for luau-lsp: the shared Core (apis/_shared) and
//! the plugin's `h7` global.

/// `apis/_shared/Core.d.luau`: the one Core, no copy.
pub const CORE_D_LUAU: &str = include_str!("../../../../apis/_shared/Core.d.luau");
/// The plugin's `h7` global, with every generated `GetService` overload.
pub const GLOBAL_D_LUAU: &str = include_str!("../types/Global.d.luau");
/// The plugin's `Secrets` (its own secret settings as handles).
pub const SECRETS_D_LUAU: &str = include_str!("../types/Secrets.d.luau");
/// The plugin's `Net`: the generated one, with a `Secret` header value.
pub const NET_D_LUAU: &str = include_str!("../types/Net.d.luau");
