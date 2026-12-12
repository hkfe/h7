//! `h7.ui.*`: panels, toasts and formatters.

use std::cell::RefCell;
use std::rc::Rc;

use h7_protocol::event::NoticeLevel;
use h7_protocol::ui::{PanelSpec, Region, Toast, is_ui_name, limits as ui_limits, panel_id};
use h7_server::ui::{UiError, UiHub};
use mlua::{Lua, Table, Value};

use super::sessions::{options, text_arg, whole_number};
use super::{ApiContext, host_fn};
use crate::convert::from_lua;
use crate::error::{ErrorCode, HostError};
use crate::limits::MAX_FORMATTERS;
use crate::link::SessionLink;
use crate::prelude::reply;
use crate::registry::Registry;
use crate::ui_spec::{self, panel_from_lua};

/// What the `h7.ui` functions and the UI parts of a ctx need of their plugin.
pub(crate) struct UiCx {
    pub name: String,
    pub registry: Rc<RefCell<Registry>>,
    pub link: Option<SessionLink>,
}

pub(crate) fn hub(cx: &UiCx) -> Result<UiHub, HostError> {
    cx.link
        .as_ref()
        .and_then(|l| l.actions.ui())
        .ok_or_else(|| HostError::new(ErrorCode::Internal, "this server has no UI"))
}

pub(crate) fn ui_error(error: UiError) -> HostError {
    match error {
        UiError::Invalid(m) => HostError::invalid_argument(m),
        UiError::NotFound(m) => HostError::new(ErrorCode::NotFound, format!("no panel {m}")),
        UiError::Limit(m) => HostError::new(ErrorCode::Limit, m),
    }
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    // The parts of the context these functions use, as `register.rs` captures them: never a `Lua`.
    let ui = Rc::new(UiCx {
        name: cx.name.clone(),
        registry: Rc::clone(&cx.registry),
        link: cx.link.clone(),
    });
    let c = Rc::clone(&ui);
    raw.set(
        "ui_panel",
        host_fn(lua, move |lua, spec: Value| {
            reply(lua, panel(lua, &c, spec))
        })?,
    )?;
    let c = Rc::clone(&ui);
    raw.set(
        "ui_update",
        host_fn(lua, move |lua, (id, widget): (Value, Value)| {
            reply(lua, update(lua, &c, &id, widget))
        })?,
    )?;
    let c = Rc::clone(&ui);
    raw.set(
        "ui_remove",
        host_fn(lua, move |lua, id: Value| reply(lua, remove(&c, &id)))?,
    )?;
    let c = Rc::clone(&ui);
    raw.set(
        "ui_notify",
        host_fn(lua, move |lua, (text, opts): (Value, Value)| {
            reply(lua, notify(&c, None, &text, &opts))
        })?,
    )?;
    let c = Rc::clone(&ui);
    raw.set(
        "ui_formatter",
        host_fn(lua, move |lua, (name, f): (Value, Value)| {
            reply(lua, formatter(&c, &name, f))
        })?,
    )?;
    Ok(())
}

fn panel(lua: &Lua, cx: &UiCx, spec: Value) -> Result<(), HostError> {
    let Value::Table(spec) = spec else {
        return Err(HostError::invalid_argument("h7.ui.panel(spec): a table"));
    };
    let (fields, handlers) = panel_from_lua(lua, &spec)?;
    let region = match fields.region {
        Some(r @ (Region::Sidebar | Region::Bottom)) => r,
        Some(Region::Overlay) => {
            return Err(HostError::invalid_argument(
                "h7.ui.panel: overlays open with ctx.overlay, from a command or a widget event",
            ));
        }
        _ => {
            return Err(HostError::invalid_argument(
                "h7.ui.panel: region is \"sidebar\" or \"bottom\"",
            ));
        }
    };
    let spec = PanelSpec {
        id: panel_id(&cx.name, &fields.local, None),
        plugin: cx.name.clone(),
        region,
        title: fields.title,
        order: fields.order,
        width: fields.width,
        height: fields.height,
        session: fields.session,
        client: None,
        events: handlers.events(),
        widget: fields.widget,
    };
    hub(cx)?.upsert(spec).map_err(ui_error)?;
    cx.registry.borrow_mut().ui.insert(fields.local, handlers);
    Ok(())
}

fn update(lua: &Lua, cx: &UiCx, id: &Value, widget: Value) -> Result<(), HostError> {
    let id = text_arg(id, "h7.ui.update(id, widget): the id")?;
    let json: serde_json::Value = from_lua(lua, widget).map_err(HostError::invalid_argument)?;
    let widget = ui_spec::widget(&json).map_err(HostError::invalid_argument)?;
    hub(cx)?
        .update_widget(&panel_id(&cx.name, &id, None), widget)
        .map_err(ui_error)
}

fn remove(cx: &UiCx, id: &Value) -> Result<bool, HostError> {
    let id = text_arg(id, "h7.ui.remove(id): the id")?;
    let removed = hub(cx)?.remove(&panel_id(&cx.name, &id, None));
    cx.registry.borrow_mut().ui.remove(&id);
    Ok(removed)
}

