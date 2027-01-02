//! The canonical JSON form of a manifest: the shape of `plugin.toml`, with
//! every value normalized and the defaults filled in.

use serde_json::{Map, Value as J, json};

use crate::manifest::settings::{Kind, Setting};
use crate::manifest::{ErrorDoc, Listed, Manifest, StoreType};

pub(crate) fn toml_to_json(v: &toml::Value) -> J {
    match v {
        toml::Value::String(s) => J::String(s.clone()),
        toml::Value::Integer(n) => J::from(*n),
        toml::Value::Float(f) => serde_json::Number::from_f64(*f).map_or(J::Null, J::Number),
        toml::Value::Boolean(b) => J::Bool(*b),
        toml::Value::Datetime(d) => J::String(d.to_string()),
        toml::Value::Array(items) => J::Array(items.iter().map(toml_to_json).collect()),
        toml::Value::Table(t) => J::Object(
            t.iter()
                .map(|(k, v)| (k.clone(), toml_to_json(v)))
                .collect(),
        ),
    }
}

/// A JSON object of the entries that are set.
fn object(entries: Vec<(&str, Option<J>)>) -> J {
    J::Object(
        entries
            .into_iter()
            .filter_map(|(k, v)| v.map(|v| (k.to_string(), v)))
            .collect(),
    )
}

fn kind_json(kind: &Kind, out: &mut Map<String, J>) {
    out.insert("type".into(), J::from(kind.name()));
    let mut put = |k: &str, v: Option<J>| {
        if let Some(v) = v {
            out.insert(k.into(), v);
        }
    };
    match kind {
        Kind::Bool | Kind::Model => {}
        Kind::Int { min, max } => {
            put("min", min.map(J::from));
            put("max", max.map(J::from));
        }
        Kind::Float { min, max } => {
            put("min", min.map(J::from));
            put("max", max.map(J::from));
        }
        Kind::String {
            pattern,
            min_len,
            max_len,
        } => {
            put(
                "pattern",
                pattern.as_ref().map(|p| J::from(p.source.clone())),
            );
            put("min_len", min_len.map(J::from));
            put("max_len", max_len.map(J::from));
        }
        Kind::Enum { values, labels } => {
            put("values", Some(json!(values)));
            put(
                "labels",
                Some(json!(if labels.is_empty() { values } else { labels })),
            );
        }
        Kind::List {
            item,
            min_items,
            max_items,
            unique,
        } => {
            let mut inner = Map::new();
            kind_json(item, &mut inner);
            put("item", Some(J::Object(inner)));
            put("min_items", min_items.map(J::from));
            put("max_items", max_items.map(J::from));
            put("unique", Some(J::Bool(*unique)));
        }
        Kind::Path { dir, must_exist } => {
            put("dir", Some(J::Bool(*dir)));
            put("must_exist", Some(J::Bool(*must_exist)));
        }
    }
}

fn setting_json(s: &Setting, schema: u32) -> J {
    let mut out = Map::new();
    kind_json(&s.kind, &mut out);
    if let Some(d) = &s.default {
        out.insert("default".into(), toml_to_json(d));
    }
    out.insert("optional".into(), J::Bool(s.optional));
    out.insert("title".into(), J::from(s.title.clone()));
    for (k, v) in [
        ("help", &s.help),
        ("group", &s.group),
        ("deprecated", &s.deprecated),
        ("renamed_from", &s.renamed_from),
    ] {
        if let Some(v) = v {
            out.insert(k.into(), J::from(v.clone()));
        }
    }
    out.insert("advanced".into(), J::Bool(s.advanced));
    out.insert("secret".into(), J::Bool(s.secret));
    out.insert("reload".into(), J::Bool(s.reload));
    if !s.hosts.is_empty() {
        out.insert("hosts".into(), json!(s.hosts));
    }
    if schema >= 3 {
        out.insert("folder".into(), J::Bool(s.folder));
        out.insert("thread".into(), J::Bool(s.thread));
        if let Some(l) = s.loosens {
            out.insert("loosens".into(), J::Bool(l));
        }
    }
    J::Object(out)
}

