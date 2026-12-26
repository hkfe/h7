//! Error values: what a fallible call of the plugin API returns.
//!
//! A new fallible call returns `(value?, H7Error?)`: a failure is a value,
//! and misuse (a wrong argument) throws. An `H7Error` is a table
//! `{code, message, retry?, after_ms?, details?}`. Core codes are
//! `h7/<code>` ([`Code`]); a plugin's own are `<plugin>/<code>`, made with
//! `h7.error(code, vars?)`.
//!
//! Thrown errors work as they always did. A new throw's text starts with
//! its code, `"h7/bad_argument: <message>"`, so a caller can read it with
//! `tostring(err):match("(h7/[%w_]+):")`.

use mlua::{Lua, Result, Table, Value};

/// The core error codes, `h7/<code>`. docs/plugins/contract.md has the
/// format; each new API adds its codes here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Code {
    BadArgument,
    NotAsync,
    Unavailable,
    PermDenied,
    PermPending,
    Cancelled,
    DeadlineExceeded,
    Internal,
    TooMany,
    StoreQuota,
    StoreUnserializable,
    StoreIo,
    NetHostDenied,
    NetSchemeDenied,
    NetPrivateAddress,
    NetDns,
    NetConnect,
    NetTls,
    NetTimeout,
    NetTooLarge,
    NetTooMany,
    ExportMissing,
    ExportVersion,
    BusTooDeep,
    BusRate,
    BusTooLarge,
    HookTooLarge,
}

impl Code {
    pub const ALL: [Code; 27] = [
        Code::BadArgument,
        Code::NotAsync,
        Code::Unavailable,
        Code::PermDenied,
        Code::PermPending,
        Code::Cancelled,
        Code::DeadlineExceeded,
        Code::Internal,
        Code::TooMany,
        Code::StoreQuota,
        Code::StoreUnserializable,
        Code::StoreIo,
        Code::NetHostDenied,
        Code::NetSchemeDenied,
        Code::NetPrivateAddress,
        Code::NetDns,
        Code::NetConnect,
        Code::NetTls,
        Code::NetTimeout,
        Code::NetTooLarge,
        Code::NetTooMany,
        Code::ExportMissing,
        Code::ExportVersion,
        Code::BusTooDeep,
        Code::BusRate,
        Code::BusTooLarge,
        Code::HookTooLarge,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Code::BadArgument => "h7/bad_argument",
            Code::NotAsync => "h7/not_async",
            Code::Unavailable => "h7/unavailable",
            Code::PermDenied => "h7/perm_denied",
            Code::PermPending => "h7/perm_pending",
            Code::Cancelled => "h7/cancelled",
            Code::DeadlineExceeded => "h7/deadline_exceeded",
            Code::Internal => "h7/internal",
            Code::TooMany => "h7/too_many",
            Code::StoreQuota => "h7/store_quota",
            Code::StoreUnserializable => "h7/store_unserializable",
            Code::StoreIo => "h7/store_io",
            Code::NetHostDenied => "h7/net_host_denied",
            Code::NetSchemeDenied => "h7/net_scheme_denied",
            Code::NetPrivateAddress => "h7/net_private_address",
            Code::NetDns => "h7/net_dns",
            Code::NetConnect => "h7/net_connect",
            Code::NetTls => "h7/net_tls",
            Code::NetTimeout => "h7/net_timeout",
            Code::NetTooLarge => "h7/net_too_large",
            Code::NetTooMany => "h7/net_too_many",
            Code::ExportMissing => "h7/export_missing",
            Code::ExportVersion => "h7/export_version",
            Code::BusTooDeep => "h7/bus_too_deep",
            Code::BusRate => "h7/bus_rate",
            Code::BusTooLarge => "h7/bus_too_large",
            Code::HookTooLarge => "h7/hook_too_large",
        }
    }
}

