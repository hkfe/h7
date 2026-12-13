//! `h7.os`: desktop notifications and the clipboard, done by the window the user last used or,
//! failing that, by the server (see `h7_server::os_bridge`). Missing grants and bad arguments
//! raise; every outcome (done, unsupported, rate limited, no window, timeout) is a returned
//! table `{ ok, text?, reason? }`, so a plugin degrades instead of stopping.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use h7_os::RateLimiter;
use h7_protocol::os::{OsOp, OsResult, reason};
use mlua::{IntoLua, Lua, Table, Value};

use super::sessions::{field, on_server, options, text_arg};
use super::{ApiContext, host_async_reply};
use crate::convert::to_lua;
use crate::error::HostError;
use crate::limits::{
    CLIPBOARD_MAX_BYTES, CLIPBOARD_READS_PER_MINUTE, CLIPBOARD_WRITES_PER_MINUTE,
    NOTIFY_BODY_CHARS, NOTIFY_BURST, NOTIFY_BURST_WINDOW, NOTIFY_PER_HOUR, NOTIFY_TITLE_CHARS,
};

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(3600);

/// The rate limits of one plugin.
pub struct OsState {
    notify: RefCell<RateLimiter>,
    reads: RefCell<RateLimiter>,
    writes: RefCell<RateLimiter>,
}

impl Default for OsState {
    fn default() -> Self {
        OsState {
            notify: RefCell::new(RateLimiter::new(&[
                (NOTIFY_BURST, NOTIFY_BURST_WINDOW),
                (NOTIFY_PER_HOUR, HOUR),
            ])),
            reads: RefCell::new(RateLimiter::new(&[(CLIPBOARD_READS_PER_MINUTE, MINUTE)])),
            writes: RefCell::new(RateLimiter::new(&[(CLIPBOARD_WRITES_PER_MINUTE, MINUTE)])),
        }
    }
}

/// The `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &["os_notify", "os_clipboard"];

/// The result, as the plugin gets it: `{ ok, text?, reason? }`.
struct Reply(OsResult);

impl IntoLua for Reply {
    fn into_lua(self, lua: &Lua) -> mlua::Result<Value> {
        to_lua(lua, &self.0)
    }
}

fn bounded(text: String, max: usize, what: &str) -> Result<String, HostError> {
    if text.chars().count() > max {
        return Err(HostError::invalid_argument(format!(
            "{what} is at most {max} characters"
        )));
    }
    Ok(text)
}

fn notify_op(arg: &Value) -> Result<OsOp, HostError> {
    let call = "h7.os.notify{ title, body? }";
    let Some(table) = options(arg, call)? else {
        return Err(HostError::invalid_argument(format!(
            "{call}: a table is needed"
        )));
    };
    let table = Some(table);
    let title = text_arg(&field(&table, "title"), &format!("{call}: title"))?;
    if title.trim().is_empty() {
        return Err(HostError::invalid_argument(format!(
            "{call}: title must not be empty"
        )));
    }
    let body = match field(&table, "body") {
        Value::Nil => String::new(),
        value => text_arg(&value, &format!("{call}: body"))?,
    };
    Ok(OsOp::Notify {
        title: bounded(title, NOTIFY_TITLE_CHARS, "h7.os.notify: title")?,
        body: bounded(body, NOTIFY_BODY_CHARS, "h7.os.notify: body")?,
    })
}

fn clipboard_text(value: &Value) -> Result<String, HostError> {
    let text = text_arg(value, "h7.os.clipboard.set(text): text")?;
    if text.len() > CLIPBOARD_MAX_BYTES {
        return Err(HostError::invalid_argument(format!(
            "h7.os.clipboard.set: text is at most {CLIPBOARD_MAX_BYTES} bytes"
        )));
    }
    Ok(text)
}