fn store_type_json(t: &StoreType) -> J {
    match t {
        StoreType::Atom {
            base,
            list,
            optional,
        } => J::from(format!(
            "{base}{}{}",
            if *list { "[]" } else { "" },
            if *optional { "?" } else { "" }
        )),
        StoreType::Table(fields) => J::Object(
            fields
                .iter()
                .map(|(k, v)| (k.clone(), store_type_json(v)))
                .collect(),
        ),
    }
}

fn listed(l: &Listed, items: &str) -> J {
    object(vec![
        (items, Some(json!(l.items))),
        ("why", l.why.clone().map(J::from)),
    ])
}

/// The canonical JSON of a manifest (`h7-manifest json`). Its keys follow
/// `plugin.toml`; `settings_order` gives the settings' order.
pub fn to_json(m: &Manifest) -> J {
    let mut perms: Map<String, J> = (m.permissions.simple.iter())
        .map(|(k, why)| (k.clone(), why.clone().map_or(J::Bool(true), J::from)))
        .collect();
    if let Some(run) = &m.permissions.run {
        perms.insert("run".into(), listed(run, "programs"));
    }
    if let Some(network) = &m.permissions.network {
        perms.insert("network".into(), listed(network, "hosts"));
    }
    let dependencies: Map<String, J> = (m.dependencies.iter())
        .map(|(k, d)| {
            (
                k.clone(),
                json!({"version": d.req.to_string(), "optional": d.optional}),
            )
        })
        .collect();
    let conflicts: Map<String, J> = (m.conflicts.iter())
        .map(|(k, c)| {
            (
                k.clone(),
                object(vec![
                    ("version", Some(J::from(c.req.to_string()))),
                    ("reason", c.reason.clone().map(J::from)),
                ]),
            )
        })
        .collect();
    let commands: Map<String, J> = m
        .commands
        .iter()
        .map(|(k, c)| {
            let v = object(vec![
                ("description", Some(J::from(c.description.clone()))),
                ("usage", c.usage.clone().map(J::from)),
                ("needs_thread", c.needs_thread.map(J::from)),
                ("category", c.category.clone().map(J::from)),
                ("aliases", (!c.aliases.is_empty()).then(|| json!(c.aliases))),
                ("hidden", c.hidden.map(J::from)),
                (
                    "args",
                    (!c.args.is_empty()).then(|| {
                        J::Array(
                            c.args
                                .iter()
                                .map(|a| {
                                    object(vec![
                                        ("name", Some(J::from(a.name.clone()))),
                                        ("kind", Some(J::from(a.kind.clone()))),
                                        ("required", a.required.then_some(J::Bool(true))),
                                        ("complete", a.complete.then_some(J::Bool(true))),
                                        ("doc", a.doc.clone().map(J::from)),
                                    ])
                                })
                                .collect(),
                        )
                    }),
                ),
            ]);
            (k.clone(), v)
        })
        .collect();
    let keys: Map<String, J> = (m.keys.iter())
        .map(|(k, d)| {
            let v3 = m.schema >= 3;
            (
                k.clone(),
                object(vec![
                    ("description", Some(J::from(d.description.clone()))),
                    ("after_ms", d.after_ms.map(J::from)),
                    ("keys", v3.then(|| json!(d.keys))),
                    ("mode", d.mode.clone().map(J::from)),
                ]),
            )
        })
        .collect();
    let settings: Map<String, J> = m
        .settings
        .iter()
        .map(|s| (s.key.clone(), setting_json(s, m.schema)))
        .collect();
    let errors: Map<String, J> = (m.errors.iter())
        .map(|(k, e)| (k.clone(), error_json(e, m.schema)))
        .collect();
    let events: Map<String, J> = (m.events.iter())
        .map(|(k, e)| {
            (
                k.clone(),
                object(vec![
                    ("doc", e.doc.clone().map(J::from)),
                    ("payload", e.payload.clone().map(J::from)),
                ]),
            )
        })
        .collect();
    let v3 = m.schema >= 3;
    let services: Map<String, J> = (m.services.iter())
        .map(|(k, s)| {
            let mut out = Map::new();
            out.insert("version".into(), J::from(s.req.to_string()));
            out.insert("scopes".into(), json!(s.scopes));
            for (param, items) in &s.params {
                out.insert(param.clone(), json!(items));
            }
            if let Some(why) = &s.why {
                out.insert("why".into(), J::from(why.clone()));
            }
            (k.clone(), J::Object(out))
        })
        .collect();
    let tools: Map<String, J> = (m.tools.iter())
        .map(|(k, t)| {
            let mut out = json!({"description": t.description, "read_only": t.read_only, "timeout_ms": t.timeout_ms, "input": t.input});
            for (key, text) in [("model_doc", &t.model_doc), ("confirm", &t.confirm)] {
                if let (Some(text), Some(o)) = (text, out.as_object_mut()) {
                    o.insert(key.to_string(), J::from(text.clone()));
                }
            }
            (k.clone(), out)
        })
        .collect();
    let hooks: Map<String, J> = (m.hooks.iter())
        .map(|(k, h)| {
            let fail = h.fail.clone().map_or(J::Null, J::from);
            (
                k.clone(),
                json!({"why": h.why, "priority": h.priority, "fail": fail}),
            )
        })
        .collect();
    let schedule: Map<String, J> = (m.schedule.iter())
        .map(|(k, j)| (k.clone(), json!({"why": j.why})))
        .collect();
    let context: Map<String, J> = (m.context.iter())
        .map(|(k, c)| {
            let v = json!({"doc": c.doc, "model_doc": c.model_doc, "kinds": c.kinds});
            (k.clone(), v)
        })
        .collect();
    let provides: Map<String, J> = (m.provides.iter())
        .map(|(k, v)| (k.clone(), J::from(format!("{}.{}", v.major, v.minor))))
        .collect();
    let uses: Map<String, J> = (m.uses.iter())
        .map(|(k, r)| (k.clone(), J::from(r.to_string())))
        .collect();
    let load = if v3 {
        json!({"lazy": m.load.lazy, "on": m.load.on, "eager": m.load.eager, "memory": m.load.memory})
    } else {
        json!({"lazy": m.load.lazy, "events": m.load.events, "files": m.load.files})
    };
    object(vec![
        ("schema", Some(J::from(m.schema))),
        ("name", Some(J::from(m.name.clone()))),
        ("version", Some(J::from(m.version.to_string()))),
        ("description", Some(J::from(m.description.clone()))),
        ("authors", Some(json!(m.authors))),
        ("license", m.license.clone().map(J::from)),
        ("repository", m.repository.clone().map(J::from)),
        ("keywords", Some(json!(m.keywords))),
        ("categories", v3.then(|| json!(m.categories))),
        ("changelog", m.changelog.clone().map(J::from)),
        ("default", Some(J::Bool(m.default))),
        (
            "h7",
            Some(object(vec![
                ("api", Some(J::from(m.h7.api.to_string()))),
                ("min", m.h7.min.as_ref().map(|v| J::from(v.to_string()))),
            ])),
        ),
        ("dependencies", Some(J::Object(dependencies))),
        ("conflicts", Some(J::Object(conflicts))),
        ("permissions", (!v3).then_some(J::Object(perms))),
        ("services", v3.then_some(J::Object(services))),
        ("load", Some(load)),
        ("commands", Some(J::Object(commands))),
        ("keys", Some(J::Object(keys))),
        ("tools", v3.then_some(J::Object(tools))),
        ("hooks", (!hooks.is_empty()).then_some(J::Object(hooks))),
        (
            "schedule",
            (!schedule.is_empty()).then_some(J::Object(schedule)),
        ),
        (
            "context",
            (!context.is_empty()).then_some(J::Object(context)),
        ),
        (
            "provides",
            (!provides.is_empty()).then_some(J::Object(provides)),
        ),
        ("uses", (!uses.is_empty()).then_some(J::Object(uses))),
        ("settings", Some(J::Object(settings))),
        (
            "settings_order",
            Some(json!(
                m.settings.iter().map(|s| s.key.clone()).collect::<Vec<_>>()
            )),
        ),
        ("errors", Some(J::Object(errors))),
        (
            "exports",
            m.exports.as_ref().map(|e| {
                let provides: Map<String, J> = e
                    .provides
                    .iter()
                    .map(|(k, v)| (k.clone(), J::from(v.to_string())))
                    .collect();
                let uses: Map<String, J> = e
                    .uses
                    .iter()
                    .map(|(k, v)| (k.clone(), J::from(v.to_string())))
                    .collect();
                if v3 {
                    json!({"version": e.version.as_ref().map(ToString::to_string)})
                } else {
                    json!({"provides": provides, "uses": uses})
                }
            }),
        ),
        (
            "storage",
            m.storage.as_ref().map(|s| {
                if v3 {
                    let stores: Map<String, J> = (s.stores.iter())
                        .map(|(k, st)| {
                            (
                                k.clone(),
                                json!({
                                    "scope": st.scope,
                                    "version": st.version,
                                    "schema": store_type_json(&st.schema),
                                    "record": st.record,
                                    "inherit": st.inherit,
                                }),
                            )
                        })
                        .collect();
                    json!({"quota": s.quota, "stores": stores})
                } else {
                    json!({"quota": s.quota, "files": s.files, "log_quota": s.log_quota})
                }
            }),
        ),
        ("events", (!v3).then_some(J::Object(events))),
    ])
}