impl std::fmt::Display for Code {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A thrown error that starts with its code: `"h7/bad_argument: <message>"`.
pub fn throw(code: Code, message: impl std::fmt::Display) -> mlua::Error {
    mlua::Error::runtime(format!("{code}: {message}"))
}

/// A wrong argument: `"h7/bad_argument: <message>"`.
pub fn bad_argument(message: impl std::fmt::Display) -> mlua::Error {
    throw(Code::BadArgument, message)
}

/// An error value, before it becomes a Lua table.
#[derive(Clone, Debug, PartialEq)]
pub struct H7Error {
    /// `h7/<code>` or `<plugin>/<code>`.
    pub code: String,
    /// One plain sentence.
    pub message: String,
    pub retry: Option<bool>,
    pub after_ms: Option<u64>,
    /// Boxed: a `serde_json::Value` is three times bigger when a build
    /// turns on serde_json's `preserve_order` (the `anthropic` SDK does),
    /// and every `Result<_, H7Error>` would carry that size.
    pub details: Option<Box<serde_json::Value>>,
}

impl H7Error {
    pub fn new(code: Code, message: impl Into<String>) -> H7Error {
        H7Error {
            code: code.as_str().to_string(),
            message: message.into(),
            retry: None,
            after_ms: None,
            details: None,
        }
    }

    /// The same error, marked as worth trying again (after `after_ms`).
    pub fn retry(mut self, after_ms: Option<u64>) -> H7Error {
        self.retry = Some(true);
        self.after_ms = after_ms;
        self
    }

    /// The same error with `details[key] = value`.
    pub fn detail(mut self, key: &str, value: impl Into<serde_json::Value>) -> H7Error {
        let details = self
            .details
            .get_or_insert_with(|| Box::new(serde_json::Value::Object(Default::default())));
        if let serde_json::Value::Object(map) = &mut **details {
            map.insert(key.to_string(), value.into());
        }
        self
    }

    /// The error as Lua sees it: a table with a `tostring` of
    /// `"<code>: <message>"`.
    pub fn to_lua(&self, lua: &Lua) -> Result<Table> {
        let table = lua.create_table()?;
        table.raw_set("code", self.code.as_str())?;
        table.raw_set("message", self.message.as_str())?;
        if let Some(retry) = self.retry {
            table.raw_set("retry", retry)?;
        }
        if let Some(after_ms) = self.after_ms {
            table.raw_set("after_ms", after_ms)?;
        }
        if let Some(details) = &self.details {
            let details = crate::json::decode(lua, details)?;
            crate::env::freeze_deep(&details);
            table.raw_set("details", details)?;
        }
        table.set_metatable(Some(meta(lua)?))?;
        table.set_readonly(true);
        Ok(table)
    }
}

const META: &str = "h7.error.meta";

/// The metatable every error table shares: read-only and hidden, so no
/// plugin can change how another's errors print.
pub(super) fn meta(lua: &Lua) -> Result<Table> {
    if let Ok(Some(meta)) = lua.named_registry_value::<Option<Table>>(META) {
        return Ok(meta);
    }
    let meta = lua.create_table()?;
    meta.raw_set(
        "__tostring",
        lua.create_function(|_, t: Table| {
            let code: String = t.raw_get("code").unwrap_or_default();
            let message: String = t.raw_get("message").unwrap_or_default();
            Ok(format!("{code}: {message}"))
        })?,
    )?;
    meta.raw_set("__metatable", false)?;
    meta.set_readonly(true);
    lua.set_named_registry_value(META, &meta)?;
    Ok(meta)
}

/// `h7.error(code, vars?)` for plugin `plugin`: `<plugin>/<code>`, with
/// `vars` as its details. The message is `vars.message`, or the code;
/// `{name}` in it is replaced by `vars.name`. `vars.retry` and
/// `vars.after_ms` become the error's own fields.
pub fn plugin_error(lua: &Lua, plugin: &str, code: &str, vars: Option<Table>) -> Result<Table> {
    plugin_h7error(lua, plugin, code, vars)?.to_lua(lua)
}

/// [`plugin_error`] before it becomes a table.
pub fn plugin_h7error(lua: &Lua, plugin: &str, code: &str, vars: Option<Table>) -> Result<H7Error> {
    let own = match code.split_once('/') {
        None => code,
        Some((prefix, rest)) if prefix == plugin => rest,
        Some(_) => {
            return Err(bad_argument(format!(
                "error code {code:?} belongs to another plugin; use a code of your own, such as \"not_found\""
            )));
        }
    };
    if own.is_empty()
        || !own
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(bad_argument(format!(
            "error code {code:?} must be lowercase letters, digits and _"
        )));
    }
    let full = format!("{plugin}/{own}");
    let mut error = H7Error {
        message: full.clone(),
        code: full,
        retry: None,
        after_ms: None,
        details: None,
    };
    if let Some(vars) = vars {
        let details = crate::json::encode(lua, &Value::Table(vars.clone()))
            .map_err(|e| bad_argument(format!("error vars: {e}")))?;
        if let serde_json::Value::Object(map) = &details {
            if let Some(serde_json::Value::String(message)) = map.get("message") {
                error.message = message.clone();
            }
            if let Some(serde_json::Value::Bool(retry)) = map.get("retry") {
                error.retry = Some(*retry);
            }
            if let Some(after) = map.get("after_ms").and_then(|v| v.as_f64())
                && after >= 0.0
            {
                error.after_ms = Some(after as u64);
            }
            error.message = fill(&error.message, map);
        }
        error.details = Some(Box::new(details));
    }
    Ok(error)
}

