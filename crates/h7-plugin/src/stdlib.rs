//! H7's Luau standard library: library code embedded in the binary and
//! loaded into every plugin state as `h7.<module>`.
//!
//! It is not a plugin. It registers nothing, holds no grant and keeps no
//! state outside the plugin's own heap; every `h7.*` call it makes is
//! checked against the grants of the plugin that called it. Each chunk is
//! called once, at build time, with the `h7` table (before the sandbox
//! freezes it) and the host's raw functions, and returns its module table. Chunk names are `@h7/<module>`,
//! so tracebacks point into the library.

use mlua::{Lua, Table};

use crate::sandbox::load_text;

/// (field of `h7`, source), in load order: a later module may use an earlier one.
pub(crate) const MODULES: &[(&str, &str)] = &[
    ("mailbox", include_str!("std/mailbox.luau")),
    ("workflow", include_str!("std/workflow.luau")),
];

pub(crate) fn install(lua: &Lua, h7: &Table, raw: &Table) -> mlua::Result<()> {
    for (name, source) in MODULES {
        let chunk = load_text(lua, source.as_bytes(), &format!("=@h7/{name}"))?;
        let module: Table = chunk.call((h7.clone(), raw.clone()))?;
        h7.raw_set(*name, module)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use super::MODULES;
    use crate::test_util::{TestState, on_plugin_thread};
    use std::time::Duration;

    #[test]
    fn the_library_is_in_every_state_and_frozen() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let out = st
                .run(
                    r#"return type(h7.mailbox.open) .. " " .. tostring(table.isfrozen(h7.mailbox))"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            assert_eq!(
                out.into_iter().next().unwrap().to_string().unwrap(),
                "function true"
            );
        });
    }

    #[test]
    fn library_errors_name_the_library() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let out = st
                .run(
                    r#"local ok, e = pcall(h7.mailbox.open, 42) return e.code .. " " .. e.message"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            let text = out.into_iter().next().unwrap().to_string().unwrap();
            assert!(text.starts_with("invalid_argument h7.mailbox: "), "{text}");
        });
    }

    #[test]
    fn the_library_runs_with_the_callers_grants() {
        on_plugin_thread(|| async {
            // TestState has no grants: the library cannot reach memory either.
            let st = TestState::new();
            let out = st
                .run(
                    r#"local ok, e = pcall(function() return h7.mailbox.open("x", { scope = "global" }):peek("a") end) return e.code"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            assert_eq!(
                out.into_iter().next().unwrap().to_string().unwrap(),
                "permission_denied"
            );
        });
    }

    #[test]
    fn the_library_registers_nothing() {
        for (name, source) in MODULES {
            for call in [
                "h7.on(",
                "h7.command(",
                "h7.tool(",
                "h7.status(",
                "h7.key(",
                "h7.setting(",
            ] {
                assert!(
                    !source.contains(call),
                    "@h7/{name} calls {call}: library code registers nothing"
                );
            }
        }
    }

    #[test]
    fn no_workflow_starts_while_the_plugin_loads() {
        on_plugin_thread(|| async {
            let st = TestState::new();
            let text =
                |values: mlua::MultiValue| values.into_iter().next().unwrap().to_string().unwrap();
            let out = st
                .run(
                    "return tostring(#h7.workflow.list())",
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            assert_eq!(text(out), "0");
            st.open_registry();
            let out = st
                .run(
                    r#"local ok, e = pcall(h7.workflow.run, { name = "w", steps = { { name = "a", run = function() end } } })
                       return e.code .. " " .. tostring(#h7.workflow.list())"#,
                    Duration::from_secs(1),
                )
                .await
                .unwrap();
            // The task underneath cannot start while the plugin loads.
            assert_eq!(text(out), "invalid_argument 0");
        });
    }
}
