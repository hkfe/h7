//! One command line to a [`Line`]. A leading `/` is optional, names match
//! in any case, words are split on whitespace.

use h7_services_api::errors::CommandsError;

/// A built-in command, parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    Help,
    Quit,
    Version,
    /// `/account ...`: the words as typed, since a name can have spaces.
    Account(String),
    /// `/log [lines] [warn|error] [h7/<code>]`.
    Log(crate::log::LogQuery),
    /// `/plugin ...`.
    Plugin(crate::plugin::PluginVerb),
    /// `/explain <code>`.
    Explain(String),
    /// `/model`, `/mode`, `/effort` or `/backend`.
    Catalog(crate::catalog_cmds::CatalogLine),
    /// `/rename`, `/pin`, `/unpin` or `/fork`.
    Thread(crate::thread_cmds::ThreadLine),
}

/// Why a line is not a built-in command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// Nothing but whitespace.
    Empty,
    /// A slash and nothing after it.
    NotACommand,
    /// A name that is not built in (without the slash, as typed).
    // h7-lint: allow(plain-error) holds the typed name, not error text; it maps to h7/command_unknown
    Unknown(String),
    /// A built-in with the wrong words; the usage line to show.
    Usage(&'static str),
}

impl ParseError {
    /// The schema's coded error for it.
    pub fn into_error(self) -> CommandsError {
        match self {
            ParseError::Empty | ParseError::NotACommand => CommandsError::CommandUsage {
                usage: "/<command> [words]; /help lists them".to_string(),
            },
            ParseError::Unknown(name) => CommandsError::CommandUnknown { name },
            ParseError::Usage(usage) => CommandsError::CommandUsage {
                usage: usage.to_string(),
            },
        }
    }
}

/// Parses `line`.
pub fn parse(line: &str) -> Result<Line, ParseError> {
    let line = line.trim();
    if line.is_empty() {
        return Err(ParseError::Empty);
    }
    let line = line.strip_prefix('/').unwrap_or(line);
    let mut words = line.split_whitespace();
    let Some(name) = words.next() else {
        return Err(ParseError::NotACommand);
    };
    let typed = line.trim_start().strip_prefix(name).unwrap_or_default();
    let rest: Vec<&str> = words.collect();
    let bare = |l: Line, usage: &'static str| {
        if rest.is_empty() {
            Ok(l)
        } else {
            Err(ParseError::Usage(usage))
        }
    };
    let lower = name.to_ascii_lowercase();
    if let Some(line) = crate::catalog_cmds::parse_words(&lower, &rest) {
        return line.map(Line::Catalog).map_err(ParseError::Usage);
    }
    if let Some(line) = crate::thread_cmds::parse_words(&lower, typed) {
        return line.map(Line::Thread).map_err(ParseError::Usage);
    }
    match lower.as_str() {
        "help" => bare(Line::Help, "/help"),
        "quit" => bare(Line::Quit, "/quit"),
        "version" => bare(Line::Version, "/version"),
        "account" => Ok(Line::Account(typed.trim().to_string())),
        "log" => crate::log::parse_words(&rest)
            .map(Line::Log)
            .map_err(ParseError::Usage),
        "plugin" | "plugins" => crate::plugin::parse_words(&rest)
            .map(Line::Plugin)
            .map_err(ParseError::Usage),
        "explain" => crate::explain::parse_words(&rest)
            .map(Line::Explain)
            .map_err(ParseError::Usage),
        _ => Err(ParseError::Unknown(name.to_string())),
    }
}
