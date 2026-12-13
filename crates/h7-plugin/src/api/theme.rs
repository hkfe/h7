//! `h7.ui.theme`: the terminal UI's themes. `list` and `get` read; `preview` and `set` change
//! what windows draw with, and need the `themes` permission.

use std::rc::Rc;

use h7_server::themes;
use mlua::{Lua, Table, Value};

use super::sessions::{field, no_server, options, text_arg, whole_number};
use super::{ApiContext, host_fn};
use crate::error::HostError;
use crate::prelude::reply;

/// `h7.has` names this module answers for.
pub(crate) const FEATURES: &[&str] = &["ui_theme"];

/// Where the theme files are: `<home>/themes`, as the windows read them.
fn themes_dir() -> std::path::PathBuf {
    h7_protocol::paths::home_dir().join("themes")
}

/// A theme name that is there to pick, or `invalid_argument` saying why not.
fn existing(name: &Value, call: &str) -> Result<String, HostError> {
    let name = text_arg(name, &format!("{call}: the theme's name"))?;
    if !themes::valid_name(&name) {
        return Err(HostError::invalid_argument(format!(
            "{call}: '{name}' is not a theme name (letters, digits, - and _)"
        )));
    }
    if !themes::exists(&themes_dir(), &name) {
        return Err(HostError::invalid_argument(format!(
            "{call}: there is no theme {name}"
        )));
    }
    Ok(name)
}

fn list(lua: &Lua) -> Result<Table, HostError> {
    let lua_error = |e: mlua::Error| HostError::invalid_argument(e.to_string());
    let out = lua.create_table().map_err(lua_error)?;
    for (i, theme) in themes::list(&themes_dir()).into_iter().enumerate() {
        let entry = lua.create_table().map_err(lua_error)?;
        entry.set("name", theme.name).map_err(lua_error)?;
        entry
            .set("description", theme.description)
            .map_err(lua_error)?;
        entry.set("builtin", theme.builtin).map_err(lua_error)?;
        out.set(i + 1, entry).map_err(lua_error)?;
    }
    Ok(out)
}

fn get(cx: &ApiContext) -> String {
    cx.link
        .as_ref()
        .and_then(|link| link.actions.theme())
        .unwrap_or_else(|| themes::BUILTIN.to_owned())
}

/// `preview(name?, { client? })`: shows `name` on that window (every window without one) until
/// another preview, `preview(nil)` or `set`; `config.toml` is not touched.
fn preview(cx: &ApiContext, name: &Value, opts: &Value) -> Result<(), HostError> {
    let call = "h7.ui.theme.preview(name?, opts?)";
    cx.grants.themes()?;
    let name = match name {
        Value::Nil => None,
        value => Some(existing(value, call)?),
    };
    let client = match field(&options(opts, call)?, "client") {
        Value::Nil => None,
        value => Some(whole_number(&value).ok_or_else(|| {
            HostError::invalid_argument(format!("{call}: client is a window id (ctx.client)"))
        })?),
    };
    let hub = super::ui::hub(&super::ui::UiCx {
        name: cx.name.clone(),
        registry: Rc::clone(&cx.registry),
        link: cx.link.clone(),
    })?;
    if let Some(client) = client
        && !hub.is_attached(client)
    {
        return Err(HostError::invalid_argument(format!(
            "{call}: window {client} shows no plugin UI"
        )));
    }
    hub.preview_theme(client, name);
    Ok(())
}

/// `set(name)`: writes `theme = "<name>"` into `config.toml`; every window redraws with it,
/// and previews end.
fn set(cx: &ApiContext, name: &Value) -> Result<(), HostError> {
    let call = "h7.ui.theme.set(name)";
    cx.grants.themes()?;
    let name = existing(name, call)?;
    let link = cx.link.as_ref().ok_or_else(no_server)?;
    link.actions
        .set_theme(&name)
        .map_err(super::core_host_error)?;
    if let Some(hub) = link.actions.ui() {
        hub.preview_theme(None, None);
    }
    Ok(())
}