/// `template` with each `{name}` replaced by `vars.name` when that is a
/// string, number or boolean; anything else stays as written.
pub fn fill(template: &str, vars: &serde_json::Map<String, serde_json::Value>) -> String {
    let mut out = String::with_capacity(template.len());
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(&rest[..open]);
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            out.push_str(&rest[open..]);
            return out;
        };
        let name = &after[..close];
        match vars.get(name) {
            Some(serde_json::Value::String(s)) => out.push_str(s),
            Some(v @ (serde_json::Value::Number(_) | serde_json::Value::Bool(_))) => {
                out.push_str(&v.to_string())
            }
            _ => {
                out.push('{');
                out.push_str(name);
                out.push('}');
            }
        }
        rest = &after[close + 1..];
    }
    out.push_str(rest);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_error_stays_small_whatever_the_map_order() {
        // clippy's `result_large_err` limit: every `Result<_, H7Error>`
        // carries this size, in a build with serde_json's
        // `preserve_order` too.
        assert!(std::mem::size_of::<H7Error>() <= 128);
        let error = H7Error::new(Code::BadArgument, "x").detail("host", "example.com");
        assert_eq!(
            error.details.as_deref().map(|d| &d["host"]),
            Some(&"example.com".into())
        );
    }

    #[test]
    fn codes_have_the_contract_format() {
        for code in Code::ALL {
            let (prefix, rest) = code.as_str().split_once('/').unwrap_or_default();
            assert_eq!(prefix, "h7");
            assert!(!rest.is_empty());
            assert!(
                rest.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'),
                "{code}"
            );
        }
    }

    #[test]
    fn codes_are_unique() {
        let mut seen = std::collections::BTreeSet::new();
        for code in Code::ALL {
            assert!(seen.insert(code.as_str()), "{code}");
        }
    }

    #[test]
    fn throws_start_with_their_code() {
        let text = bad_argument("key must be a string").to_string();
        assert!(
            text.contains("h7/bad_argument: key must be a string"),
            "{text}"
        );
    }

    #[test]
    fn fill_replaces_known_names_only() {
        let vars = serde_json::json!({"city": "Oslo", "n": 3, "ok": true, "t": {}});
        let vars = vars.as_object().cloned().unwrap_or_default();
        assert_eq!(
            fill("no {city} ({n}, {ok}) {t} {missing} {", &vars),
            "no Oslo (3, true) {t} {missing} {"
        );
    }

    #[test]
    fn an_error_table_prints_its_code_and_message() -> Result<()> {
        let lua = Lua::new();
        let error = H7Error::new(Code::NetTimeout, "the host did not answer in 30 s")
            .retry(Some(1000))
            .detail("host", "api.example.com");
        lua.globals().set("e", error.to_lua(&lua)?)?;
        let (text, code, retry, after, host): (String, String, bool, u64, String) = lua
            .load("return tostring(e), e.code, e.retry, e.after_ms, e.details.host")
            .eval()?;
        assert_eq!(text, "h7/net_timeout: the host did not answer in 30 s");
        assert_eq!(code, "h7/net_timeout");
        assert!(retry);
        assert_eq!(after, 1000);
        assert_eq!(host, "api.example.com");
        Ok(())
    }
}
