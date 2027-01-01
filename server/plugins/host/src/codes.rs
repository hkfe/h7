//! The code layer for plugins (error codes spec 8.4): every loaded
//! plugin's `[errors]`, by `<plugin>/<name>`, over the core registry
//! (`h7_errors::global()`). A plugin's codes are filled when it loads and
//! cleared when it is removed. `h7/` codes are never here: the core
//! registry holds them.

use std::collections::BTreeMap;
use std::sync::{Arc, PoisonError, RwLock};

use h7_plugins_runtime::errors::{CodeSpec, Lookup, Successor};

/// Every plugin's codes: plugin name, then the name after the slash.
static LAYER: RwLock<BTreeMap<String, BTreeMap<String, Arc<CodeSpec>>>> =
    RwLock::new(BTreeMap::new());

/// Puts `plugin`'s codes in the layer, in place of any it had.
pub fn fill(plugin: &str, errors: &BTreeMap<String, CodeSpec>) {
    let codes = (errors.iter())
        .map(|(name, spec)| (name.clone(), Arc::new(spec.clone())))
        .collect();
    LAYER
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(plugin.to_string(), codes);
}

/// Takes `plugin`'s codes out of the layer.
pub fn clear(plugin: &str) {
    LAYER
        .write()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(plugin);
}

/// The keys of the plugin code `code` (`git/no_repo`); None for an `h7/`
/// code or one no loaded plugin declares.
pub fn get(code: &str) -> Option<Arc<CodeSpec>> {
    let (owner, name) = code.split_once('/')?;
    if owner == "h7" {
        return None;
    }
    let layer = LAYER.read().unwrap_or_else(PoisonError::into_inner);
    layer.get(owner)?.get(name).cloned()
}

/// The code that took the old plugin code `old` (`git/not_repo`) over:
/// one of the same plugin's codes whose `replaces` names it, as
/// `not_repo` or `git/not_repo`. None for an `h7/` code.
pub fn successor(old: &str) -> Option<String> {
    let (owner, name) = old.split_once('/')?;
    if owner == "h7" {
        return None;
    }
    let layer = LAYER.read().unwrap_or_else(PoisonError::into_inner);
    let (new, _) = layer
        .get(owner)?
        .iter()
        .find(|(_, spec)| (spec.replaces.iter()).any(|r| r == old || r == name))?;
    Some(format!("{owner}/{new}"))
}

/// Every plugin code in the layer, in code order.
pub fn list() -> Vec<(String, Arc<CodeSpec>)> {
    let layer = LAYER.read().unwrap_or_else(PoisonError::into_inner);
    (layer.iter())
        .flat_map(|(plugin, codes)| {
            (codes.iter()).map(move |(name, spec)| (format!("{plugin}/{name}"), Arc::clone(spec)))
        })
        .collect()
}

/// [`get`], as the runtime looks another plugin's code up.
pub fn lookup() -> Lookup {
    Arc::new(get)
}

/// [`successor`], as `h7:Is` follows another plugin's rename.
pub fn successors() -> Successor {
    Arc::new(successor)
}
