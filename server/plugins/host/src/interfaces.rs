//! Named interfaces (plugin API v3 13.2): what a plugin may provide under
//! `[provides]` and use under `[uses]`.
//!
//! H7 defines the interfaces it calls, each in
//! `server/plugins/interfaces/<name>/<major>.d.luau`. An interface is
//! either an export interface, whose provider's `Exports` type must have
//! every field of the interface's `Interface` type, or a mount interface,
//! whose provider must declare the mount it names. When several plugins
//! provide one, the setting `interfaces/<name>` picks the winner.

use std::collections::BTreeMap;

use h7_errors::{Code, codes};
use semver::{Version, VersionReq};

/// What a provider gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// Exported functions: the provider's `Exports` type has every field
    /// of the interface file's `export type Interface`.
    Export,
    /// A mount of this id, which the client opens and feeds.
    Mount(&'static str),
}

/// One version of an interface H7 defines.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Interface {
    pub name: &'static str,
    pub major: u64,
    /// The newest minor version of this major.
    pub minor: u64,
    pub kind: Kind,
    /// The `<major>.d.luau` file.
    pub types: &'static str,
}

impl Interface {
    /// Its version, `<major>.<minor>.0`.
    pub fn version(&self) -> Version {
        Version::new(self.major, self.minor, 0)
    }

    /// Whether a provider of `version` gives it: the same major, and no
    /// newer minor than H7 defines.
    pub fn takes(&self, version: &Version) -> bool {
        version.major == self.major && version.minor <= self.minor
    }
}

/// The interfaces H7 defines.
pub const INTERFACES: &[Interface] = &[Interface {
    name: "picker",
    major: 1,
    minor: 0,
    kind: Kind::Mount("picker"),
    types: include_str!("../../interfaces/picker/1.d.luau"),
}];

/// The type an export interface's file declares for its functions.
pub const EXPORT_TYPE: &str = "Interface";

/// The setting that picks among the providers of `name`.
pub fn setting(name: &str) -> String {
    format!("interfaces/{name}")
}

/// Every version of interface `name` in `defs`.
pub fn named<'a>(defs: &'a [Interface], name: &str) -> impl Iterator<Item = &'a Interface> {
    let name = name.to_string();
    defs.iter().filter(move |i| i.name == name)
}

/// The definition a provider of `name` at `version` gives, if H7 has one.
pub fn provided<'a>(defs: &'a [Interface], name: &str, version: &Version) -> Option<&'a Interface> {
    named(defs, name).find(|i| i.takes(version))
}

/// The definitions a user of `name` in `range` accepts.
pub fn accepted<'a>(
    defs: &'a [Interface],
    name: &str,
    range: &VersionReq,
) -> impl Iterator<Item = &'a Interface> {
    let range = range.clone();
    named(defs, name).filter(move |i| range.matches(&i.version()))
}

/// The names of the interfaces in `defs`, sorted, once each.
pub fn names(defs: &[Interface]) -> Vec<&'static str> {
    let mut out: Vec<&'static str> = defs.iter().map(|i| i.name).collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// A version as `[provides]` writes it: `"1.0"`, or a full `"1.0.0"`.
pub fn parse_version(text: &str) -> Option<Version> {
    let parts: Vec<&str> = text.split('.').collect();
    let num = |s: &str| -> Option<u64> {
        (!s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
            .then(|| s.parse().ok())
            .flatten()
    };
    match parts.as_slice() {
        [major, minor] => Some(Version::new(num(major)?, num(minor)?, 0)),
        [major, minor, patch] => Some(Version::new(num(major)?, num(minor)?, num(patch)?)),
        _ => None,
    }
}

/// The plugin that provides an interface: the one the setting names when
/// it is still a provider, else the first by name. `providers` is sorted.
pub fn winner<'a>(providers: &'a [String], chosen: Option<&str>) -> Option<&'a String> {
    chosen
        .and_then(|c| providers.iter().find(|p| p.as_str() == c))
        .or_else(|| providers.first())
}