pub(super) fn install(lua: &Lua, raw: &Table, cx: &Rc<ApiContext>) -> mlua::Result<()> {
    raw.set(
        "ui_theme_list",
        host_fn(lua, |lua, ()| {
            let listed = list(lua);
            reply(lua, listed)
        })?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "ui_theme_get",
        host_fn(lua, move |lua, ()| reply::<String>(lua, Ok(get(&c))))?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "ui_theme_preview",
        host_fn(lua, move |lua, (name, opts): (Value, Value)| {
            reply(lua, preview(&c, &name, &opts))
        })?,
    )?;
    let c = Rc::clone(cx);
    raw.set(
        "ui_theme_set",
        host_fn(lua, move |lua, name: Value| reply(lua, set(&c, &name)))?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::path::Path;
    use std::sync::Arc;
    use std::time::Duration;

    use h7_protocol::plugin::PermissionSet;
    use h7_protocol::ui::UiOp;
    use h7_server::ui::UiHub;

    use crate::link::SessionLink;
    use crate::permissions::Grants;
    use crate::test_util::{RecordingActions, TestState, on_plugin_thread, runtime};

    fn grants(themes: bool) -> Grants {
        Grants::new(
            "test-plugin",
            Path::new("/p"),
            PermissionSet {
                themes,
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
            let source = format!(
                r#"local function code(f, ...)
                    local ok, e = pcall(f, ...)
                    return ok and "ok" or e.code
                end
                {code}"#
            );
            let out = st.run(&source, Duration::from_secs(5)).await.unwrap();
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

    fn with_hub() -> (Arc<RecordingActions>, UiHub) {
        let hub = UiHub::new();
        let actions = Arc::new(RecordingActions {
            ui: Some(hub.clone()),
            ..RecordingActions::default()
        });
        (actions, hub)
    }

    #[test]
    fn reading_needs_no_permission() {
        let (actions, _) = with_hub();
        let out = run(
            grants(false),
            actions.clone(),
            r#"local list = h7.ui.theme.list()
               return h7.ui.theme.get(), list[1].name, tostring(list[1].builtin),
                   tostring(h7.has("ui_theme"))"#,
        );
        assert_eq!(out, ["ember", "ember", "true", "true"]);
        *actions.theme.lock().unwrap() = Some("paper".into());
        let out = run(grants(false), actions, "return h7.ui.theme.get()");
        assert_eq!(out, ["paper"]);
    }

    #[test]
    fn changing_needs_the_themes_permission() {
        let (actions, _) = with_hub();
        let out = run(
            grants(false),
            actions.clone(),
            r#"return code(h7.ui.theme.preview, "ember"), code(h7.ui.theme.set, "ember"),
                   code(h7.ui.theme.preview, nil)"#,
        );
        assert_eq!(
            out,
            [
                "permission_denied",
                "permission_denied",
                "permission_denied"
            ]
        );
        assert!(actions.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn preview_reaches_the_windows_and_set_writes_and_ends_previews() {
        let (actions, hub) = with_hub();
        hub.attach(4);
        let (_, mut directed) = hub.subscribe();
        let out = run(
            grants(true),
            actions.clone(),
            r#"h7.ui.theme.preview("ember", { client = 4 })
               h7.ui.theme.preview(nil)
               h7.ui.theme.set("ember")
               return code(h7.ui.theme.preview, "no-such-theme"), code(h7.ui.theme.set, "../x"),
                   code(h7.ui.theme.preview, "ember", { client = 9 }), code(h7.ui.theme.set, 3)"#,
        );
        assert_eq!(
            out,
            [
                "invalid_argument",
                "invalid_argument",
                "invalid_argument",
                "invalid_argument"
            ]
        );
        assert_eq!(
            actions.calls.lock().unwrap().as_slice(),
            ["set_theme ember"]
        );
        let mut seen = Vec::new();
        while let Ok(d) = directed.try_recv() {
            if let UiOp::Theme { name } = d.op {
                seen.push((d.client, name));
            }
        }
        assert_eq!(
            seen,
            [
                (Some(4), Some("ember".to_owned())),
                (None, None),
                (None, None)
            ]
        );
    }
}