/// What the registry's index (format 2) says about one version of a
/// plugin, from its manifest (`h7-manifest index-entry`). The registry
/// script adds the files, hashes, notes and builds.
///
/// Only schemas 1 and 2: the format has no services or `[load] on`, and
/// the installer would take a schema-3 plugin that H7 then refuses.
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
pub fn index_entry(m: &Manifest) -> Result<J, String> {
    if m.schema >= 3 {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err(format!(
            "schema {} plugins cannot go in the registry's index yet; it takes schemas 1 and 2",
            m.schema
        ));
    }
    let full = to_json(m);
    let required: Map<String, J> = (m.dependencies.iter())
        .filter(|(_, d)| !d.optional)
        .map(|(k, d)| (k.clone(), J::from(d.req.to_string())))
        .collect();
    let optional: Map<String, J> = (m.dependencies.iter())
        .filter(|(_, d)| d.optional)
        .map(|(k, d)| (k.clone(), J::from(d.req.to_string())))
        .collect();
    let lazy = if m.load.lazy {
        json!({
            "events": m.load.events,
            "files": m.load.files,
            "commands": m.commands.keys().collect::<Vec<_>>(),
            "keys": m.keys.keys().collect::<Vec<_>>(),
        })
    } else {
        J::Null
    };
    Ok(json!({
        "schema": m.schema,
        "name": m.name,
        "version": m.version.to_string(),
        "description": m.description,
        "authors": m.authors,
        "keywords": m.keywords,
        "repository": full.get("repository").cloned().unwrap_or(J::Null),
        "license": full.get("license").cloned().unwrap_or(J::Null),
        "default": m.default,
        "h7": full.get("h7").cloned().unwrap_or(J::Null),
        "dependencies": required,
        "optional": optional,
        "conflicts": full.get("conflicts").cloned().unwrap_or(J::Null),
        "permissions": full.get("permissions").cloned().unwrap_or(J::Null),
        "lazy": lazy,
        "settings": m.settings.len(),
        "errors": m.errors.len(),
    }))
}

/// One `[errors.<code>]`: schema 4's keys (error codes spec 8.1), or the
/// API 2 form it was written in.
fn error_json(e: &ErrorDoc, schema: u32) -> J {
    if schema < 4 {
        return json!({"level": e.severity.as_str(), "message": e.message, "help": e.next});
    }
    let text = |t: &str| (!t.is_empty()).then(|| J::from(t));
    let list = |l: &[String]| (!l.is_empty()).then(|| json!(l));
    object(vec![
        ("title", Some(J::from(e.title.clone()))),
        ("message", Some(J::from(e.message.clone()))),
        ("next", text(&e.next)),
        ("fix", text(&e.fix)),
        ("doc", text(&e.doc)),
        ("class", Some(J::from(e.class.as_str()))),
        ("severity", Some(J::from(e.severity.as_str()))),
        ("fixer", Some(J::from(e.fixer.as_str()))),
        ("retry", Some(J::from(e.retry.as_str()))),
        ("show", Some(J::from(e.show.as_str()))),
        ("fields", list(&e.fields)),
        ("once", list(&e.once)),
        ("replaces", list(&e.replaces)),
        ("deprecated", e.deprecated.clone().map(J::from)),
    ])
}