/// `h7.ui.notify` and `ctx.notify`: a toast to `client` (or every window); false over the rate.
pub(crate) fn notify(
    cx: &UiCx,
    client: Option<u64>,
    text: &Value,
    opts: &Value,
) -> Result<bool, HostError> {
    let text = text_arg(text, "notify(text, opts?): the text")?;
    let mut level = NoticeLevel::Info;
    let mut timeout_ms = ui_limits::DEFAULT_TOAST_MS;
    if let Some(opts) = options(opts, "notify")? {
        match opts
            .raw_get::<Value>("level")
            .map_err(|e| HostError::invalid_argument(e.to_string()))?
        {
            Value::Nil => {}
            value => {
                level = match text_arg(&value, "notify: the level")?.as_str() {
                    "info" => NoticeLevel::Info,
                    "warn" => NoticeLevel::Warn,
                    "error" => NoticeLevel::Error,
                    other => {
                        return Err(HostError::invalid_argument(format!(
                            "notify: unknown level '{other}'"
                        )));
                    }
                };
            }
        }
        match opts
            .raw_get::<Value>("timeout_ms")
            .map_err(|e| HostError::invalid_argument(e.to_string()))?
        {
            Value::Nil => {}
            value => {
                timeout_ms = whole_number(&value).ok_or_else(|| {
                    HostError::invalid_argument("notify: timeout_ms is a whole number")
                })?;
            }
        }
    }
    // The hub clamps the text and the timeout.
    Ok(hub(cx)?.toast(
        client,
        Toast {
            plugin: cx.name.clone(),
            text,
            level,
            timeout_ms,
        },
    ))
}

