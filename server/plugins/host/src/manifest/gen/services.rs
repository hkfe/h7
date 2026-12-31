// Written by devtools/apigen from apis/ until 0.6.1 removed both: edit by
// hand. Declared with #[rustfmt::skip].
//! The services a plugin may declare under `[services]` in `plugin.toml`,
//! with their scopes and parameters (design spec 12.2).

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
    Service {
        key: "ui",
        version: (2, 0, 0),
        scopes: &[],
        params: &[],
    },
    Service {
        key: "input",
        version: (2, 0, 0),
        scopes: &[],
        params: &[],
    },
    Service {
        key: "theme",
        version: (2, 0, 0),
        scopes: &[
            Scope {
                name: "define",
                implies: &[],
                tiers: &[],
                eager: false,
            },
        ],
        params: &[],
    },
    Service {
        key: "sessions",
        version: (2, 1, 0),
        scopes: &[
            Scope {
                name: "read",
                implies: &[],
                tiers: &[],
                eager: false,
            },
            Scope {
                name: "drive",
                implies: &["read"],
                tiers: &[],
                eager: false,
            },
            Scope {
                name: "swap",
                implies: &["read"],
                tiers: &[],
                eager: false,
            },
            Scope {
                name: "bypass",
                implies: &["drive"],
                tiers: &[],
                eager: false,
            },
        ],
        params: &[],
    },
    Service {
        key: "chat",
        version: (2, 0, 0),
        scopes: &[
            Scope {
                name: "read",
                implies: &[],
                tiers: &[],
                eager: false,
            },
            Scope {
                name: "write",
                implies: &["read"],
                tiers: &[],
                eager: false,
            },
        ],
        params: &[],
    },
    Service {
        key: "settings",
        version: (2, 0, 0),
        scopes: &[],
        params: &[],
    },
    Service {
        key: "storage",
        version: (2, 0, 0),
        scopes: &[],
        params: &[],
    },
    Service {
        key: "net",
        version: (2, 0, 0),
        scopes: &[],
        params: &[
            Param {
                name: "hosts",
                kind: "hosts",
                required: true,
                values: &[],
                token_tiers: &[],
            },
        ],
    },
    Service {
        key: "exec",
        version: (2, 0, 0),
        scopes: &[],
        params: &[
            Param {
                name: "programs",
                kind: "programs",
                required: true,
                values: &[],
                token_tiers: &[],
            },
        ],
    },
    Service {
        key: "fs",
        version: (2, 0, 0),
        scopes: &[],
        params: &[
            Param {
                name: "read",
                kind: "paths",
                required: false,
                values: &[],
                token_tiers: &[("$home", &["official", "verified", "unverified"])],
            },
            Param {
                name: "write",
                kind: "paths",
                required: false,
                values: &[],
                token_tiers: &[("$home", &["official", "verified", "unverified"])],
            },
        ],
    },
    Service {
        key: "secrets",
        version: (2, 0, 0),
        scopes: &[],
        params: &[],
    },
    Service {
        key: "notify",
        version: (2, 0, 0),
        scopes: &[],
        params: &[],
    },
    Service {
        key: "presence",
        version: (2, 0, 0),
        scopes: &[],
        params: &[
            Param {
                name: "providers",
                kind: "enum-list",
                required: true,
                values: &["discord"],
                token_tiers: &[],
            },
        ],
    },
    Service {
        key: "clipboard",
        version: (2, 0, 0),
        scopes: &[
            Scope {
                name: "read",
                implies: &[],
                tiers: &[],
                eager: false,
            },
        ],
        params: &[],
    },
    Service {
        key: "plugins",
        version: (2, 0, 0),
        scopes: &[
            Scope {
                name: "manage",
                implies: &[],
                tiers: &["official"],
                eager: false,
            },
        ],
        params: &[],
    },
    Service {
        key: "tasks",
        version: (2, 0, 0),
        scopes: &[],
        params: &[],
    },
    Service {
        key: "log",
        version: (2, 0, 0),
        scopes: &[],
        params: &[],
    },
    Service {
        key: "agents",
        version: (2, 0, 0),
        scopes: &[
            Scope {
                name: "read",
                implies: &[],
                tiers: &[],
                eager: false,
            },
            Scope {
                name: "start",
                implies: &["read"],
                tiers: &[],
                eager: false,
            },
        ],
        params: &[],
    },
    Service {
        key: "approvals",
        version: (2, 0, 0),
        scopes: &[
            Scope {
                name: "observe",
                implies: &[],
                tiers: &[],
                eager: false,
            },
            Scope {
                name: "narrow",
                implies: &["observe"],
                tiers: &[],
                eager: true,
            },
        ],
        params: &[],
    },
    Service {
        key: "history",
        version: (2, 0, 0),
        scopes: &[
            Scope {
                name: "usage",
                implies: &[],
                tiers: &[],
                eager: false,
            },
            Scope {
                name: "read",
                implies: &["usage"],
                tiers: &[],
                eager: false,
            },
        ],
        params: &[],
    },
    Service {
        key: "model",
        version: (2, 0, 0),
        scopes: &[],
        params: &[],
    },
    Service {
        key: "tools",
        version: (2, 0, 0),
        scopes: &[],
        params: &[
            Param {
                name: "tools",
                kind: "tool-list",
                required: true,
                values: &[],
                token_tiers: &[],
            },
        ],
    },
    Service {
        key: "prompt",
        version: (2, 0, 0),
        scopes: &[],
        params: &[],
    },
    Service {
        key: "workspace",
        version: (2, 0, 0),
        scopes: &[],
        params: &[],
    },
    Service {
        key: "git",
        version: (2, 0, 0),
        scopes: &[
            Scope {
                name: "read",
                implies: &[],
                tiers: &[],
                eager: false,
            },
            // 0.6 moved `git.fetch` from `git:write` to `git:remote`; `write`
            // brings `remote` so a 0.5 manifest keeps its grant.
            Scope {
                name: "write",
                implies: &["read", "remote"],
                tiers: &[],
                eager: false,
            },
            Scope {
                name: "remote",
                implies: &["read"],
                tiers: &[],
                eager: false,
            },
        ],
        params: &[],
    },
    Service {
        key: "backends",
        version: (2, 1, 0),
        scopes: &[
            Scope {
                name: "hooks",
                implies: &[],
                tiers: &[],
                eager: false,
            },
        ],
        params: &[],
    },
    Service {
        key: "windows",
        version: (2, 0, 0),
        scopes: &[
            Scope {
                name: "drive",
                implies: &[],
                tiers: &[],
                eager: false,
            },
        ],
        params: &[],
    },
];
