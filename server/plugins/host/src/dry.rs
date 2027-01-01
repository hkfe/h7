//! Dry run (plugin API v3 16.6): a per-plugin mode on the Warden's path.
//!
//! A call whose method is a read goes through as usual: it writes in no
//! workspace, needs no sensitive scope, spends no tokens, spawns nothing,
//! and its scope is a basic one or a `read` scope. Every other call is
//! not sent: it gets a schema-shaped empty success (the method's reply
//! with every field at its default) and is recorded as a [`DryEffect`].
//! So is a call to another plugin's export, which may do anything: it
//! answers `null`. A held call whose scope the plugin's grant does not
//! hold is refused as a real run refuses it, and is kept as a
//! [`DryRefusal`], not an effect.
//!
//! The trace is evidence of what a plugin tries, not proof of what it
//! will do. `h7 plugin dry-run`, the test harness (`h:Effects()`) and the
//! agent-written plugin flow (17.5) read it.
//!
//! Dry runs are kept by plugin address, as `crate::clock` keeps a test
//! clock, so the host's configuration stays as it is. A plugin reads its
//! dry run when it starts: begin it before the plugin starts.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

use h7_kernel::Address;
use h7_services_api::json::Json;
use h7_services_api::{registry, rt};

use crate::catalog::{scope_of_tool, writes_in_workspace};

/// The longest `args_summary`, in bytes.
pub const SUMMARY_BYTES: usize = 240;

/// What a vault call's args show as: they are never kept.
pub const SECRET_ARGS: &str = "[secret]";

/// One call a dry run held back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DryEffect {
    /// `<service>.<method>`, or `plugin.invoke` for another plugin's export.
    pub method: String,
    /// The args as canonical JSON, secrets hidden, cut at [`SUMMARY_BYTES`].
    /// For an export: `<plugin>.<function>`.
    pub args_summary: String,
    /// Unix ms, on the node's test clock when it has one.
    pub at_ms: u64,
}

/// One call a dry run refused: its grant does not hold the scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DryRefusal {
    /// `<service>.<method>`.
    pub method: String,
    /// The scope it needed, `<key>:<scope>`.
    pub tool: String,
    /// The refusal code, `h7/tool_not_granted`.
    pub code: String,
}

/// One plugin's dry run: the effects it held back and the calls it
/// refused, each in the order they came.
#[derive(Debug, Default)]
pub struct DryRun {
    effects: Mutex<Vec<DryEffect>>,
    refused: Mutex<Vec<DryRefusal>>,
}

impl DryRun {
    /// The effects so far, oldest first.
    pub fn effects(&self) -> Vec<DryEffect> {
        self.effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The calls it refused so far, oldest first.
    pub fn refused(&self) -> Vec<DryRefusal> {
        self.refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Records that `service.method` was refused `code` for want of `tool`.
    pub(crate) fn refuse(&self, service: &str, method: &str, tool: &str, code: &str) {
        self.refused
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(DryRefusal {
                method: format!("{service}.{method}"),
                tool: tool.to_string(),
                code: code.to_string(),
            });
    }

    fn push(&self, effect: DryEffect) {
        self.effects
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(effect);
    }

    /// Records schema call `service.method` with its encoded `request`.
    pub(crate) fn call(&self, at: &Address, service: &str, method: &str, request: &[u8]) {
        self.push(DryEffect {
            method: format!("{service}.{method}"),
            args_summary: summary(service, method, request),
            at_ms: now_ms(at),
        });
    }

    /// Records a call to `plugin`'s export `function`.
    pub(crate) fn invoke(&self, at: &Address, plugin: &str, function: &str) {
        self.push(DryEffect {
            method: "plugin.invoke".into(),
            args_summary: format!("{plugin}.{function}"),
            at_ms: now_ms(at),
        });
    }
}

/// Whether `service.method` goes through in a dry run: a schema call that
/// writes in no workspace, spends no tokens, spawns nothing, and whose
/// scope is not sensitive and is basic or a `read` scope. A call the
/// schema does not know, or whose scope it does not know, is not a read.
pub fn is_read(service: &str, method: &str) -> bool {
    let Some(info) = registry::method(service, method) else {
        return false;
    };
    if writes_in_workspace(service, method) || info.requires.tokens || info.requires.spawns {
        return false;
    }
    scope_of_tool(info.requires.tool).is_some_and(|s| !s.sensitive && (s.basic || s.name == "read"))
}

/// The success a held call gets: its reply message with every field at
/// its default, which is an empty encoding for every schema message.
pub fn empty_reply() -> Vec<u8> {
    use prost::Message;
    rt::reply(Ok(Vec::new())).encode_to_vec()
}

/// The schema's JSON renderer, made once.
static JSON: LazyLock<Option<Json>> = LazyLock::new(|| Json::services().ok());

/// `request` as canonical JSON with every secret field hidden, cut at
/// [`SUMMARY_BYTES`]. A vault call's args are never shown.
pub fn summary(service: &str, method: &str, request: &[u8]) -> String {
    let Some(info) = registry::method(service, method) else {
        return format!("{} bytes", request.len());
    };
    if info.vault {
        return SECRET_ARGS.into();
    }
    let secret = |message: &str, field: &str| {
        (registry::SECRET_FIELDS.iter()).any(|&(m, f)| m == message && f == field)
    };
    let text = JSON
        .as_ref()
        .and_then(|j| j.redacted(info.request, request, &secret).ok())
        .unwrap_or_else(|| format!("{} bytes", request.len()));
    cut(text)
}

fn cut(mut text: String) -> String {
    if text.len() <= SUMMARY_BYTES {
        return text;
    }
    let mut end = SUMMARY_BYTES;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    text.push_str("...");
    text
}

fn now_ms(at: &Address) -> u64 {
    if let Some(clock) = crate::clock::of(at) {
        return clock.now_ms().max(0.0) as u64;
    }
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
}

static RUNS: LazyLock<RwLock<HashMap<String, Arc<DryRun>>>> = LazyLock::new(RwLock::default);

/// Runs the plugin at `plugin` (`<node>/plugin/<name>`) dry until the
/// guard drops. Begin it before the plugin starts.
#[must_use = "the dry run ends when the guard drops"]
pub fn begin(plugin: &Address) -> DryGuard {
    let key = plugin.to_string();
    let run = Arc::new(DryRun::default());
    RUNS.write()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key.clone(), Arc::clone(&run));
    DryGuard { key, run }
}

/// The dry run of the plugin at `plugin`, if one was begun.
pub fn of(plugin: &Address) -> Option<Arc<DryRun>> {
    let runs = RUNS.read().unwrap_or_else(PoisonError::into_inner);
    if runs.is_empty() {
        return None;
    }
    runs.get(&plugin.to_string()).cloned()
}

/// Ends its plugin's dry run when dropped; it reads the trace meanwhile.
pub struct DryGuard {
    key: String,
    run: Arc<DryRun>,
}

impl DryGuard {
    /// The effects so far, oldest first.
    pub fn effects(&self) -> Vec<DryEffect> {
        self.run.effects()
    }

