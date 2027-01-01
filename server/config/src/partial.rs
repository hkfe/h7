//! One layer's `[limits]`, `[isolation]`, `[plugins] dev`, `[hooks]`,
//! `[keys]` and `[aliases]`, merging layers, and turning the result into
//! checked values.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use serde::de::DeserializeOwned;

use crate::isolation::defaults as iso;
use crate::keys::{self, Keys};
use crate::limits::{self, Range, defaults as lim};
use crate::rate::RateLimits;
use crate::{ConfigError, Enforce, Host, HotMemory, Isolation, Level, Limits, Origins, Source};

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartialLimits {
    pub hot_memory_mb: Option<HotMemory>,
    pub warm_threads: Option<u32>,
    pub mailbox: Option<u32>,
    pub helper_queue: Option<u32>,
    pub helper_timeout_s: Option<u32>,
    pub plugin_agents: Option<u32>,
    pub sync_window_ms: Option<u32>,
    pub log_size_mb: Option<u32>,
    pub log_files: Option<u32>,
    pub process_pool: Option<u32>,
    /// `[limits.rate]`, raw until `resolve` checks it (layers merge it
    /// entry by entry).
    pub rate: Option<toml::Table>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartialIsolation {
    pub default: Option<Level>,
    pub swarm_workers: Option<Level>,
    pub max: Option<Level>,
}

/// The `[plugins]` keys read here. The table's other keys belong to
/// other parts of H7 and are ignored.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct PartialPlugins {
    /// Folders loaded as dev plugins, one plugin each. A later layer's
    /// list replaces an earlier one.
    pub dev: Option<Vec<PathBuf>>,
}

/// `[hooks]`: what plugins' hook points may do (plugin API v3 8.3).
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PartialHooks {
    pub max_continues: Option<u32>,
}

/// `[hooks]`, checked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Hooks {
    /// How many times `turn.on_stop` may keep the agent going after one
    /// message of the person's. 0 turns continues off.
    pub max_continues: u32,
}

impl Hooks {
    /// The built-in `hooks.max_continues`.
    pub const MAX_CONTINUES: u32 = 3;
    /// The most `hooks.max_continues` may be.
    pub const MAX_CONTINUES_MAX: u32 = 100;
}

impl Default for Hooks {
    fn default() -> Hooks {
        Hooks {
            max_continues: Hooks::MAX_CONTINUES,
        }
    }
}

impl PartialHooks {
    /// Fills defaults and checks every value.
    pub fn resolve(&self, origins: &Origins) -> Result<Hooks, ConfigError> {
        let max_continues = self.max_continues.unwrap_or(Hooks::MAX_CONTINUES);
        if max_continues > Hooks::MAX_CONTINUES_MAX {
            return Err(ConfigError::HooksRange {
                at: origins.of("hooks.max_continues"),
                key: "max_continues",
                value: u64::from(max_continues),
                min: 0,
                max: u64::from(Hooks::MAX_CONTINUES_MAX),
            });
        }
        Ok(Hooks { max_continues })
    }
}

/// The `[limits]`, `[isolation]`, `[plugins]`, `[hooks]`, `[keys]` and
/// `[aliases]` parts of one layer. Other tables in the file belong to
/// other parts of H7 and are ignored here.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Partial {
    pub limits: PartialLimits,
    pub isolation: PartialIsolation,
    pub plugins: PartialPlugins,
    pub hooks: PartialHooks,
    pub keys: Keys,
    /// Each command alias, to the command it runs.
    pub aliases: BTreeMap<String, String>,
}

/// The table `name` of `root`, if there is one.
fn table<'a>(
    root: &'a toml::Table,
    name: &'static str,
    at: &Source,
) -> Result<Option<&'a toml::Table>, ConfigError> {
    match root.get(name) {
        None => Ok(None),
        Some(toml::Value::Table(table)) => Ok(Some(table)),
        Some(_) => Err(ConfigError::NotATable {
            at: at.clone(),
            section: name,
        }),
    }
}

