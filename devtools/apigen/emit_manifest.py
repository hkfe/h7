"""Writes server/h7-manifest/src/gen/services.rs, and the same file in the
0.6 plugin host (server/plugins/host/src/manifest/gen/services.rs, a port of
h7-manifest until the 0.5 crate goes): what plugin.toml's
`[services]` may say. The keys, scopes (with what they imply, their tier
limits and whether they load a plugin eagerly) and parameters (with the
tokens only some tiers may use). It replaces
the hand-written permission lists (design spec 12.2, audit #1). The words
the user reads stay in the registry (emit_registry).

Python 3.11 or newer, standard library only.
"""

from __future__ import annotations

from emit_common import PARAM_TYPES, RUST_HEADER, one_of, rust_str, rust_strs, tiers
from gen import Api, Service

PATH = "server/h7-manifest/src/gen/services.rs"
#: The 0.6 plugin host's copy of h7-manifest reads the same table.
HOST_PATH = "server/plugins/host/src/manifest/gen/services.rs"

PREAMBLE = """\
//! The services a plugin may declare under `[services]` in `plugin.toml`,
//! with their scopes and parameters. Made from apis/ (design spec 12.2).

/// One service a plugin may declare.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Service {
    /// Its `[services]` key: `sessions`.
    pub key: &'static str,
    /// Its version: a declared range must match it.
    pub version: (u32, u32, u32),
    pub scopes: &'static [Scope],
    pub params: &'static [Param],
}

/// A named scope, in `scopes = [...]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    pub name: &'static str,
    /// The scopes it grants too.
    pub implies: &'static [&'static str],
    /// The tiers that may declare it (`official`, ...); empty for every tier.
    pub tiers: &'static [&'static str],
    /// Declaring it loads the plugin eagerly.
    pub eager: bool,
}

/// A parameter: `hosts = [...]`, `read = [...]`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Param {
    pub name: &'static str,
    /// `paths`, `programs`, `hosts`, `enum-list` or `tool-list`.
    pub kind: &'static str,
    pub required: bool,
    /// The values it may hold; empty for any.
    pub values: &'static [&'static str],
    /// Tokens only some tiers may use, with those tiers: `("$home", &["official"])`.
    pub token_tiers: &'static [(&'static str, &'static [&'static str])],
}

impl Service {
    /// The named scope.
    pub fn scope(&self, name: &str) -> Option<&'static Scope> {
        self.scopes.iter().find(|s| s.name == name)
    }

    /// The named parameter.
    pub fn param(&self, name: &str) -> Option<&'static Param> {
        self.params.iter().find(|p| p.name == name)
    }
}

/// The service `key` names, if any.
pub fn get(key: &str) -> Option<&'static Service> {
    SERVICES.iter().find(|s| s.key == key)
}

/// Every service's key, in apis.toml order.
pub fn keys() -> impl Iterator<Item = &'static str> {
    SERVICES.iter().map(|s| s.key)
}

/// Every service, in apis.toml order.
pub const SERVICES: &[Service] = &[
"""


def _token_tiers(svc: Service, name: str, meta: dict) -> str:
    return ", ".join(
        f"({rust_str(token)}, {rust_strs(tiers(svc, f'parameter {name}: {token}', allowed))})"
        for token, allowed in meta.get("token_tiers", {}).items()
    )


def _service(svc: Service) -> list[str]:
    major, minor, patch = svc.version
    lines = ["    Service {", f"        key: {rust_str(svc.key)},", f"        version: ({major}, {minor}, {patch}),"]
    scopes = []
    for name, meta in svc.scopes.items():
        scopes += [
            "            Scope {",
            f"                name: {rust_str(name)},",
            f"                implies: {rust_strs(list(meta.get('implies', [])))},",
            f"                tiers: {rust_strs(tiers(svc, f'scope {name}', meta.get('tiers', [])))},",
            f"                eager: {'true' if meta.get('eager') else 'false'},",
            "            },",
        ]
    params = []
    for name, meta in svc.params.items():
        params += [
            "            Param {",
            f"                name: {rust_str(name)},",
            f"                kind: {rust_str(one_of(svc, f'parameter {name}: type', meta.get('type'), PARAM_TYPES))},",
            f"                required: {'true' if meta.get('required') else 'false'},",
            f"                values: {rust_strs(list(meta.get('values', [])))},",
            f"                token_tiers: &[{_token_tiers(svc, name, meta)}],",
            "            },",
        ]
    for field, items in (("scopes", scopes), ("params", params)):
        lines += [f"        {field}: &[],"] if not items else [f"        {field}: &[", *items, "        ],"]
    return lines + ["    },"]


def emit(api: Api) -> dict[str, str]:
    lines = [RUST_HEADER + PREAMBLE.rstrip("\n")]
    for svc in api.services:
        lines += _service(svc)
    lines.append("];")
    text = "\n".join(lines) + "\n"
    return {PATH: text, HOST_PATH: text}
