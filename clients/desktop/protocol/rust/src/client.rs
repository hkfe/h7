//! Who a client is: the declaration a protocol-7 `hello` carries.

use serde::{Deserialize, Serialize};

/// Who a client is: sent once, in a protocol-7 `hello`. It is a label, not
/// an identity: the server grants nothing on it.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientDeclaration {
    pub kind: ClientKind,
    /// The program: `h7-tui`, `h7-stop`, `h7-debug`, `h7-qa`.
    pub name: String,
    /// `0.3.0`, `0.3.0-dev+a1b2c3d`.
    pub version: String,
    #[serde(default)]
    pub platform: Platform,
    /// What the client understands (see `caps`). The server sends nothing
    /// gated by a capability the client did not list.
    #[serde(default)]
    pub caps: Vec<String>,
    /// Random lower-case hex, made once per client process and kept across
    /// its reconnects.
    pub instance: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<u32>,
    /// A label: a QA client's name in its scenario, `dev main@1a2b3c4`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    /// Protocol 8, with `view` in `caps`: what views it draws. (Here, not
    /// in a `caps.view` object as the 0.5.0 design first had it: `caps`
    /// stays a list of names.) An object: not a list, though serde would
    /// read one as the struct's fields.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "view_object"
    )]
    pub view: Option<crate::view::ViewCaps>,
}

/// A declaration's `view`, read only from an object (or `null`).
fn view_object<'de, D>(deserializer: D) -> Result<Option<crate::view::ViewCaps>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use serde_json::{Map, Value};
    match Option::<Map<String, Value>>::deserialize(deserializer)? {
        None => Ok(None),
        Some(fields) => serde_json::from_value(Value::Object(fields))
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

/// What kind of program a client is.
#[cfg_attr(test, derive(ts_rs::TS))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    Tui,
    Web,
    Desktop,
    Mobile,
    Qa,
    Debug,
    Cli,
    /// A kind this build does not know.
    #[serde(other)]
    Other,
}

impl ClientKind {
    /// A window: something a person looks at, which takes the server's
    /// start-up warnings and counts among a thread's windows.
    pub fn is_window(self) -> bool {
        matches!(
            self,
            ClientKind::Tui | ClientKind::Web | ClientKind::Desktop | ClientKind::Mobile
        )
    }

    pub fn as_str(self) -> &'static str {
        match self {
            ClientKind::Tui => "tui",
            ClientKind::Web => "web",
            ClientKind::Desktop => "desktop",
            ClientKind::Mobile => "mobile",
            ClientKind::Qa => "qa",
            ClientKind::Debug => "debug",
            ClientKind::Cli => "cli",
            ClientKind::Other => "other",
        }
    }
}

/// Where a client runs.
#[cfg_attr(test, derive(ts_rs::TS))]
#[cfg_attr(test, ts(optional_fields))]
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Platform {
    /// `windows`, `linux`, `macos`, `browser`.
    #[serde(default)]
    pub os: String,
    /// `x86_64`, `aarch64`, or empty.
    #[serde(default)]
    pub arch: String,
    /// `bun 1.3.4`, `rust`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runtime: Option<String>,
    /// `windows-terminal`, `wezterm`, or `TERM`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
}

/// The longest `name` or `version`, and each other text field.
pub const MAX_TEXT: usize = 64;
/// The most capabilities a client may list.
pub const MAX_CAPS: usize = 64;
/// The longest capability name.
pub const MAX_CAP: usize = 32;

impl ClientDeclaration {
    /// A protocol-6 hello made into a declaration: `h7-tui` is a Tui,
    /// anything else Other; no platform, no capabilities; instance
    /// `v6-<conn>`.
    pub fn legacy(client: &str, version: &str, conn: u64) -> ClientDeclaration {
        let kind = if client == "h7-tui" {
            ClientKind::Tui
        } else {
            ClientKind::Other
        };
        ClientDeclaration {
            kind,
            name: clip(client),
            version: clip(version),
            platform: Platform::default(),
            caps: Vec::new(),
            instance: format!("v6-{conn}"),
            pid: None,
            label: None,
            view: None,
        }
    }

    /// Whether the declaration is within the limits; why not, if it is not.
    pub fn check(&self) -> Result<(), String> {
        let text = |field: &str, value: &str, min: usize| -> Result<(), String> {
            let n = value.chars().count();
            if n < min || n > MAX_TEXT {
                return Err(format!(
                    "declaration.{field}: {min} to {MAX_TEXT} characters"
                ));
            }
            if value.chars().any(char::is_control) {
                return Err(format!("declaration.{field}: no control characters"));
            }
            Ok(())
        };
        text("name", &self.name, 1)?;
        text("version", &self.version, 1)?;
        if let Some(label) = &self.label {
            text("label", label, 0)?;
        }
        text("platform.os", &self.platform.os, 0)?;
        text("platform.arch", &self.platform.arch, 0)?;
        if let Some(runtime) = &self.platform.runtime {
            text("platform.runtime", runtime, 0)?;
        }
        if let Some(terminal) = &self.platform.terminal {
            text("platform.terminal", terminal, 0)?;
        }
        if self.caps.len() > MAX_CAPS {
            return Err(format!("declaration.caps: at most {MAX_CAPS}"));
        }
        for (i, cap) in self.caps.iter().enumerate() {
            let good = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || "._-".contains(c);
            if cap.is_empty() || cap.len() > MAX_CAP || !cap.chars().all(good) {
                // By place, not by value: the value may be long.
                return Err(format!(
                    "declaration.caps[{i}]: not 1 to {MAX_CAP} of a-z 0-9 . _ -"
                ));
            }
        }
        if let Some(view) = &self.view {
            view.check()?;
        }
        let hex = |c: char| c.is_ascii_digit() || ('a'..='f').contains(&c) || c == '-';
        let n = self.instance.len();
        if !(8..=MAX_TEXT).contains(&n) || !self.instance.chars().all(hex) {
            return Err("declaration.instance: 8 to 64 of 0-9 a-f -".into());
        }
        Ok(())
    }

