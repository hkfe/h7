//! What one plugin's manifest declared under `[services]`: each service
//! with its version range and its scopes, closed under what they imply.

use std::collections::{BTreeMap, BTreeSet};

use crate::error::{SCOPE_DENIED, SERVICE_UNDECLARED, SERVICE_VERSION, thrown};
use crate::registry::{self, Service};

/// One plugin's services. Shared by every table `h7:GetService` hands it,
/// whose methods check it on every call.
#[derive(Debug, Clone)]
pub struct Grant {
    plugin: String,
    services: BTreeMap<&'static str, Granted>,
}

#[derive(Debug, Clone)]
struct Granted {
    service: &'static Service,
    range: semver::VersionReq,
    scopes: BTreeSet<&'static str>,
}

impl Grant {
    /// A plugin that declares nothing yet.
    pub fn new(plugin: impl Into<String>) -> Self {
        Self {
            plugin: plugin.into(),
            services: BTreeMap::new(),
        }
    }

    /// The plugin's name.
    pub fn plugin(&self) -> &str {
        &self.plugin
    }

    /// Adds `[services] <key> = { version = range, scopes = [...] }`. The
    /// manifest was checked already, so an unknown key, range or scope is
    /// a caller's bug: the error says which.
    pub fn declare(&mut self, key: &str, range: &str, scopes: &[&str]) -> Result<(), String> {
        let service = registry::by_key(key).ok_or_else(|| format!("{key} is not a service"))?;
        let range = semver::VersionReq::parse(range)
            .map_err(|err| format!("{key}: version {range}: {err}"))?;
        let mut granted = BTreeSet::new();
        let mut todo: Vec<&str> = scopes.to_vec();
        while let Some(name) = todo.pop() {
            let scope = service
                .scope(name)
                .ok_or_else(|| format!("{key}: {name} is not one of its scopes"))?;
            if granted.insert(scope.name) {
                todo.extend(scope.implies);
            }
        }
        self.services.insert(
            service.name,
            Granted {
                service,
                range,
                scopes: granted,
            },
        );
        Ok(())
    }

    /// Whether the manifest declared the service (by name: `Sessions`).
    pub fn declares(&self, service: &str) -> bool {
        self.services.contains_key(service)
    }

    /// Each declared service by name, with its scopes, declared and
    /// implied, in name order.
    pub fn declared(&self) -> Vec<(&'static str, Vec<&'static str>)> {
        (self.services.values())
            .map(|g| (g.service.name, g.scopes.iter().copied().collect()))
            .collect()
    }

    /// Each declared service by manifest key (`sessions`), with the exact
    /// version this H7 provides (`2.0.0`): what `h7.Self.Services` holds.
    pub fn versions(&self) -> Vec<(&'static str, String)> {
        (self.services.values())
            .map(|g| {
                let (major, minor, patch) = g.service.version;
                (g.service.key, format!("{major}.{minor}.{patch}"))
            })
            .collect()
    }

    /// Whether the plugin holds the scope, declared or implied.
    pub fn has(&self, service: &str, scope: &str) -> bool {
        self.services
            .get(service)
            .is_some_and(|g| g.scopes.contains(scope))
    }

    /// The first declared or implied scope that forces an eager load
    /// (`approvals.narrow`), as (service name, scope).
    pub fn eager_scope(&self) -> Option<(&'static str, &'static str)> {
        self.services.values().find_map(|g| {
            (g.scopes.iter())
                .find(|s| g.service.scope(s).is_some_and(|scope| scope.eager))
                .map(|s| (g.service.name, *s))
        })
    }

    /// What a scoped method checks before it calls its host.
    pub fn require(&self, service: &str, scope: &str) -> mlua::Result<()> {
        let Some(granted) = self.services.get(service) else {
            return Err(self.undeclared(service));
        };
        if granted.scopes.contains(scope) {
            return Ok(());
        }
        Err(thrown(
            SCOPE_DENIED,
            format!(
                "{} needs the {scope} scope of {service}: add it to [services] {} in plugin.toml",
                self.plugin, granted.service.key
            ),
        ))
    }

    /// What `h7:GetService` checks: declared, and its range matches.
    pub(crate) fn check_service(&self, service: &'static Service) -> mlua::Result<()> {
        let Some(granted) = self.services.get(service.name) else {
            return Err(self.undeclared(service.name));
        };
        let (major, minor, patch) = service.version;
        let version = semver::Version::new(major.into(), minor.into(), patch.into());
        if granted.range.matches(&version) {
            return Ok(());
        }
        Err(thrown(
            SERVICE_VERSION,
            format!(
                "{} asks for {} {}, but H7 has {version}",
                self.plugin, service.key, granted.range
            ),
        ))
    }

    /// `h7/service_undeclared` for a service, known or not.
    pub(crate) fn undeclared(&self, service: &str) -> mlua::Error {
        match registry::service(service) {
            Some(svc) => thrown(
                SERVICE_UNDECLARED,
                format!(
                    "{} does not declare {} in [services] in plugin.toml",
                    self.plugin, svc.key
                ),
            ),
            None => thrown(SERVICE_UNDECLARED, format!("{service} is not a service")),
        }
    }
}