    /// The calls it refused so far, oldest first.
    pub fn refused(&self) -> Vec<DryRefusal> {
        self.run.refused()
    }
}

impl Drop for DryGuard {
    fn drop(&mut self) {
        RUNS.write()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&self.key);
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn a_workspace_write_is_not_a_read() {
        assert!(!is_read("files", "write"));
        assert!(!is_read("files", "remove"));
    }

    #[test]
    fn a_workspace_read_is_a_read() {
        assert!(is_read("files", "exists"));
        assert!(is_read("files", "read"));
    }

    #[test]
    fn a_call_in_a_sensitive_scope_is_not_a_read() {
        // `threads.create` reads its folder but asks for consent.
        assert!(!is_read("threads", "create"));
        for info in registry::METHODS {
            let sensitive = scope_of_tool(info.requires.tool).is_some_and(|s| s.sensitive);
            if sensitive {
                assert!(
                    !is_read(info.service, info.method),
                    "{}.{}",
                    info.service,
                    info.method
                );
            }
        }
    }

    #[test]
    fn a_call_that_spends_or_spawns_is_not_a_read() {
        // Neither scope is sensitive, but each starts work on a backend.
        assert!(!is_read("thread", "spawn_agent"));
        assert!(!is_read("backends", "complete"));
        for info in registry::METHODS {
            if info.requires.tokens || info.requires.spawns {
                assert!(
                    !is_read(info.service, info.method),
                    "{}.{}",
                    info.service,
                    info.method
                );
            }
        }
    }

    #[test]
    fn a_call_that_changes_something_is_not_a_read() {
        assert!(!is_read("thread", "rename"));
        assert!(!is_read("thread", "fork"));
        assert!(!is_read("storage", "set"));
        assert!(!is_read("notify", "send"));
        assert!(is_read("storage", "get"));
        assert!(is_read("history", "list"));
    }

    #[test]
    fn an_unknown_call_is_not_a_read() {
        assert!(!is_read("files", "nope"));
        assert!(!is_read("nope", "write"));
    }

    #[test]
    fn the_empty_success_is_an_ok_reply_with_no_bytes() {
        use h7_services_api::pb::common::{Reply, reply};
        use prost::Message;
        let r = Reply::decode(empty_reply().as_slice()).unwrap();
        assert_eq!(r.result, Some(reply::Result::Ok(Vec::new())));
    }

    #[test]
    fn a_summary_is_the_args_as_json() {
        use h7_services_api::pb::files::WriteRequest;
        use prost::Message;
        let req = WriteRequest {
            path: "/work/a.txt".into(),
            content: b"x".to_vec(),
            create_dirs: true,
        };
        let s = summary("files", "write", &req.encode_to_vec());
        assert!(s.contains("/work/a.txt"), "{s}");
    }

    #[test]
    fn a_long_summary_is_cut() {
        let s = cut("a".repeat(SUMMARY_BYTES * 2));
        assert_eq!(s.len(), SUMMARY_BYTES + 3);
        assert!(s.ends_with("..."));
    }

    #[test]
    fn a_dry_run_is_kept_until_its_guard_drops() {
        let at = Address::new("you", "dry-test")
            .and_then(|n| n.child("plugin", "p"))
            .unwrap();
        let guard = begin(&at);
        let run = of(&at);
        assert!(run.is_some());
        if let Some(run) = run {
            run.call(&at, "files", "write", &[]);
            run.invoke(&at, "other", "Go");
            run.refuse("files", "write", "files:write", "h7/tool_not_granted");
            assert_eq!(run.refused()[0].tool, "files:write");
        }
        let methods: Vec<String> = guard.effects().into_iter().map(|e| e.method).collect();
        assert_eq!(methods, ["files.write", "plugin.invoke"]);
        drop(guard);
        assert!(of(&at).is_none());
    }
}