    /// One line for the log, with control characters taken out:
    /// `tui h7-tui 0.3.0 windows/x86_64 bun 1.3.4 inst 7f3a9c1e`.
    pub fn summary(&self) -> String {
        let mut line = format!("{} {} {}", self.kind.as_str(), self.name, self.version);
        let platform = &self.platform;
        if !platform.os.is_empty() || !platform.arch.is_empty() {
            line.push_str(&format!(" {}/{}", platform.os, platform.arch));
        }
        if let Some(runtime) = &platform.runtime {
            line.push_str(&format!(" {runtime}"));
        }
        if let Some(terminal) = &platform.terminal {
            line.push_str(&format!(" ({terminal})"));
        }
        if let Some(label) = &self.label {
            line.push_str(&format!(" [{label}]"));
        }
        let short: String = self.instance.chars().take(8).collect();
        line.push_str(&format!(" inst {short}"));
        line.chars().filter(|c| !c.is_control()).collect()
    }
}

/// `text` cut to [`MAX_TEXT`] characters, without control characters.
fn clip(text: &str) -> String {
    (text.chars())
        .filter(|c| !c.is_control())
        .take(MAX_TEXT)
        .collect()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    fn tui() -> ClientDeclaration {
        ClientDeclaration {
            kind: ClientKind::Tui,
            name: "h7-tui".into(),
            version: "0.3.0".into(),
            platform: Platform {
                os: "windows".into(),
                arch: "x86_64".into(),
                runtime: Some("bun 1.3.4".into()),
                terminal: Some("windows-terminal".into()),
            },
            caps: vec!["ui.list".into(), "errors.v2".into()],
            instance: "7f3a9c1e00112233".into(),
            pid: Some(42),
            label: None,
            view: None,
        }
    }

    #[test]
    fn a_good_declaration_passes_check() {
        tui().check().unwrap();
    }

    #[test]
    fn check_enforces_the_limits() {
        type Spoil = Box<dyn Fn(&mut ClientDeclaration)>;
        let bad: Vec<(&str, Spoil)> = vec![
            ("name", Box::new(|d| d.name = String::new())),
            ("name", Box::new(|d| d.name = "x".repeat(65))),
            ("version", Box::new(|d| d.version = "0.3\n0".into())),
            ("label", Box::new(|d| d.label = Some("y".repeat(65)))),
            ("platform.os", Box::new(|d| d.platform.os = "z".repeat(65))),
            ("caps", Box::new(|d| d.caps = vec!["Upper".into()])),
            ("caps", Box::new(|d| d.caps = vec![String::new()])),
            ("caps", Box::new(|d| d.caps = vec!["c".repeat(33)])),
            ("caps", Box::new(|d| d.caps = vec!["c".into(); 65])),
            ("instance", Box::new(|d| d.instance = "short".into())),
            ("instance", Box::new(|d| d.instance = "XYZXYZXYZ".into())),
        ];
        for (field, spoil) in bad {
            let mut declaration = tui();
            spoil(&mut declaration);
            let why = declaration.check().unwrap_err();
            assert!(why.contains(field), "{field}: {why}");
        }
    }

    #[test]
    fn summary_is_one_line_without_control_characters() {
        assert_eq!(
            tui().summary(),
            "tui h7-tui 0.3.0 windows/x86_64 bun 1.3.4 (windows-terminal) inst 7f3a9c1e"
        );
        let mut forged = tui();
        forged.platform.runtime = Some("bun\nclient 99 hello: forged".into());
        forged.label = Some("a\u{1b}[31mred".into());
        let line = forged.summary();
        assert!(!line.chars().any(char::is_control), "{line:?}");
    }

    #[test]
    fn a_legacy_hello_is_a_tui_or_other_with_nothing_else() {
        let tui = ClientDeclaration::legacy("h7-tui", "0.2.1", 12);
        assert_eq!(tui.kind, ClientKind::Tui);
        assert_eq!(tui.instance, "v6-12");
        assert!(tui.caps.is_empty());
        assert_eq!(
            ClientDeclaration::legacy("test", "0", 1).kind,
            ClientKind::Other
        );
    }

    #[test]
    fn an_unknown_kind_is_other() {
        let kind: ClientKind = serde_json::from_str("\"watch\"").unwrap();
        assert_eq!(kind, ClientKind::Other);
        assert!(ClientKind::Tui.is_window() && !ClientKind::Qa.is_window());
    }
}
