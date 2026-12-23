"""Writes server/h7-api/src/gen/registry.rs: every service with its version,
scopes, parameters, sensitivity, plain words, tier limits and eager rules
(design spec 4.5, 12.2). Self-contained: std only.

Python 3.11 or newer, standard library only.
"""

from __future__ import annotations

from emit_common import PARAM_TYPES, RUST_HEADER, STABILITY, TIERS, level, one_of, rust_str, rust_strs, tiers, variant
from gen import Api, Service

PATH = "server/h7-api/src/gen/registry.rs"

PREAMBLE = """\
//! The plugin services: each one's version, scopes and parameters, how the
//! install prompt shows it, the tiers a scope is limited to, and the scopes
//! that load a plugin eagerly (design spec 4.5 and 12.2).

/// The API epoch: the major version every service starts at.
pub const EPOCH: u32 = {epoch};
"""

TYPES = """
/// A service's version, scopes and parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Service {
    /// What `h7:GetService` takes: `Sessions`.
    pub name: &'static str,
    /// The `[services]` key in `plugin.toml`: `sessions`.
    pub key: &'static str,
    pub version: (u32, u32, u32),
    pub set: Set,
    pub stability: Stability,
    pub sensitivity: Sensitivity,
    /// The install prompt's line; `{param}` is filled with a parameter.
    pub plain: &'static str,
    /// The services it needs, by name.
    pub depends: &'static [&'static str],
    pub scopes: &'static [Scope],
    pub params: &'static [Param],
}

/// A named scope: `sessions.drive`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Scope {
    pub name: &'static str,
    /// What it lets the plugin do, for the prompt.
    pub plain: &'static str,
    /// Its own sensitivity, when higher than the service's.
    pub sensitivity: Option<Sensitivity>,
    /// The scopes it grants too.
    pub implies: &'static [&'static str],
    /// Declaring it loads the plugin eagerly.
    pub eager: bool,
    /// The tiers that may declare it; empty for every tier.
    pub tiers: &'static [Tier],
}

/// A parameter: Net `hosts`, Fs `read`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Param {
    pub name: &'static str,
    pub kind: ParamKind,
    pub required: bool,
    /// The values it may hold; empty for any.
    pub values: &'static [&'static str],
    /// Its clause in the prompt; `{name}` is filled with its values.
    pub plain: Option<&'static str>,
    /// For a paths parameter: each token and the tiers that may use it.
    pub token_tiers: &'static [(&'static str, &'static [Tier])],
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

/// The service `h7:GetService(name)` names.
pub fn service(name: &str) -> Option<&'static Service> {
    SERVICES.iter().find(|s| s.name == name)
}

/// The service a `[services]` key names.
pub fn by_key(key: &str) -> Option<&'static Service> {
    SERVICES.iter().find(|s| s.key == key)
}
"""


def _enum(doc: str, name: str, words: list[str]) -> list[str]:
    lines = [f"/// {doc}", "#[derive(Debug, Clone, Copy, PartialEq, Eq)]", f"pub enum {name} {{"]
    lines += [f"    {variant(w)}," for w in words]
    lines += ["}", ""]
    lines += [f"impl {name} {{", "    /// Its word in apis/.", "    pub fn as_str(self) -> &'static str {", "        match self {"]
    lines += [f"            {name}::{variant(w)} => {rust_str(w)}," for w in words]
    lines += ["        }", "    }", "}", ""]
    return lines


def _tiers(items: list[str]) -> str:
    return "&[" + ", ".join(f"Tier::{variant(t)}" for t in items) + "]"


def _scope(api: Api, svc: Service, name: str, meta: dict) -> list[str]:
    what = f"scope {name}: "
    sens = meta.get("sensitivity")
    sens_text = "None" if sens is None else f"Some(Sensitivity::{variant(level(svc, what, sens, api.sensitivity))})"
    return [
        "            Scope {",
        f"                name: {rust_str(name)},",
        f"                plain: {rust_str(str(meta.get('plain', '')))},",
        f"                sensitivity: {sens_text},",
        f"                implies: {rust_strs(list(meta.get('implies', [])))},",
        f"                eager: {'true' if meta.get('eager') else 'false'},",
        f"                tiers: {_tiers(tiers(svc, f'scope {name}', meta.get('tiers', [])))},",
        "            },",
    ]


def _param(svc: Service, name: str, meta: dict) -> list[str]:
    kind = one_of(svc, f"parameter {name}: type", meta.get("type"), PARAM_TYPES)
    plain = meta.get("plain")
    token_tiers = ", ".join(
        f"({rust_str(token)}, {_tiers(tiers(svc, f'parameter {name}: {token}', allowed))})"
        for token, allowed in meta.get("token_tiers", {}).items()
    )
    return [
        "            Param {",
        f"                name: {rust_str(name)},",
        f"                kind: ParamKind::{variant(kind)},",
        f"                required: {'true' if meta.get('required') else 'false'},",
        f"                values: {rust_strs(list(meta.get('values', [])))},",
        f"                plain: {'None' if plain is None else f'Some({rust_str(str(plain))})'},",
        f"                token_tiers: &[{token_tiers}],",
        "            },",
    ]


def _list(field: str, items: list[str]) -> list[str]:
    if not items:
        return [f"        {field}: &[],"]
    return [f"        {field}: &[", *items, "        ],"]


def _service(api: Api, svc: Service) -> list[str]:
    major, minor, patch = svc.version
    one_of(svc, "stability", svc.stability, STABILITY)
    scopes = [line for name, meta in svc.scopes.items() for line in _scope(api, svc, name, meta)]
    params = [line for name, meta in svc.params.items() for line in _param(svc, name, meta)]
    return [
        "    Service {",
        f"        name: {rust_str(svc.name)},",
        f"        key: {rust_str(svc.key)},",
        f"        version: ({major}, {minor}, {patch}),",
        f"        set: Set::{variant(svc.set)},",
        f"        stability: Stability::{variant(svc.stability)},",
        f"        sensitivity: Sensitivity::{variant(level(svc, '', svc.sensitivity, api.sensitivity))},",
        f"        plain: {rust_str(svc.plain)},",
        f"        depends: {rust_strs(svc.depends)},",
        *_list("scopes", scopes),
        *_list("params", params),
        "    },",
    ]


def emit(api: Api) -> dict[str, str]:
    lines = [RUST_HEADER + PREAMBLE.format(epoch=api.epoch)]
    lines += _enum("A service set (apis.toml [sets]), in index order.", "Set", list(api.sets))
    lines += _enum("How a service shows in the install prompt (apis.toml [sensitivity]).", "Sensitivity",
                   list(api.sensitivity))
    lines += _enum("Whether a service may still change in a minor version.", "Stability", STABILITY)
    lines += _enum("A plugin's trust tier (spec 9.2).", "Tier", TIERS)
    lines += _enum("What a parameter lists.", "ParamKind", PARAM_TYPES)
    lines.append(TYPES.lstrip("\n"))
    lines.append("/// Every service, in apis.toml order.")
    lines.append("pub const SERVICES: &[Service] = &[")
    for svc in api.services:
        lines += _service(api, svc)
    lines.append("];")
    return {PATH: "\n".join(lines) + "\n"}
