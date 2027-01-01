//! The catalog log as state tree nodes. Register [`CatalogDeriver`] with
//! the replicator and follow the log at `catalog/main`.

use std::collections::BTreeMap;

use bytes::Bytes;
use h7_kernel::{Address, LogEntry};
use h7_services_api::catalog_rules::model_segment;
use h7_services_api::pb::catalog as c;
use h7_statetree::Value;
use h7_statetree::derive::{DeriveError, Deriver, Tx, child};
use prost::Message;

/// The log kinds this deriver reads. The other catalog kinds (plugin
/// contributions, setting values) only feed the merged lists.
pub const KINDS: [&str; 7] = [
    "catalog.commands_set",
    "catalog.settings_set",
    "catalog.actions_set",
    "catalog.conflicts_set",
    "catalog.provider_set",
    "catalog.provider_removed",
    "catalog.selected",
];
/// Bump when the rules below change: old checkpoints and marks are rebuilt.
pub const RULES: u32 = 7;

/// Writes `catalog/main` (its `commands`, `settings`, `actions` and
/// `conflicts` lists), the `provider/<id>` and `model/<m>` nodes under it,
/// and each thread's `selection/current`. `<m>` is the model id encoded by
/// `catalog_rules::model_segment`; the real id is the Model's `id` prop.
pub struct CatalogDeriver;

fn decode<M: Message + Default>(e: &LogEntry) -> Result<M, DeriveError> {
    M::decode(e.payload.as_ref()).map_err(|err| DeriveError::Payload {
        kind: e.kind.clone(),
        why: err.to_string(),
    })
}

/// A list property: each item is the message's protobuf encoding, which
/// clients decode with the generated type.
fn list<M: Message>(items: &[M]) -> Value {
    Value::List(
        items
            .iter()
            .map(|m| Value::Bytes(Bytes::from(m.encode_to_vec())))
            .collect(),
    )
}

fn provider(tx: &mut Tx<'_>, owner: &Address, p: &c::ProviderSetEvent) -> Result<(), DeriveError> {
    let node = child(owner, "provider", &p.id)?;
    // The whole entry, every time: models the provider dropped go too.
    tx.remove(&node);
    tx.set(&node, "label", p.label.clone());
    tx.set(&node, "enabled", p.enabled);
    if let Some(reason) = &p.reason {
        tx.set(&node, "reason", reason.clone());
    }
    tx.set(&node, "order", u64::from(p.order));
    if let Some(takes_over) = p.takes_over {
        tx.set(&node, "takes_over", takes_over);
    }
    if let Some(default) = p.default {
        tx.set(&node, "default", default);
    }
    if !p.accounts.is_empty() {
        tx.set(&node, "accounts", list(&p.accounts));
    }
    if !p.hook_coverage.is_empty() {
        tx.set(&node, "hook_coverage", list(&p.hook_coverage));
    }
    if let Some(tools) = p.plugin_tools {
        tx.set(&node, "plugin_tools", Value::I64(i64::from(tools)));
    }
    for (order, m) in (0u64..).zip(&p.models) {
        let model = child(&node, "model", &model_segment(&m.id))?;
        tx.set(&model, "id", m.id.clone());
        tx.set(&model, "label", m.label.clone());
        tx.set(&model, "help", m.help.clone());
        tx.set(&model, "options", list(&m.options));
        tx.set(&model, "default", m.default);
        tx.set(&model, "order", order);
        if m.hidden {
            tx.set(&model, "hidden", true);
        }
        if let Some(images) = m.images {
            tx.set(&model, "images", images);
        }
        if let Some(window) = m.context_window {
            tx.set(&model, "context_window", u64::from(window));
        }
    }
    Ok(())
}

impl Deriver for CatalogDeriver {
    fn kinds(&self) -> &'static [&'static str] {
        &KINDS
    }

    fn rules(&self) -> u32 {
        RULES
    }

    fn name(&self) -> &'static str {
        "h7-svc-catalog/catalog"
    }

    fn derive(&self, owner: &Address, e: &LogEntry, tx: &mut Tx<'_>) -> Result<(), DeriveError> {
        // Only the catalog's own log shapes catalog nodes and selections.
        if owner.kind() != Some("catalog") {
            return Err(DeriveError::Address(format!(
                "{owner}: {} on a log that is not the catalog's",
                e.kind
            )));
        }
        match e.kind.as_str() {
            "catalog.commands_set" => {
                let s: c::CommandsSetEvent = decode(e)?;
                tx.set(owner, "commands", list(&s.commands));
            }
            "catalog.settings_set" => {
                let s: c::SettingsSetEvent = decode(e)?;
                tx.set(owner, "settings", list(&s.settings));
            }
            "catalog.actions_set" => {
                let s: c::ActionsSetEvent = decode(e)?;
                tx.set(owner, "actions", list(&s.actions));
            }
            "catalog.conflicts_set" => {
                let s: c::ConflictsSetEvent = decode(e)?;
                if !s.conflicts.is_empty() {
                    tx.set(owner, "conflicts", list(&s.conflicts));
                } else if tx.get(owner, "conflicts").is_some() {
                    // None left: the prop goes unset again.
                    tx.set(owner, "conflicts", Value::Null);
                }
            }
            "catalog.provider_set" => {
                let p: c::ProviderSetEvent = decode(e)?;
                provider(tx, owner, &p)?;
            }
            "catalog.provider_removed" => {
                let p: c::ProviderRemovedEvent = decode(e)?;
                tx.remove(&child(owner, "provider", &p.id)?);
            }
            "catalog.selected" => {
                let s: c::SelectedEvent = decode(e)?;
                let thread: Address = s
                    .thread
                    .parse()
                    .map_err(|err| DeriveError::Address(format!("{}: {err}", s.thread)))?;
                let node = child(&thread, "selection", "current")?;
                tx.set(&node, "provider", s.provider);
                tx.set(&node, "model", s.model);
                let options: BTreeMap<String, Value> = s
                    .options
                    .into_iter()
                    .map(|(k, v)| (k, Value::Str(v)))
                    .collect();
                tx.set(&node, "options", Value::Map(options));
                match s.account {
                    Some(account) => tx.set(&node, "account", account),
                    // Unset is the provider's default login: clear the one before.
                    None if tx.get(&node, "account").is_some() => {
                        tx.set(&node, "account", Value::Null);
                    }
                    None => {}
                }
            }
            other => {
                return Err(DeriveError::Payload {
                    kind: other.into(),
                    why: "not a catalog kind this deriver reads".into(),
                });
            }
        }
        Ok(())
    }
}
