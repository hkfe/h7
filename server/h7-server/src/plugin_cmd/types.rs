//! `h7-server plugin types [dir]` (plugin API v3 16.2): the plugin's own
//! Luau types, `types/plugin.d.luau`, with its settings, stores,
//! dependency exports, hook points and error codes
//! (`h7_plugins_host::manifest::types_gen`). Beside it goes a copy of the
//! plugin API types this H7 ships (`share/h7/types/h7.d.luau` in a release
//! archive), so the editor settings the scaffold writes
//! (`.vscode/settings.json`) keep working after an update. `check`
//! writes both again in a folder that has `types/`.

use std::fs;
use std::path::{Path, PathBuf};

use h7_plugins_host::manifest::types_gen::{self, TypesInput};
use h7_plugins_host::manifest::{Manifest, Problem, valid_name};

use super::PluginCmdError;

/// The shipped plugin API types: one definitions file, in the release
/// archive's `share/h7/types/` and in a plugin's `types/`.
pub const API_FILE: &str = "h7.d.luau";

/// What [`write`] wrote.
#[derive(Debug)]
pub struct Written {
    /// `types/plugin.d.luau`.
    pub plugin: PathBuf,
    /// `types/h7.d.luau`; `None` when this H7 ships no types (a build
    /// from source).
    pub api: Option<PathBuf>,
    /// Why a dependency's exports have no type: warnings.
    pub problems: Vec<Problem>,
}

/// The folder of the plugin API types this H7 ships: `share/h7/types`
/// beside the running binary, as a release archive lays it out. `None`
/// when it has none. The binary's path is resolved first: on macOS
/// `~/.h7/bin/h7-server` is a link into `versions/<v>/`.
pub fn shipped() -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let exe = fs::canonicalize(&exe).unwrap_or(exe);
    let dir = exe.parent()?.join("share").join("h7").join("types");
    dir.join(API_FILE).is_file().then_some(dir)
}

/// Writes the types of the plugin folder `dir`, whose manifest is `m`.
/// A dependency's exports come from the folder of its name beside `dir`,
/// as `check` reads its codes. `api` is the shipped types' folder
/// ([`shipped`]); its `h7.d.luau` is copied in when given.
pub fn write(dir: &Path, m: &Manifest, api: Option<&Path>) -> Result<Written, PluginCmdError> {
    let input = TypesInput::from_manifest(m);
    let find = |dep: &str| {
        // Only a plugin name becomes a folder: never `..` or a path.
        valid_name(dep)
            .then(|| dir.parent().map(|up| up.join(dep)))
            .flatten()
            .filter(|at| at.join("plugin.toml").is_file())
    };
    let (text, problems) = types_gen::plugin_file_with(&input, &find);
    let plugin = types_gen::write_plugin_file(dir, &text)
        .map_err(|e| PluginCmdError::write(&dir.join(types_gen::PLUGIN_FILE), e))?;
    let api = match api {
        Some(from) => {
            let to = dir.join("types").join(API_FILE);
            types_gen::refuse_link(&to).map_err(|e| PluginCmdError::write(&to, e))?;
            fs::copy(from.join(API_FILE), &to).map_err(|e| PluginCmdError::write(&to, e))?;
            Some(to)
        }
        None => None,
    };
    Ok(Written {
        plugin,
        api,
        problems,
    })
}

/// [`write`] for a folder that already has `types/` (the scaffold makes
/// it, `types` does): what `check` runs, so the types never go stale and
/// `check` never adds a folder an author did not ask for. `None` when
/// the folder has no `types/`.
pub fn refresh(
    dir: &Path,
    m: &Manifest,
    api: Option<&Path>,
) -> Option<Result<Written, PluginCmdError>> {
    dir.join("types").is_dir().then(|| write(dir, m, api))
}
