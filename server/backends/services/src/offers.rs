//! What a provider offers (`ModelsOffered`, `CommandsOffered`) as the
//! catalog service's `provider_set` report. The catalog service tidies it
//! again and sets every source; this only maps the shapes.

use h7_backend_contract::catalog::{ModelOption, OptionKind, ProviderCommand, ProviderModel, Risk};
use h7_backend_contract::{BackendManifest, PluginTools, Reach};
use h7_services_api::pb::catalog as c;
use h7_services_api::registry;

fn kind(k: OptionKind) -> c::OptionKind {
    match k {
        OptionKind::Choice => c::OptionKind::Choice,
        OptionKind::Toggle => c::OptionKind::Toggle,
        OptionKind::Text => c::OptionKind::Text,
        OptionKind::Number => c::OptionKind::Number,
    }
}

fn risk(r: Risk) -> c::Risk {
    match r {
        Risk::Normal => c::Risk::Normal,
        Risk::Elevated => c::Risk::Elevated,
        Risk::Bypass => c::Risk::Bypass,
    }
}

fn option(o: ModelOption) -> c::Option {
    c::Option {
        id: o.id,
        label: o.label,
        help: o.help,
        kind: kind(o.kind) as i32,
        choices: o
            .choices
            .into_iter()
            .map(|ch| c::Choice {
                value: ch.value,
                label: ch.label,
                help: ch.help,
                risk: ch.risk.map(|r| risk(r) as i32),
            })
            .collect(),
        value: None,
        default: o.default,
        enabled: true,
        reason: None,
        source: String::new(),
        list: None,
        secret: None,
        origin: None,
        layers: Vec::new(),
    }
}

fn model(m: ProviderModel) -> c::ModelEntry {
    c::ModelEntry {
        id: m.id,
        label: m.label,
        help: m.help,
        options: m.options.into_iter().map(option).collect(),
        default: m.is_default,
        hidden: m.hidden,
        // The contract has no "unknown" for images: only a yes is the provider saying so.
        images: m.images.then_some(true),
        context_window: m
            .context_window
            .map(|w| u32::try_from(w).unwrap_or(u32::MAX)),
    }
}

fn command(cmd: ProviderCommand) -> c::Command {
    c::Command {
        name: cmd.name,
        description: cmd.description,
        args_hint: cmd.args_hint.unwrap_or_default(),
        source: String::new(),
        usage: None,
        needs_thread: None,
        takes_args: None,
        arg_option: None,
        shadowed_by: None,
        args: Vec::new(),
        aliases: Vec::new(),
        category: None,
        hidden: None,
    }
}

/// A provider that answered: enabled, with the models and commands it
/// offered (each list whole, as the provider last reported it). Its
/// `takes_over`, `default`, `hook_coverage` and `plugin_tools` are left
/// for the caller to fill.
pub fn provider_set(
    id: &str,
    label: &str,
    order: u32,
    models: Vec<ProviderModel>,
    commands: Vec<ProviderCommand>,
) -> c::ProviderSetEvent {
    c::ProviderSetEvent {
        id: id.to_owned(),
        label: label.to_owned(),
        enabled: true,
        reason: None,
        order,
        models: models.into_iter().map(model).collect(),
        commands: commands.into_iter().map(command).collect(),
        takes_over: None,
        default: None,
        accounts: Vec::new(),
        hook_coverage: Vec::new(),
        plugin_tools: None,
    }
}

/// A provider that cannot run now (its CLI is missing or failed to start):
/// disabled, with `reason` in the server's words, and nothing to pick. Its
/// `takes_over`, `default`, `hook_coverage` and `plugin_tools` are left
/// for the caller to fill.
pub fn provider_down(id: &str, label: &str, order: u32, reason: String) -> c::ProviderSetEvent {
    c::ProviderSetEvent {
        id: id.to_owned(),
        label: label.to_owned(),
        enabled: false,
        reason: Some(reason),
        order,
        models: Vec::new(),
        commands: Vec::new(),
        takes_over: None,
        default: None,
        accounts: Vec::new(),
        hook_coverage: Vec::new(),
        plugin_tools: None,
    }
}

/// How much each hook point sees on the backend (plugin API v3 8.6), one
/// entry per point: `tool.check` as its `backend.toml [hooks]` says; H7
/// runs every other point itself, so those see all.
pub fn hook_coverage(manifest: &BackendManifest) -> Vec<c::HookCoverage> {
    registry::HOOKS
        .iter()
        .map(|h| {
            let reach = match h.key {
                "tool_check" => manifest.hooks.tool_check,
                _ => Reach::All,
            };
            c::HookCoverage {
                point: h.name.to_owned(),
                reach: hook_reach(reach) as i32,
            }
        })
        .collect()
}

fn hook_reach(r: Reach) -> c::HookReach {
    match r {
        Reach::All => c::HookReach::All,
        Reach::Asked => c::HookReach::Asked,
    }
}

/// How the backend's agent gets plugin tools (plugin API v3 14.1), as its
/// `backend.toml [tools]` says.
pub fn plugin_tools(manifest: &BackendManifest) -> c::PluginTools {
    match manifest.tools.plugin_tools {
        PluginTools::Mcp => c::PluginTools::Mcp,
        PluginTools::Native => c::PluginTools::Native,
        PluginTools::None => c::PluginTools::None,
    }
}