fn formatter(cx: &UiCx, name: &Value, f: Value) -> Result<(), HostError> {
    let mut registry = cx.registry.borrow_mut();
    if !registry.open {
        return Err(HostError::invalid_argument(
            "h7.ui.formatter can only be called while the plugin loads",
        ));
    }
    let name = text_arg(name, "h7.ui.formatter(name, fn): the name")?;
    if !is_ui_name(&name) {
        return Err(HostError::invalid_argument(format!(
            "h7.ui.formatter: '{name}' is not an event name"
        )));
    }
    let Value::Function(f) = f else {
        return Err(HostError::invalid_argument(
            "h7.ui.formatter(name, fn): a function",
        ));
    };
    if registry.formatters.contains_key(&name) {
        return Err(HostError::invalid_argument(format!(
            "h7.ui.formatter: '{name}' already has a formatter"
        )));
    }
    if registry.formatters.len() >= MAX_FORMATTERS {
        return Err(HostError::new(
            ErrorCode::Limit,
            format!("at most {MAX_FORMATTERS} formatters"),
        ));
    }
    registry.formatters.insert(name, f);
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;

    use h7_protocol::ui::{Region, UiEventKind, Widget};
    use h7_server::ui::UiHub;

    use super::*;
    use crate::permissions::Grants;
    use crate::test_util::{RecordingActions, SECOND, TestState, on_plugin_thread, runtime};

    /// Runs `test` against a state whose server has `hub`.
    fn with_hub<F, Fut>(hub: UiHub, test: F)
    where
        F: FnOnce(TestState) -> Fut + Send + 'static,
        Fut: std::future::Future<Output = ()> + 'static,
    {
        let rt = runtime();
        let actions = Arc::new(RecordingActions {
            ui: Some(hub),
            ..RecordingActions::default()
        });
        let link = SessionLink {
            runtime: rt.handle().clone(),
            actions,
        };
        on_plugin_thread(move || async move {
            test(TestState::with_parts(
                Grants::none("test-plugin", Path::new(".")),
                Some(link),
            ))
            .await;
        });
        drop(rt);
    }

    /// Runs `body` (after a `code` helper) and returns its first value as a string.
    async fn text(st: &TestState, body: &str) -> String {
        let source = format!(
            r#"local function code(f, ...)
                local ok, e = pcall(f, ...)
                return ok and "ok" or e.code
            end
            {body}"#
        );
        let values = st.run(&source, SECOND).await.unwrap();
        match values.front() {
            Some(mlua::Value::String(s)) => s.to_str().unwrap().to_string(),
            other => format!("{other:?}"),
        }
    }

    const LIST: &str = r#"{ id = "s", region = "sidebar", widget = { type = "list", items = { { id = "a", text = "A" } } } }"#;

    #[test]
    fn a_panel_is_stored_with_its_owner_and_events() {
        let hub = UiHub::new();
        let probe = hub.clone();
        with_hub(hub, |st| async move {
            st.run(
                r#"h7.ui.panel({ id = "s", region = "sidebar", title = "S", width = 30,
                       widget = { type = "list", items = { { id = "a", text = "A" } } },
                       on_submit = function() end })"#,
                SECOND,
            )
            .await
            .unwrap();
            let panel = probe.get("test-plugin/s").unwrap();
            assert_eq!(
                (panel.plugin.as_str(), panel.region, panel.width),
                ("test-plugin", Region::Sidebar, Some(30))
            );
            assert_eq!(panel.events, vec![UiEventKind::Submit]);
            assert!(
                st.registry
                    .borrow()
                    .ui
                    .get("s")
                    .unwrap()
                    .on_submit
                    .is_some()
            );
        });
    }

    #[test]
    fn update_remove_and_their_errors() {
        let hub = UiHub::new();
        let probe = hub.clone();
        with_hub(hub, |st| async move {
            assert_eq!(
                text(
                    &st,
                    r#"return code(h7.ui.update, "s", { type = "text", lines = { "x" } })"#
                )
                .await,
                "not_found"
            );
            st.run(&format!("h7.ui.panel({LIST})"), SECOND)
                .await
                .unwrap();
            st.run(
                r#"h7.ui.update("s", { type = "text", lines = { "x" } })"#,
                SECOND,
            )
            .await
            .unwrap();
            let widget = probe.get("test-plugin/s").unwrap().widget;
            assert_eq!(
                widget,
                Widget::Text {
                    lines: vec![vec![h7_protocol::ui::Span::plain("x")]]
                }
            );
            assert_eq!(
                text(
                    &st,
                    r#"return tostring(h7.ui.remove("s")) .. tostring(h7.ui.remove("s"))"#
                )
                .await,
                "truefalse"
            );
            assert!(!st.registry.borrow().ui.contains_key("s"));
        });
    }

    #[test]
    fn bad_specs_raise_codes() {
        with_hub(UiHub::new(), |st| async move {
            let w = r#"widget = { type = "text", lines = {} }"#;
            for (spec, want) in [
                (format!(r#"{{ id = "s", region = "overlay", {w} }}"#), "invalid_argument"),
                (format!(r#"{{ id = "s", region = "left", {w} }}"#), "invalid_argument"),
                (format!(r#"{{ id = "Bad", region = "sidebar", {w} }}"#), "invalid_argument"),
                (r#"{ id = "s", region = "sidebar", widget = { type = "canvas" } }"#.to_owned(), "invalid_argument"),
                (format!(r#"{{ id = "s", region = "sidebar", on_submit = 42, {w} }}"#), "invalid_argument"),
                (
                    r#"{ id = "s", region = "sidebar", widget = { type = "list", items = (function() local t = {} for i = 1, 2001 do t[i] = { id = tostring(i), text = "x" } end return t end)() } }"#.to_owned(),
                    "invalid_argument",
                ),
            ] {
                let got = text(&st, &format!("return code(h7.ui.panel, {spec})")).await;
                assert_eq!(got, want, "{spec}");
            }
            let message = text(
                &st,
                &format!(r#"local ok, e = pcall(h7.ui.panel, {{ id = "s", region = "overlay", {w} }}) return e.message"#),
            )
            .await;
            assert!(message.contains("ctx.overlay"), "{message}");
            let got = text(
                &st,
                &format!(
                    r#"for i = 1, 8 do h7.ui.panel({{ id = "p" .. i, region = "sidebar", {w} }}) end
                       return code(h7.ui.panel, {{ id = "p9", region = "sidebar", {w} }})"#
                ),
            )
            .await;
            assert_eq!(got, "limit");
        });
    }

    #[test]
    fn notify_reports_the_rate() {
        with_hub(UiHub::new(), |st| async move {
            let got = text(
                &st,
                r#"local r = {}
                   for i = 1, 4 do r[i] = tostring(h7.ui.notify("hi")) end
                   return table.concat(r, ",")"#,
            )
            .await;
            assert_eq!(got, "true,true,true,false");
            let got = text(&st, r#"return code(h7.ui.notify, "x", { level = "loud" })"#).await;
            assert_eq!(got, "invalid_argument");
        });
    }

    #[test]
    fn formatters_register_only_while_loading() {
        with_hub(UiHub::new(), |st| async move {
            st.open_registry();
            let got = text(
                &st,
                r#"h7.ui.formatter("result", function() return "x" end)
                   local a = code(h7.ui.formatter, "result", function() end)
                   local b = code(h7.ui.formatter, "Bad", function() end)
                   return a .. "," .. b"#,
            )
            .await;
            assert_eq!(got, "invalid_argument,invalid_argument");
            assert!(st.registry.borrow().formatters.contains_key("result"));
            st.close_registry();
            let got = text(
                &st,
                r#"local ok, e = pcall(h7.ui.formatter, "late", function() end)
                   return e.code .. ": " .. e.message"#,
            )
            .await;
            assert_eq!(
                got,
                "invalid_argument: h7.ui.formatter can only be called while the plugin loads"
            );
        });
    }

    #[test]
    fn without_a_server_ui_calls_raise_internal() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let got = text(&st, &format!("return code(h7.ui.panel, {})", LIST)).await;
            assert_eq!(got, "internal");
        });
    }
}