fn section<T: DeserializeOwned + Default>(
    root: &toml::Table,
    name: &'static str,
    at: &Source,
) -> Result<T, ConfigError> {
    match root.get(name) {
        None => Ok(T::default()),
        Some(toml::Value::Table(table)) => {
            toml::Value::Table(table.clone())
                .try_into()
                .map_err(|error| ConfigError::Shape {
                    at: at.clone(),
                    section: name,
                    error: Box::new(error),
                })
        }
        Some(_) => Err(ConfigError::NotATable {
            at: at.clone(),
            section: name,
        }),
    }
}

/// For each listed field `top` sets: copy it into `base` and record `at`.
macro_rules! lay {
    ($base:expr, $top:expr, $origins:expr, $at:expr, $section:literal, [$($field:ident),*]) => {
        $(
            if let Some(value) = $top.$field {
                $base.$field = Some(value);
                $origins.set(concat!($section, ".", stringify!($field)).to_string(), $at.clone());
            }
        )*
    };
}

impl Partial {
    /// A dev folder is placed as it is read: `~` is the home folder, and
    /// a relative path is relative to the file that names it.
    pub fn from_root(root: &toml::Table, at: &Source) -> Result<Partial, ConfigError> {
        let limits = section(root, "limits", at)?;
        let isolation = section(root, "isolation", at)?;
        let mut plugins: PartialPlugins = section(root, "plugins", at)?;
        let hooks = section(root, "hooks", at)?;
        if let Some(dev) = plugins.dev.as_mut() {
            let base = match at {
                Source::File(file) => file.parent(),
                _ => None,
            };
            let home = std::env::home_dir();
            for dir in dev.iter_mut() {
                *dir = place_dev(dir, base, home.as_deref());
            }
        }
        let keys = match table(root, "keys", at)? {
            Some(t) => Keys::from_table(t, at)?,
            None => Keys::default(),
        };
        let aliases = match table(root, "aliases", at)? {
            Some(t) => keys::aliases(t, at)?,
            None => BTreeMap::new(),
        };
        Ok(Partial {
            limits,
            isolation,
            plugins,
            hooks,
            keys,
            aliases,
        })
    }

    /// Lays `top` over `self`: every key `top` sets wins, and `origins`
    /// records `at` for it. `[limits.rate]` merges key by key.
    pub fn merge(&mut self, top: Partial, at: &Source, origins: &mut Origins) {
        let l = top.limits;
        lay!(
            self.limits,
            l,
            origins,
            at,
            "limits",
            [
                hot_memory_mb,
                warm_threads,
                mailbox,
                helper_queue,
                helper_timeout_s,
                plugin_agents,
                sync_window_ms,
                log_size_mb,
                log_files,
                process_pool
            ]
        );
        if let Some(rate) = l.rate {
            let base = self.limits.rate.get_or_insert_with(toml::Table::new);
            for (key, value) in rate {
                origins.set(crate::rate::origin_key(&key), at.clone());
                base.insert(key, value);
            }
        }
        let i = top.isolation;
        lay!(
            self.isolation,
            i,
            origins,
            at,
            "isolation",
            [default, swarm_workers, max]
        );
        let p = top.plugins;
        lay!(self.plugins, p, origins, at, "plugins", [dev]);
        let h = top.hooks;
        lay!(self.hooks, h, origins, at, "hooks", [max_continues]);
        self.keys.merge(top.keys);
        self.aliases.extend(top.aliases);
    }

