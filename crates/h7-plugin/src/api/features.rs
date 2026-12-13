//! `h7.api_version` and `h7.has(feature)`: each M10 module says which feature names it answers
//! for, so a plugin can test for a power instead of failing on a missing function.

use std::rc::Rc;

use h7_protocol::plugin::PLUGIN_API_VERSION;
use mlua::{Lua, Table, Value};

use super::{ApiContext, host_fn};

/// Every feature name M10 defines (the table in the plan's "Shared contracts").
#[allow(
    dead_code,
    reason = "read by tests now, and by the types check of Task 2"
)]
pub(crate) const KNOWN: &[&str] = &[
    "fs_watch",
    "process",
    "http",
    "rich_completion",
    "mention",
    "on_submit",
    "libraries",
    "plugin_calls",
    "plugin_events",
    "os_notify",
    "os_clipboard",
    "pick_text",
    "ui_diff",
    "ui_actions",
    "ui_focus",
    "ui_theme",
    "jobs",
    "tunnel",
    "reasoning",
    "resume",
    "text",
];

/// Core features that no single module owns: `h7.on("reasoning")` hooks the agent's recorded
/// reasoning, and sessions survive a server restart (`resume`).
const CORE: &[&str] = &["reasoning", "resume"];

/// What this build answers `true` for.
pub(crate) fn all() -> Vec<&'static str> {
    [
        super::watch::FEATURES,
        super::process::FEATURES,
        super::http::FEATURES,
        super::input::FEATURES,
        super::peers::FEATURES,
        super::os::FEATURES,
        super::ui::FEATURES,
        super::job::FEATURES,
        super::tunnel::FEATURES,
        super::text::FEATURES,
        super::theme::FEATURES,
        CORE,
    ]
    .concat()
}

pub(super) fn install(lua: &Lua, raw: &Table, _cx: &Rc<ApiContext>) -> mlua::Result<()> {
    raw.set("api_version", PLUGIN_API_VERSION)?;
    raw.set(
        "has",
        host_fn(lua, |_, name: Value| {
            let Value::String(name) = name else {
                return Err(mlua::Error::runtime(
                    "h7.has(feature): feature must be a string",
                ));
            };
            let name = name.to_str()?.to_string();
            Ok(all().contains(&name.as_str()))
        })?,
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use crate::test_util::{TestState, on_plugin_thread};
    use std::time::Duration;

    #[test]
    fn the_api_version_and_features() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let out = st
                .run(
                    r#"return h7.api_version, h7.api, h7.has("http"), h7.has("nope"), pcall(h7.has, 1), h7.has("reasoning"), h7.has("resume")"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            let values: Vec<String> = out.into_iter().map(|v| format!("{v:?}")).collect();
            assert_eq!(values[0], "Integer(2)");
            assert_eq!(values[1], "Integer(2)");
            assert_eq!(values[2], "Boolean(true)"); // h7.http answers for itself
            assert_eq!(values[3], "Boolean(false)");
            assert_eq!(values[4], "Boolean(false)"); // a non-string is an error
            assert_eq!(values[5], "Boolean(true)"); // reasoning (pcall is cut to one value)
            assert_eq!(values[6], "Boolean(true)"); // resume
        });
    }

    #[test]
    fn every_feature_is_owned_once() {
        let all = super::all();
        let mut seen = std::collections::BTreeSet::new();
        for name in &all {
            assert!(seen.insert(*name), "{name} is claimed twice");
            assert!(super::KNOWN.contains(name), "{name} is not in KNOWN");
        }
    }
}
