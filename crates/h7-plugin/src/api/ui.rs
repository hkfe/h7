//! `h7.ui.*`: panels, toasts and formatters.

use std::cell::RefCell;
use std::rc::Rc;

use h7_protocol::event::NoticeLevel;
use h7_protocol::ui::{
    PanelSpec, Region, Toast, Widget, is_ui_name, limits as ui_limits, panel_id,
};
use h7_server::ui::{UiError, UiHub};
use mlua::{Lua, Table, Value};

use super::sessions::{field, options, text_arg, whole_number};
use super::{ApiContext, host_fn};
use crate::convert::from_lua;
use crate::error::{ErrorCode, HostError};

/// `h7.has` names this module answers for: free text in `h7.ui.pick`, the diff widget, segment
/// commands, window focus.
pub(crate) const FEATURES: &[&str] = &["pick_text", "ui_diff", "ui_actions", "ui_focus"];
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
        "ui_bar",
        host_fn(
            lua,
            move |lua, (region, segments, opts): (Value, Value, Value)| {
                reply(lua, bar(lua, &c, &region, segments, &opts))
            },
        )?,
    )?;
    let c = Rc::clone(&ui);
    raw.set(
        "ui_pick",
        host_fn(lua, move |lua, spec: Value| reply(lua, pick(lua, &c, spec)))?,
    )?;
    let c = Rc::clone(&ui);
    raw.set(
        "ui_clear",
        host_fn(lua, move |lua, (region, id): (Value, Value)| {
            reply(lua, clear(&c, &region, &id))
        })?,
    )?;
    let c = Rc::clone(&ui);
    raw.set(
        "ui_focused",
        host_fn(lua, move |lua, session: Value| {
            reply(lua, focused(&c, &session))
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

/// `"header"` or `"statusline"`.
fn bar_region(region: &Value, call: &str) -> Result<Region, HostError> {
    match text_arg(region, call)?.as_str() {
        "header" => Ok(Region::Header),
        "statusline" => Ok(Region::Statusline),
        other => Err(HostError::invalid_argument(format!(
            "{call}: '{other}' is not \"header\" or \"statusline\""
        ))),
    }
}

fn region_name(region: Region) -> &'static str {
    match region {
        Region::Header => "header",
        Region::Statusline => "statusline",
        Region::Inline => "pick",
        _ => "panel",
    }
}

/// A local id from `opts.id`, or `default`.
fn local_id(value: Value, default: &str, call: &str) -> Result<String, HostError> {
    let id = match value {
        Value::Nil => return Ok(default.to_owned()),
        value => text_arg(&value, &format!("{call}: the id"))?,
    };
    if is_ui_name(&id) {
        Ok(id)
    } else {
        Err(HostError::invalid_argument(format!(
            "{call}: '{id}' is not an id: lower-case letters, digits, '-' and '_', at most 32"
        )))
    }
}

/// `h7.ui.header(segments, opts?)` and `h7.ui.statusline(segments, opts?)`: sets this plugin's
/// bar (`opts.id`, default the region's name) in that region. Empty segments remove it.
fn bar(
    lua: &Lua,
    cx: &UiCx,
    region: &Value,
    segments: Value,
    opts: &Value,
) -> Result<(), HostError> {
    let region = bar_region(region, "h7.ui.header/statusline: the region")?;
    let call = format!("h7.ui.{}", region_name(region));
    let opts = options(opts, &call)?;
    let local = local_id(field(&opts, "id"), region_name(region), &call)?;
    let priority = match field(&opts, "priority") {
        Value::Nil => 0,
        Value::Integer(n) => i32::try_from(n)
            .map_err(|_| HostError::invalid_argument(format!("{call}: priority out of range")))?,
        #[allow(clippy::cast_possible_truncation)]
        Value::Number(f) if f.fract() == 0.0 && f.abs() < 2.0e9 => f as i32,
        _ => {
            return Err(HostError::invalid_argument(format!(
                "{call}: priority is a whole number"
            )));
        }
    };
    let session = match field(&opts, "session") {
        Value::Nil => None,
        value => Some(text_arg(&value, &format!("{call}: the session"))?),
    };
    let json: serde_json::Value = from_lua(lua, segments).map_err(HostError::invalid_argument)?;
    let segments = ui_spec::segments(&json)
        .map_err(|e| HostError::invalid_argument(format!("{call}: {e}")))?;
    let id = panel_id(&cx.name, &local, None);
    let hub = hub(cx)?;
    if segments.is_empty() {
        hub.remove(&id);
        return Ok(());
    }
    hub.upsert(PanelSpec {
        id,
        plugin: cx.name.clone(),
        region,
        title: String::new(),
        order: priority,
        width: None,
        height: None,
        session,
        client: None,
        events: Vec::new(),
        widget: Widget::Bar { segments },
    })
    .map_err(ui_error)
}

/// `h7.ui.pick(spec)`, after the prelude turned items and values into ids: an inline picker on
/// `spec.client`'s window, or on every window without one.
fn pick(lua: &Lua, cx: &UiCx, spec: Value) -> Result<(), HostError> {
    let Value::Table(spec) = spec else {
        return Err(HostError::invalid_argument("h7.ui.pick(spec): a table"));
    };
    let client = match spec
        .raw_get::<Value>("client")
        .map_err(|e| HostError::invalid_argument(e.to_string()))?
    {
        Value::Nil => None,
        value => Some(whole_number(&value).ok_or_else(|| {
            HostError::invalid_argument("h7.ui.pick: client is a window id (ctx.client)")
        })?),
    };
    let (fields, handlers) = panel_from_lua(lua, &spec)?;
    let hub = hub(cx)?;
    if let Some(client) = client
        && !hub.is_attached(client)
    {
        return Err(HostError::invalid_argument(format!(
            "h7.ui.pick: window {client} shows no plugin UI (it has not called ui.attach)"
        )));
    }
    // Typed input needs a window that takes it (`ui_text`); a prompt with
    // nothing to pick needs every window it shows on to.
    if let Widget::Picker {
        items,
        text: Some(_),
        ..
    } = &fields.widget
    {
        match client {
            Some(client) if !hub.takes_text(client) => {
                return Err(HostError::invalid_argument(format!(
                    "h7.ui.pick: window {client} cannot take typed input"
                )));
            }
            None if items.is_empty() && !hub.all_take_text() => {
                return Err(HostError::invalid_argument(
                    "h7.ui.pick: a window shows plugin UI but cannot take typed input; \
                     pass items, or ctx.client of a window that can",
                ));
            }
            _ => {}
        }
    }
    let panel = PanelSpec {
        id: panel_id(&cx.name, &fields.local, client),
        plugin: cx.name.clone(),
        region: Region::Inline,
        title: fields.title,
        order: fields.order,
        width: None,
        height: None,
        session: fields.session,
        client,
        events: handlers.events(),
        widget: fields.widget,
    };
    let id = panel.id.clone();
    hub.upsert(panel).map_err(ui_error)?;
    // Kept with the overlays, by full id; those whose picker is gone are dropped here.
    let mut registry = cx.registry.borrow_mut();
    registry
        .overlays
        .retain(|open, _| *open == id || hub.get(open).is_some());
    registry.overlays.insert(id, handlers);
    Ok(())
}

/// `h7.ui.clear(region, id?)`: removes this plugin's header, status line or inline picker
/// (`id` defaults to the region's name, `pick` for a picker; a picker goes from every window).
/// True if something went.
fn clear(cx: &UiCx, region: &Value, id: &Value) -> Result<bool, HostError> {
    let call = "h7.ui.clear(region, id?)";
    let region = match text_arg(region, call)?.as_str() {
        "header" => Region::Header,
        "statusline" => Region::Statusline,
        "inline" | "pick" => Region::Inline,
        other => {
            return Err(HostError::invalid_argument(format!(
                "{call}: '{other}' is not \"header\", \"statusline\" or \"inline\" (panels use h7.ui.remove)"
            )));
        }
    };
    let local = local_id(id.clone(), region_name(region), call)?;
    let hub = hub(cx)?;
    let removed = if region == Region::Inline {
        let removed = hub.remove_everywhere(&cx.name, &local);
        cx.registry
            .borrow_mut()
            .overlays
            .retain(|open, _| hub.get(open).is_some());
        removed
    } else {
        hub.remove(&panel_id(&cx.name, &local, None))
    };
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

/// `h7.ui.focused(session?)`: true if a window has the user's focus (and, with `session`, shows
/// that session). False on a server without windows.
fn focused(cx: &UiCx, session: &Value) -> Result<bool, HostError> {
    let session = match session {
        Value::Nil => None,
        value => Some(text_arg(value, "h7.ui.focused(session?): the session")?),
    };
    Ok(hub(cx).is_ok_and(|hub| hub.focused(session.as_deref())))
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
    fn header_and_statusline_set_bars_and_empty_clears() {
        use h7_protocol::ui::{Align, LiveValue, Segment, StyleToken};
        let hub = UiHub::new();
        let probe = hub.clone();
        with_hub(hub, move |st| async move {
            st.run(
                r##"h7.ui.header({
                       { text = "h7.dev", tone = "accent", bold = true },
                       { value = "model", align = "right", fg = "#ff8800" },
                   }, { priority = 10 })
                   h7.ui.statusline({ "plain", { text = "on {}", value = "git_branch" } })
                   h7.ui.statusline({ { value = "cwd_name", align = "center" } }, { id = "where", priority = -1 })"##,
                SECOND,
            )
            .await
            .unwrap();
            let header = probe.get("test-plugin/header").unwrap();
            assert_eq!((header.region, header.order), (Region::Header, 10));
            let Widget::Bar { segments } = &header.widget else {
                panic!("{:?}", header.widget)
            };
            assert_eq!(
                segments[0],
                Segment {
                    text: "h7.dev".into(),
                    tone: StyleToken::Accent,
                    bold: true,
                    ..Segment::default()
                }
            );
            assert_eq!(
                (
                    segments[1].value,
                    segments[1].align,
                    segments[1].fg.as_deref()
                ),
                (Some(LiveValue::Model), Align::Right, Some("#ff8800"))
            );
            let status = probe.get("test-plugin/statusline").unwrap();
            assert_eq!(status.region, Region::Statusline);
            let where_ = probe.get("test-plugin/where").unwrap();
            assert_eq!((where_.region, where_.order), (Region::Statusline, -1));

            assert_eq!(text(&st, r#"h7.ui.header({}) return "done""#).await, "done");
            assert!(probe.get("test-plugin/header").is_none(), "empty: no row");
            assert_eq!(
                text(
                    &st,
                    r#"return tostring(h7.ui.clear("statusline", "where")) .. tostring(h7.ui.clear("statusline", "where"))"#
                )
                .await,
                "truefalse"
            );
            assert!(probe.get("test-plugin/statusline").is_some());
            assert_eq!(
                text(&st, r#"return tostring(h7.ui.clear("statusline"))"#).await,
                "true"
            );
            for bad in [
                r#"code(h7.ui.header, { { value = "weather" } })"#,
                r#"code(h7.ui.header, { { text = "x", fg = "orange" } })"#,
                r#"code(h7.ui.header, { { text = "x" } }, { id = "Bad" })"#,
                r#"code(h7.ui.header, { { text = "x" } }, { priority = 1.5 })"#,
                r#"code(h7.ui.statusline, "x")"#,
                r#"code(h7.ui.clear, "sidebar")"#,
            ] {
                assert_eq!(
                    text(&st, &format!("return {bad}")).await,
                    "invalid_argument",
                    "{bad}"
                );
            }
        });
    }

    #[test]
    fn focused_says_whether_a_window_watching_the_session_has_the_focus() {
        let hub = UiHub::new();
        hub.set_focus(4, true, Some("s1".into()));
        hub.set_focus(5, false, Some("s2".into()));
        with_hub(hub, |st| async move {
            let ask = r#"return tostring(h7.ui.focused()) .. tostring(h7.ui.focused("s1"))
                .. tostring(h7.ui.focused("s2")) .. code(h7.ui.focused, 3)"#;
            assert_eq!(text(&st, ask).await, "truetruefalseinvalid_argument");
            assert_eq!(
                text(&st, r#"return tostring(h7.has("ui_focus"))"#).await,
                "true"
            );
        });
    }

    #[test]
    fn pick_shows_an_inline_picker_and_gives_back_the_value() {
        use h7_protocol::ui::{ListItem, Span};
        let hub = UiHub::new();
        hub.attach(4);
        let probe = hub.clone();
        with_hub(hub, move |st| async move {
            st.run(
                r##"PICKED = "nothing"
                   h7.ui.pick({
                       title = "Pick a colour",
                       items = { "red", { label = "Green", hint = "go", value = { rgb = "#0f0" } } },
                       on_pick = function(v) PICKED = if type(v) == "table" then v.rgb else v end,
                   })"##,
                SECOND,
            )
            .await
            .unwrap();
            let panel = probe.get("test-plugin/pick").expect("on every window");
            assert_eq!(
                (panel.region, panel.client, panel.title.as_str()),
                (Region::Inline, None, "Pick a colour")
            );
            assert_eq!(panel.events, vec![UiEventKind::Submit]);
            let Widget::Picker { items, .. } = &panel.widget else {
                panic!("{:?}", panel.widget)
            };
            assert_eq!(
                items[1],
                ListItem {
                    id: "2".into(),
                    text: vec![Span::plain("Green")],
                    hint: vec![Span::plain("go")],
                }
            );
            let on_submit = st.registry.borrow().overlays["test-plugin/pick"]
                .on_submit
                .clone()
                .unwrap();
            on_submit.call::<()>(("2", mlua::Value::Nil)).unwrap();
            assert_eq!(text(&st, "return PICKED").await, "#0f0");
            on_submit.call::<()>(("1", mlua::Value::Nil)).unwrap();
            assert_eq!(text(&st, "return PICKED").await, "red");
            on_submit.call::<()>(("99", mlua::Value::Nil)).unwrap();
            assert_eq!(text(&st, "return PICKED").await, "red", "no such item");

            st.run(
                r#"h7.ui.pick({ id = "mine", client = 4, items = { "a" }, on_pick = function() end })"#,
                SECOND,
            )
            .await
            .unwrap();
            let panel = probe.get("test-plugin/mine@4").expect("on window 4");
            assert_eq!(panel.client, Some(4));
            assert_eq!(
                text(
                    &st,
                    r#"return code(h7.ui.pick, { client = 5, items = { "a" } })"#
                )
                .await,
                "invalid_argument",
                "window 5 shows no plugin UI"
            );
            for bad in [
                r#"code(h7.ui.pick, { items = 3 })"#,
                r#"code(h7.ui.pick, { items = { 3 } })"#,
                r#"code(h7.ui.pick, { items = {}, on_pick = 1 })"#,
                r#"code(h7.ui.pick, "x")"#,
            ] {
                assert_eq!(
                    text(&st, &format!("return {bad}")).await,
                    "invalid_argument",
                    "{bad}"
                );
            }
            assert_eq!(
                text(&st, r#"return tostring(h7.ui.clear("inline", "mine"))"#).await,
                "true"
            );
            assert!(probe.get("test-plugin/mine@4").is_none());
            assert!(
                !st.registry
                    .borrow()
                    .overlays
                    .contains_key("test-plugin/mine@4")
            );
        });
    }

    #[test]
    fn pick_takes_typed_text_on_a_window_that_can_and_refuses_on_one_that_cannot() {
        use h7_protocol::ui::PickText;
        let hub = UiHub::new();
        hub.attach(4);
        hub.attach_text(4);
        hub.attach(5);
        let probe = hub.clone();
        with_hub(hub, move |st| async move {
            st.run(
                r#"PICKED = "nothing"
                   h7.ui.pick({
                       client = 4,
                       items = { "red" },
                       text = { placeholder = "a colour", label = "Another…" },
                       on_pick = function(v) PICKED = if type(v) == "table" then "typed " .. v.text else v end,
                   })"#,
                SECOND,
            )
            .await
            .unwrap();
            let panel = probe.get("test-plugin/pick@4").expect("on window 4");
            let Widget::Picker { text: typed, .. } = &panel.widget else {
                panic!("{:?}", panel.widget)
            };
            assert_eq!(
                typed.as_deref(),
                Some(&PickText {
                    placeholder: "a colour".into(),
                    initial: String::new(),
                    label: "Another…".into(),
                })
            );
            let on_submit = st.registry.borrow().overlays["test-plugin/pick@4"]
                .on_submit
                .clone()
                .unwrap();
            on_submit
                .call::<()>((mlua::Value::Nil, mlua::Value::Nil, "teal"))
                .unwrap();
            assert_eq!(text(&st, "return PICKED").await, "typed teal");
            on_submit.call::<()>(("1", mlua::Value::Nil)).unwrap();
            assert_eq!(text(&st, "return PICKED").await, "red");

            // Window 5 has no `ui_text`.
            let refused = text(
                &st,
                r#"local ok, e = pcall(h7.ui.pick, { client = 5, items = { "a" }, text = true })
                   return e.message"#,
            )
            .await;
            assert!(
                refused.contains("h7.ui.pick: window 5 cannot take typed input"),
                "{refused}"
            );
            // A prompt for every window needs every window to take text.
            assert_eq!(
                text(&st, r#"return code(h7.ui.prompt, { title = "Name?" })"#).await,
                "invalid_argument"
            );
            // On window 4, `h7.ui.prompt` is a picker with only the line.
            st.run(
                r#"TYPED = nil
                   h7.ui.prompt({ client = 4, title = "Name?", initial = "a", on_submit = function(t) TYPED = t end })"#,
                SECOND,
            )
            .await
            .unwrap();
            let panel = probe.get("test-plugin/prompt@4").expect("the prompt");
            let Widget::Picker {
                items, text: line, ..
            } = &panel.widget
            else {
                panic!("{:?}", panel.widget)
            };
            assert!(items.is_empty());
            assert_eq!(line.as_ref().map(|t| t.initial.as_str()), Some("a"));
            let on_submit = st.registry.borrow().overlays["test-plugin/prompt@4"]
                .on_submit
                .clone()
                .unwrap();
            on_submit
                .call::<()>((mlua::Value::Nil, mlua::Value::Nil, "ada"))
                .unwrap();
            assert_eq!(text(&st, "return TYPED").await, "ada");
            assert_eq!(
                text(&st, r#"return tostring(h7.has("pick_text"))"#).await,
                "true"
            );
        });
    }

    #[test]
    fn a_picker_has_no_way_to_set_the_mode() {
        // The ctx an inline picker's handler gets is a ui_ctx: no mode setter (see
        // ctx::tests::a_plugin_has_no_way_to_set_the_mode); the picker API takes no mode.
        let hub = UiHub::new();
        with_hub(hub, move |st| async move {
            let got = text(
                &st,
                r#"local names = {}
                   for k in h7.ui do names[#names + 1] = k end
                   table.sort(names)
                   return table.concat(names, ",")"#,
            )
            .await;
            assert_eq!(
                got,
                "clear,focused,formatter,header,notify,panel,pick,prompt,remove,statusline,theme,update"
            );
            assert!(!got.contains("mode") && !got.contains("permission"));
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