/// The plugin whose exports `Plugins:Interface(name)` calls, for a
/// plugin whose `[uses]` is `uses`: the [`winner`] among `providers` (each
/// plugin providing `name`, with its version), where `chosen` is the
/// setting's value. Refused when `name` is not used, nobody provides it,
/// the winner's version is outside the range, or it is a mount
/// interface, which has nothing to call.
pub fn resolve(
    defs: &[Interface],
    uses: &BTreeMap<String, VersionReq>,
    providers: &BTreeMap<String, Version>,
    chosen: Option<&str>,
    name: &str,
) -> Result<String, (Code, String)> {
    let Some(range) = uses.get(name) else {
        return Err((
            codes::legacy::DEP_MISSING,
            format!("{name} is not under [uses] in plugin.toml"),
        ));
    };
    let names: Vec<String> = providers.keys().cloned().collect();
    let Some(plugin) = winner(&names, chosen) else {
        return Err((
            codes::PLUGIN_EXPORT_MISSING,
            format!("no installed plugin provides {name}"),
        ));
    };
    let version = &providers[plugin];
    if !range.matches(version) {
        return Err((
            codes::PLUGIN_EXPORT_VERSION,
            format!(
                "{plugin} provides {name} {}.{}, outside {range}",
                version.major, version.minor
            ),
        ));
    }
    if let Some(Kind::Mount(id)) = provided(defs, name, version).map(|i| i.kind) {
        return Err((
            codes::BAD_ARGUMENT,
            format!("{name} is drawn in the mount {id:?}: it has no exports to call"),
        ));
    }
    Ok(plugin.clone())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn picker_is_a_mount_interface_with_its_file() {
        let picker = provided(INTERFACES, "picker", &Version::new(1, 0, 0)).unwrap();
        assert_eq!(picker.kind, Kind::Mount("picker"));
        assert!(picker.types.contains("export type PickerShown"));
        assert!(provided(INTERFACES, "picker", &Version::new(2, 0, 0)).is_none());
        assert!(provided(INTERFACES, "picker", &Version::new(1, 1, 0)).is_none());
        assert_eq!(names(INTERFACES), ["picker"]);
    }

    #[test]
    fn versions_take_two_or_three_parts() {
        assert_eq!(parse_version("1.0"), Some(Version::new(1, 0, 0)));
        assert_eq!(parse_version("1.2.3"), Some(Version::new(1, 2, 3)));
        for bad in ["1", "1.x", "", "1..0", "1.0.0.0", "^1.0"] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
    }

    #[test]
    fn the_setting_picks_and_the_first_by_name_wins_without_it() {
        let providers = vec!["alpha".to_string(), "zed".to_string()];
        assert_eq!(winner(&providers, None).unwrap(), "alpha");
        assert_eq!(winner(&providers, Some("zed")).unwrap(), "zed");
        // A choice that no longer provides it falls back.
        assert_eq!(winner(&providers, Some("gone")).unwrap(), "alpha");
        assert!(winner(&[], Some("zed")).is_none());
        assert_eq!(setting("picker"), "interfaces/picker");
    }

    const STATUS: Interface = Interface {
        name: "status",
        major: 1,
        minor: 2,
        kind: Kind::Export,
        types: "",
    };

    #[test]
    fn resolve_follows_the_setting_and_refuses_with_codes() {
        let defs = [STATUS, INTERFACES[0]];
        let uses = BTreeMap::from([
            ("status".to_string(), VersionReq::parse("^1.1").unwrap()),
            ("picker".to_string(), VersionReq::parse("^1.0").unwrap()),
        ]);
        let two = BTreeMap::from([
            ("alpha".to_string(), Version::new(1, 2, 0)),
            ("zed".to_string(), Version::new(1, 1, 0)),
        ]);
        // Two providers: the setting picks; without it the first by name.
        assert_eq!(
            resolve(&defs, &uses, &two, None, "status").unwrap(),
            "alpha"
        );
        assert_eq!(
            resolve(&defs, &uses, &two, Some("zed"), "status").unwrap(),
            "zed"
        );
        let code = |r: Result<String, (Code, String)>| r.unwrap_err().0;
        assert_eq!(
            code(resolve(&defs, &uses, &two, None, "other")),
            codes::legacy::DEP_MISSING
        );
        assert_eq!(
            code(resolve(&defs, &uses, &BTreeMap::new(), None, "status")),
            codes::PLUGIN_EXPORT_MISSING
        );
        let old = BTreeMap::from([("alpha".to_string(), Version::new(1, 0, 0))]);
        assert_eq!(
            code(resolve(&defs, &uses, &old, None, "status")),
            codes::PLUGIN_EXPORT_VERSION
        );
        let picker = BTreeMap::from([("pick".to_string(), Version::new(1, 0, 0))]);
        assert_eq!(
            code(resolve(&defs, &uses, &picker, None, "picker")),
            codes::BAD_ARGUMENT
        );
    }
}
