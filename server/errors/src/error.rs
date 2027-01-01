//! The one H7 error type and the trait typed errors implement.

use std::error::Error as StdError;
use std::fmt;

use crate::render::render_parts;
use crate::{Class, Code, PluginCode, Retry, Show, codes};

type Source = Box<dyn StdError + Send + Sync + 'static>;

/// One H7 error: what happened, its code, why, and what to do next
/// (spec 10.2). Its code is an `h7/` [`Code`], or a plugin's own
/// [`PluginCode`] (plugin API v3 spec 7.3).
#[derive(Debug)]
pub struct H7Error {
    /// Set when a plugin raised its own code; `code` is then
    /// `h7/plugin_error`.
    plugin: Option<Box<Raised>>,
    code: Code,
    message: String,
    next: Option<String>,
    source: Option<Source>,
    /// The raise site's values by field name (error codes spec 7.3): they
    /// fill the code's `fix` and its once key.
    fields: Vec<(String, String)>,
}

/// A plugin's own code and the keys its manifest gives it.
#[derive(Debug)]
struct Raised {
    code: PluginCode,
    keys: PluginKeys,
}

/// The keys a plugin's manifest gives one of its codes (plugin API v3
/// spec 7.4): how to treat it, and what may be shown of it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PluginKeys {
    pub class: Class,
    pub retry: Retry,
    /// Whether the message may be shown, or only the title.
    pub show: Show,
    /// A short, fixed line, always safe to show.
    pub title: String,
}

/// A cause known only as text (a Luau traceback line, a CLI's stderr).
#[derive(Debug)]
struct CauseText(String);

impl fmt::Display for CauseText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl StdError for CauseText {}

impl H7Error {
    pub fn new(code: Code, message: impl Into<String>) -> H7Error {
        H7Error {
            plugin: None,
            code,
            message: message.into(),
            next: None,
            source: None,
            fields: Vec::new(),
        }
    }

    /// Adds one field value; a second value for the same name replaces
    /// the first.
    pub fn with_field(mut self, name: impl Into<String>, value: impl Into<String>) -> H7Error {
        let (name, value) = (name.into(), value.into());
        match self.fields.iter_mut().find(|(k, _)| *k == name) {
            Some(slot) => slot.1 = value,
            None => self.fields.push((name, value)),
        }
        self
    }

    /// The field values, in the order they were added.
    pub fn fields(&self) -> &[(String, String)] {
        &self.fields
    }

    /// An error a plugin raised with its own code, with the keys its
    /// manifest declares for the code (plugin API v3 spec 7.4).
    pub fn plugin(code: PluginCode, keys: PluginKeys, message: impl Into<String>) -> H7Error {
        let mut out = H7Error::new(codes::PLUGIN_ERROR, message);
        out.plugin = Some(Box::new(Raised { code, keys }));
        out
    }

    /// Sets the cause line from text. Replaces any source.
    pub fn with_cause(mut self, cause: impl Into<String>) -> H7Error {
        self.source = Some(Box::new(CauseText(cause.into())));
        self
    }

    /// Sets the cause to a typed error; the cause line is its chain.
    pub fn with_source(mut self, source: impl StdError + Send + Sync + 'static) -> H7Error {
        self.source = Some(Box::new(source));
        self
    }

    pub fn with_next(mut self, next: impl Into<String>) -> H7Error {
        self.next = Some(next.into());
        self
    }

    /// The `h7/` code. For a plugin's own code it is `h7/plugin_error`,
    /// whose registry keys (a crashed plugin) are not the plugin's: code
    /// that words or classes an error must check [`H7Error::plugin_keys`]
    /// first, and show [`H7Error::code_text`].
    pub fn code(&self) -> Code {
        self.code
    }

    /// The code as text: the plugin's own code when it has one.
    pub fn code_text(&self) -> &str {
        match &self.plugin {
            Some(p) => p.code.as_str(),
            None => self.code.as_str(),
        }
    }

    /// The plugin's own code, when a plugin raised one.
    pub fn plugin_code(&self) -> Option<&PluginCode> {
        self.plugin.as_ref().map(|p| &p.code)
    }

    /// The keys a plugin's manifest gives its own code. None for an `h7/`
    /// code, whose keys are in the registry.
    pub fn plugin_keys(&self) -> Option<&PluginKeys> {
        self.plugin.as_ref().map(|p| &p.keys)
    }

    pub fn message(&self) -> &str {
        &self.message
    }

    pub fn next_step(&self) -> Option<&str> {
        self.next.as_deref()
    }

    /// The cause line: the source and its own sources, joined with ": ".
    pub fn cause_text(&self) -> Option<String> {
        // The explicit cast drops `Send + Sync` for `chain`; without it
        // clippy::redundant_closure may suggest `map(chain)`, which does
        // not compile.
        self.source
            .as_deref()
            .map(|s| chain(s as &(dyn StdError + 'static)))
    }

    /// The full rendered form (spec 10.2).
    pub fn render(&self) -> String {
        render_parts(
            &self.to_string(),
            self.cause_text().as_deref(),
            self.next_step(),
        )
    }
}

/// `first`, then each of its sources, joined with ": ".
pub(crate) fn chain(first: &dyn StdError) -> String {
    let mut out = first.to_string();
    let mut next = first.source();
    while let Some(e) = next {
        out.push_str(": ");
        out.push_str(&e.to_string());
        next = e.source();
    }
    out
}

impl fmt::Display for H7Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.message, self.code_text())
    }
}

impl StdError for H7Error {
    fn source(&self) -> Option<&(dyn StdError + 'static)> {
        self.source
            .as_deref()
            .map(|s| s as &(dyn StdError + 'static))
    }
}

impl miette::Diagnostic for H7Error {
    fn code<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
        Some(Box::new(self.code_text()))
    }

    fn help<'a>(&'a self) -> Option<Box<dyn fmt::Display + 'a>> {
        self.next
            .as_deref()
            .map(|n| Box::new(n) as Box<dyn fmt::Display + 'a>)
    }
}

/// A typed error (usually a `thiserror` enum) with an H7 code. Core crates
/// return these; `?` turns one into an [`H7Error`] with the same code,
/// message (its `Display`), cause (its source chain) and next step.
///
/// Keep `Display` free of the source's text (no `{0}` of a `#[source]`
/// field): the cause line already shows it. The source is kept as text,
/// so the converted error's `source()` cannot be downcast; match on the
/// typed error before `?` when its kind matters.
pub trait Coded: StdError + Send + Sync + 'static {
    fn code(&self) -> Code;

    fn next_step(&self) -> Option<String> {
        None
    }
}

impl<E: Coded> From<E> for H7Error {
    fn from(e: E) -> H7Error {
        let mut out = H7Error::new(Coded::code(&e), e.to_string());
        out.next = Coded::next_step(&e);
        if let Some(source) = e.source() {
            out = out.with_cause(chain(source));
        }
        out
    }
}