/// Checks the rate, then asks the server. `limiter` is one of `cx.ext.os`'s.
async fn ask(
    cx: Rc<ApiContext>,
    op: OsOp,
    limiter: fn(&OsState) -> &RefCell<RateLimiter>,
) -> Result<Reply, HostError> {
    if !limiter(&cx.ext.os).borrow_mut().allow(Instant::now()) {
        return Ok(Reply(OsResult::fail(reason::RATE_LIMITED)));
    }
    let plugin = cx.name.clone();
    let result = on_server(cx.link.clone(), move |actions| async move {
        Ok(actions.os(&plugin, op).await)
    })
    .await?;
    // A window (or a newer server) is not trusted with the limit: too much text is a failure.
    if result
        .text
        .as_ref()
        .is_some_and(|text| text.len() > CLIPBOARD_MAX_BYTES)
    {
        return Ok(Reply(OsResult::fail(reason::FAILED)));
    }
    Ok(Reply(result))
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    let c = Rc::clone(cx);
    raw.set(
        "os_notify",
        host_async_reply(lua, move |_lua, arg: Value| {
            let checked = c.grants.notify().and_then(|()| notify_op(&arg));
            let c = Rc::clone(&c);
            async move { ask(c, checked?, |s| &s.notify).await }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "os_clipboard_get",
        host_async_reply(lua, move |_lua, ()| {
            let checked = c.grants.clipboard(false);
            let c = Rc::clone(&c);
            async move {
                checked?;
                ask(c, OsOp::ClipboardGet, |s| &s.reads).await
            }
        })?,
    )?;

    let c = Rc::clone(cx);
    raw.set(
        "os_clipboard_set",
        host_async_reply(lua, move |_lua, text: Value| {
            let checked = c
                .grants
                .clipboard(true)
                .and_then(|()| clipboard_text(&text));
            let c = Rc::clone(&c);
            async move {
                let text = checked?;
                ask(c, OsOp::ClipboardSet { text }, |s| &s.writes).await
            }
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use h7_protocol::os::{OsResult, reason};
    use h7_protocol::plugin::{ClipboardAccess, PermissionSet};

    use crate::link::SessionLink;
    use crate::permissions::Grants;
    use crate::test_util::{RecordingActions, TestState, on_plugin_thread, runtime};

    fn grants(notify: bool, clipboard: ClipboardAccess) -> Grants {
        Grants::new(
            "test-plugin",
            Path::new("/p"),
            PermissionSet {
                notify,
                clipboard,
                ..Default::default()
            },
        )
    }

    /// Runs `code` with these grants against `actions`; returns its results as text.
    fn run(grants: Grants, actions: Arc<RecordingActions>, code: &'static str) -> Vec<String> {
        let rt = runtime();
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        on_plugin_thread(move || async move {
            let st = TestState::with_parts(grants, Some(link));
            let out = st.run(code, Duration::from_secs(5)).await.unwrap();
            let texts = out
                .into_iter()
                .map(|v| v.to_string().unwrap_or_default())
                .collect::<Vec<_>>();
            tx.send(texts).unwrap();
        });
        let out = rx.recv().unwrap();
        drop(rt);
        out
    }

    #[test]
    fn notify_reaches_the_server_and_answers_a_table() {
        let actions = Arc::new(RecordingActions::default());
        let out = run(
            grants(true, ClipboardAccess::None),
            actions.clone(),
            r#"local r = h7.os.notify({ title = "Build", body = "done" })
               return tostring(r.ok), tostring(r.reason), tostring(h7.has("os_notify")),
                   tostring(h7.has("os_clipboard"))"#,
        );
        assert_eq!(out, ["true", "nil", "true", "true"]);
        assert_eq!(
            actions.calls.lock().unwrap().as_slice(),
            ["os test-plugin notify Build done"]
        );
    }

    #[test]
    fn misuse_raises_and_outcomes_do_not() {
        let actions = Arc::new(RecordingActions::default());
        actions
            .os_results
            .lock()
            .unwrap()
            .push_back(OsResult::fail(reason::UNSUPPORTED));
        let out = run(
            grants(false, ClipboardAccess::Read),
            actions.clone(),
            r#"local a, e1 = pcall(h7.os.notify, { title = "x" })
               local b, e2 = pcall(h7.os.clipboard.set, "x")
               local r = h7.os.clipboard.get()
               return e1.code, e2.code, tostring(r.ok), r.reason"#,
        );
        assert_eq!(
            out,
            [
                "permission_denied",
                "permission_denied",
                "false",
                "unsupported"
            ]
        );
        assert_eq!(
            actions.calls.lock().unwrap().as_slice(),
            ["os test-plugin clipboard_get"]
        );
    }

    #[test]
    fn the_clipboard_text_comes_back() {
        let actions = Arc::new(RecordingActions::default());
        actions
            .os_results
            .lock()
            .unwrap()
            .push_back(OsResult::with_text("copied".into()));
        let out = run(
            grants(false, ClipboardAccess::ReadWrite),
            actions.clone(),
            r#"local r = h7.os.clipboard.get()
               local w = h7.os.clipboard.set("new")
               return tostring(r.ok), r.text, tostring(w.ok)"#,
        );
        assert_eq!(out, ["true", "copied", "true"]);
        assert_eq!(
            actions.calls.lock().unwrap().as_slice(),
            [
                "os test-plugin clipboard_get",
                "os test-plugin clipboard_set new"
            ]
        );
    }

    #[test]
    fn too_much_clipboard_text_is_a_failure() {
        let actions = Arc::new(RecordingActions::default());
        let huge = "x".repeat(crate::limits::CLIPBOARD_MAX_BYTES + 1);
        actions
            .os_results
            .lock()
            .unwrap()
            .push_back(OsResult::with_text(huge));
        let out = run(
            grants(false, ClipboardAccess::Read),
            actions,
            r#"local r = h7.os.clipboard.get()
               return tostring(r.ok), r.reason, tostring(r.text)"#,
        );
        assert_eq!(out, ["false", "failed", "nil"]);
    }

    #[test]
    fn arguments_are_checked() {
        let out = run(
            grants(true, ClipboardAccess::ReadWrite),
            Arc::new(RecordingActions::default()),
            r#"local results = {}
               for _, call in {
                   function() return h7.os.notify("x") end,
                   function() return h7.os.notify({}) end,
                   function() return h7.os.notify({ title = "" }) end,
                   function() return h7.os.notify({ title = string.rep("t", 101) }) end,
                   function() return h7.os.notify({ title = "t", body = string.rep("b", 501) }) end,
                   function() return h7.os.notify({ title = "t", body = 5 }) end,
                   function() return h7.os.clipboard.set(5) end,
                   function() return h7.os.clipboard.set(string.rep("x", 1024 * 1024 + 1)) end,
               } do
                   local ok, e = pcall(call)
                   table.insert(results, e.code)
               end
               return table.concat(results, " ")"#,
        );
        assert_eq!(out, [["invalid_argument"; 8].join(" ")]);
    }

    #[test]
    fn rate_limits_answer_rate_limited_without_calling_the_server() {
        let actions = Arc::new(RecordingActions::default());
        let out = run(
            grants(true, ClipboardAccess::Read),
            actions.clone(),
            r#"local seen = {}
               for i = 1, 4 do
                   local r = h7.os.notify({ title = "n" .. i })
                   table.insert(seen, r.ok and "ok" or r.reason)
               end
               for i = 1, 11 do
                   local r = h7.os.clipboard.get()
                   if i >= 10 then table.insert(seen, r.ok and "ok" or r.reason) end
               end
               return table.concat(seen, " ")"#,
        );
        assert_eq!(out, ["ok ok ok rate_limited ok rate_limited"]);
        let calls = actions.calls.lock().unwrap();
        assert_eq!(calls.iter().filter(|c| c.contains("notify")).count(), 3);
        assert_eq!(
            calls.iter().filter(|c| c.contains("clipboard_get")).count(),
            10
        );
    }

    #[test]
    fn the_limits_agree_with_h7_os() {
        assert_eq!(crate::limits::NOTIFY_TITLE_CHARS, h7_os::TITLE_MAX_CHARS);
        assert_eq!(crate::limits::NOTIFY_BODY_CHARS, h7_os::BODY_MAX_CHARS);
        assert_eq!(
            crate::limits::CLIPBOARD_MAX_BYTES,
            h7_os::CLIPBOARD_MAX_BYTES
        );
    }
}