    /// Fills defaults and checks every value; errors name the layer that
    /// set the bad value.
    pub fn resolve(
        self,
        origins: &Origins,
        host: Host,
    ) -> Result<(Limits, Isolation), ConfigError> {
        let p = self.limits;
        let hot_memory = p.hot_memory_mb.unwrap_or(HotMemory::Auto);
        let hot_memory_mb = match hot_memory {
            HotMemory::Auto => host.auto_hot_memory_mb(),
            HotMemory::Mb(mb) => {
                // On a host with less RAM than the minimum, the minimum is
                // still allowed (as "auto" gives), so the range is never empty.
                let max = if host.total_ram_mb > 0 {
                    host.total_ram_mb.max(limits::HOT_MEMORY_MIN_MB)
                } else {
                    u64::MAX
                };
                let range = Range {
                    key: "hot_memory_mb",
                    min: limits::HOT_MEMORY_MIN_MB,
                    max,
                };
                check(origins, range, mb)?;
                mb
            }
        };
        let limits = Limits {
            hot_memory,
            hot_memory_mb,
            warm_threads: num(
                origins,
                limits::WARM_THREADS,
                p.warm_threads,
                lim::WARM_THREADS,
            )?,
            mailbox: num(origins, limits::MAILBOX, p.mailbox, lim::MAILBOX)?,
            helper_queue: num(
                origins,
                limits::HELPER_QUEUE,
                p.helper_queue,
                lim::HELPER_QUEUE,
            )?,
            helper_timeout_s: num(
                origins,
                limits::HELPER_TIMEOUT_S,
                p.helper_timeout_s,
                lim::HELPER_TIMEOUT_S,
            )?,
            plugin_agents: num(
                origins,
                limits::PLUGIN_AGENTS,
                p.plugin_agents,
                lim::PLUGIN_AGENTS,
            )?,
            sync_window_ms: num(
                origins,
                limits::SYNC_WINDOW_MS,
                p.sync_window_ms,
                lim::SYNC_WINDOW_MS,
            )?,
            log_size_mb: num(
                origins,
                limits::LOG_SIZE_MB,
                p.log_size_mb,
                lim::LOG_SIZE_MB,
            )?,
            log_files: num(origins, limits::LOG_FILES, p.log_files, lim::LOG_FILES)?,
            process_pool: num(
                origins,
                limits::PROCESS_POOL,
                p.process_pool,
                lim::PROCESS_POOL,
            )?,
            rate: RateLimits::parse(&p.rate.unwrap_or_default(), origins)?,
        };
        Ok((limits, resolve_isolation(self.isolation, origins)?))
    }
}

/// `dir` with a leading `~` made the home folder and a relative path
/// joined to `base`. Without a home folder `~` stays as written.
pub fn place_dev(dir: &Path, base: Option<&Path>, home: Option<&Path>) -> PathBuf {
    let mut parts = dir.components();
    if parts.next().is_some_and(|c| c.as_os_str() == "~") {
        return match home {
            Some(home) if parts.as_path().as_os_str().is_empty() => home.to_path_buf(),
            Some(home) => home.join(parts.as_path()),
            None => dir.to_path_buf(),
        };
    }
    match base {
        Some(base) if dir.is_relative() => base.join(dir),
        _ => dir.to_path_buf(),
    }
}

fn num(
    origins: &Origins,
    range: Range,
    set: Option<u32>,
    default: u32,
) -> Result<u32, ConfigError> {
    let value = set.unwrap_or(default);
    check(origins, range, u64::from(value))?;
    Ok(value)
}

fn check(origins: &Origins, range: Range, value: u64) -> Result<(), ConfigError> {
    if (range.min..=range.max).contains(&value) {
        return Ok(());
    }
    Err(ConfigError::Range {
        at: origins.of(&format!("limits.{}", range.key)),
        key: range.key,
        value,
        min: range.min,
        max: range.max,
    })
}

fn resolve_isolation(p: PartialIsolation, origins: &Origins) -> Result<Isolation, ConfigError> {
    let max = p.max.unwrap_or(iso::MAX);
    let default = p.default.unwrap_or(iso::DEFAULT);
    // The built-in swarm level follows a lower max; a level the user set
    // is checked instead.
    let swarm_workers = p.swarm_workers.unwrap_or(iso::SWARM_WORKERS.min(max));
    for (key, level) in [("default", default), ("swarm_workers", swarm_workers)] {
        let at = origins.of(&format!("isolation.{key}"));
        if level > max {
            let max_at = origins.of("isolation.max");
            return Err(ConfigError::AboveMax {
                at,
                key,
                level,
                max,
                max_at,
            });
        }
        if level.enforce(Enforce::V0_6).is_none() {
            return Err(ConfigError::Unenforceable { at, key, level });
        }
    }
    Ok(Isolation {
        default,
        swarm_workers,
        max,
    })
}
