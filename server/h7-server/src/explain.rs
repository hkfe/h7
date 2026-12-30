//! `h7-server explain` (`h7 explain`): what an error code means and what to
//! do about it, from this binary's registry and the installed plugins'
//! manifests, with no server running (error codes spec 12).
//!
//! ```text
//! h7-server explain <code> [--json] [--home <dir>]
//! h7-server explain --list [<owner>|<area>] [--json] [--home <dir>]
//! ```
//!
//! A bare name is an `h7/` code. An old name says what it was renamed to,
//! then explains the new code; a retired name says when it went and what
//! replaced it. A plugin's code (`git/no_repo`) is read from that plugin's
//! `plugin.toml` under the home. A code nobody knows is
//! `h7/problems_unknown_code`, with up to three near names.

use std::path::{Path, PathBuf};

use h7_errors::{ErrorSpec, Fixer, H7Error, Retired, Retry, codes};
use h7_plugins_host::manifest::{self, ErrorDoc, Level};
use h7_plugins_host::packages::lockfile;
use serde::Serialize;

use crate::error::ServerError;

/// H7's own owner: its codes are `h7/<name>`.
const H7: &str = "h7";

/// The explain usage lines; `--help` prints them after `args::USAGE`.
pub const USAGE: &str = "\
  h7-server explain <code> [--json] [--home <dir>]
                                         what an error code means and what to do about it
                                         (a bare name is an h7/ code)
  h7-server explain --list [<owner>|<area>] [--json] [--home <dir>]
                                         every code, or one plugin's or area's, with its class and title";

/// One `explain` command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExplainCommand {
    /// One code.
    Code {
        code: String,
        json: bool,
        home: Option<PathBuf>,
    },
    /// Every code, or those of one owner or area.
    List {
        filter: Option<String>,
        json: bool,
        home: Option<PathBuf>,
    },
}

fn usage(why: impl Into<String>) -> ServerError {
    ServerError::Usage(format!("{}\nusage:\n{USAGE}", why.into()))
}

/// Parses the words after `explain`.
pub fn parse(words: &[String]) -> Result<ExplainCommand, ServerError> {
    let (mut list, mut json, mut home, mut word) = (false, false, None, None);
    let mut it = words.iter();
    while let Some(w) = it.next() {
        match w.as_str() {
            "--list" => list = true,
            "--json" => json = true,
            "--home" => match it.next() {
                Some(dir) => home = Some(PathBuf::from(dir)),
                None => return Err(usage("--home takes a folder")),
            },
            flag if flag.starts_with('-') => {
                return Err(usage(format!("explain: unknown flag {flag}")));
            }
            w if word.is_none() => word = Some(w.to_string()),
            extra => return Err(usage(format!("unexpected argument {extra}"))),
        }
    }
    if list {
        return Ok(ExplainCommand::List {
            filter: word,
            json,
            home,
        });
    }
    let code = word.ok_or_else(|| usage("explain takes a code, or --list"))?;
    Ok(ExplainCommand::Code { code, json, home })
}

/// Everything known about one code: the `CodeInfo` of error codes spec
/// 9.1. A retired code has no class keys.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct CodeInfo {
    pub code: String,
    pub area: String,
    pub title: String,
    pub message: String,
    pub next: String,
    pub fix: String,
    pub doc: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub class: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub severity: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fixer: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub retry: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub show: Option<String>,
    pub fields: Vec<String>,
    pub since: String,
    pub deprecated: Option<String>,
    pub replaces: Vec<String>,
    /// The new code, when the code asked for is an old name.
    pub renamed_to: Option<String>,
    pub link: Option<String>,
    pub caller_fault: bool,
    /// The release that removed it, when the code asked for is retired.
    pub retired: Option<String>,
}

/// One answer: the code asked for and what is known about it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Explained {
    /// As asked, with `h7/` added to a bare name.
    pub asked: String,
    pub info: CodeInfo,
}

/// What H7 knows about `code`: H7's own, renamed or retired names first,
/// then a plugin installed under `home`.
pub fn explain(code: &str, home: &Path) -> Result<Explained, H7Error> {
    let asked = if code.contains('/') {
        code.to_string()
    } else {
        format!("{H7}/{code}")
    };
    let registry = h7_errors::global();
    if let Some(spec) = registry.iter().find(|s| s.code.as_str() == asked) {
        let info = core_info(spec);
        return Ok(Explained { asked, info });
    }
    if let Some(r) = h7_errors::renamed(&asked)
        && let Some(spec) = registry.iter().find(|s| s.code == r.new)
    {
        let mut info = core_info(spec);
        info.renamed_to = Some(r.new.to_string());
        return Ok(Explained { asked, info });
    }
    if let Some(r) = h7_errors::retired(&asked) {
        let info = retired_info(r);
        return Ok(Explained { asked, info });
    }
    if let Some((owner, name)) = asked.split_once('/')
        && owner != H7
        && let Some(info) = installed(home, owner)
            .into_iter()
            .find(|i| i.code == format!("{owner}/{name}"))
    {
        return Ok(Explained { asked, info });
    }
    Err(unknown(&asked, home))
}

/// The codes of `filter`: `h7` for all of H7's, an area of H7's codes, or
/// an installed plugin's name (an area and a plugin may share a name: both
/// are listed). None lists H7's codes and every installed plugin's.
pub fn list(filter: Option<&str>, home: &Path) -> Result<Vec<CodeInfo>, ServerError> {
    let core = h7_errors::global().iter();
    let mut out: Vec<CodeInfo> = match filter {
        None | Some(H7) => core.map(core_info).collect(),
        Some(area) => core.filter(|s| s.area == area).map(core_info).collect(),
    };
    match filter {
        None => {
            for name in installed_names(home) {
                out.extend(installed(home, &name));
            }
        }
        Some(H7) => {}
        Some(owner) => out.extend(installed(home, owner)),
    }
    if out.is_empty()
        && let Some(f) = filter
    {
        return Err(usage(format!(
            "{f} is neither an area of H7's codes nor an installed plugin"
        )));
    }
    Ok(out)
}

/// Runs one `explain` command.
pub fn run(cmd: ExplainCommand) -> Result<(), ServerError> {
    match cmd {
        ExplainCommand::Code { code, json, home } => {
            let home = crate::boot::resolve_home(home.as_deref());
            let found = explain(&code, &home)?;
            if json {
                println!("{}", to_json(&found.info));
            } else {
                println!("{}", render(&found));
            }
        }
        ExplainCommand::List { filter, json, home } => {
            let home = crate::boot::resolve_home(home.as_deref());
            let infos = list(filter.as_deref(), &home)?;
            if json {
                println!("{}", to_json(&infos));
            } else {
                println!("{}", render_list(&infos));
            }
        }
    }
    Ok(())
}

fn to_json(value: &impl Serialize) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// An `h7/` code's info from its spec.
fn core_info(spec: &ErrorSpec) -> CodeInfo {
    let text = |t: &str| -> String { t.to_string() };
    let words = |ws: &[&str]| -> Vec<String> { ws.iter().map(|w| w.to_string()).collect() };
    CodeInfo {
        code: spec.code.to_string(),
        area: text(spec.area),
        title: text(spec.title),
        message: text(spec.message),
        next: text(spec.next),
        fix: text(spec.fix),
        doc: text(spec.doc),
        class: Some(text(spec.class.as_str())),
        severity: Some(text(spec.severity.as_str())),
        fixer: Some(text(spec.fixer.as_str())),
        retry: Some(text(spec.retry.as_str())),
        show: Some(text(spec.show.as_str())),
        fields: words(spec.fields),
        since: text(spec.since),
        deprecated: spec.deprecated.map(text),
        replaces: words(spec.replaces),
        renamed_to: None,
        link: spec.link.map(|l| text(l.as_str())),
        caller_fault: spec.caller_fault,
        retired: None,
    }
}

/// A retired code: when it went, what replaced it, and its one line.
fn retired_info(r: &Retired) -> CodeInfo {
    CodeInfo {
        code: r.code.to_string(),
        area: String::new(),
        title: String::new(),
        message: String::new(),
        next: r
            .replaced_by
            .map(|c| format!("use {c}"))
            .unwrap_or_default(),
        fix: String::new(),
        doc: r.doc.to_string(),
        class: None,
        severity: None,
        fixer: None,
        retry: None,
        show: None,
        fields: Vec::new(),
        since: String::new(),
        deprecated: None,
        replaces: Vec::new(),
        renamed_to: None,
        link: None,
        caller_fault: false,
        retired: Some(r.release.to_string()),
    }
}

/// The names of the plugin folders under `home`, sorted. The installer's
/// dot folders are not plugins.
fn installed_names(home: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(lockfile::plugins_dir(home))
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| manifest::valid_name(name))
        .collect();
    names.sort();
    names
}

/// The codes the installed plugin `owner` declares; none when it is not
/// installed or its manifest does not parse.
fn installed(home: &Path, owner: &str) -> Vec<CodeInfo> {
    // Only a plugin name becomes a folder: never `..` or a path.
    if !manifest::valid_name(owner) {
        return Vec::new();
    }
    let dir = lockfile::plugins_dir(home).join(owner);
    let Ok(m) = manifest::parse_dir(&dir) else {
        return Vec::new();
    };
    (m.errors.iter())
        .map(|(name, doc)| plugin_info(&m.name, name, doc))
        .collect()
}

/// A plugin code's info. Until manifests declare the class keys, a code
/// reads as `h7-server plugin migrate` would write it (error codes spec
/// 8.1): class `plugin`, its author fixes it, `help` is both next and fix,
/// and the title is the message's first sentence.
fn plugin_info(plugin: &str, name: &str, doc: &ErrorDoc) -> CodeInfo {
    let severity = match doc.level {
        Level::Info => "info",
        Level::Warn => "warn",
        Level::Error => "error",
    };
    CodeInfo {
        code: format!("{plugin}/{name}"),
        area: plugin.to_string(),
        title: first_sentence(&doc.message),
        message: doc.message.clone(),
        next: doc.help.clone(),
        fix: doc.help.clone(),
        doc: String::new(),
        class: Some(h7_errors::Class::Plugin.as_str().to_string()),
        severity: Some(severity.to_string()),
        fixer: Some(Fixer::Author.as_str().to_string()),
        retry: Some(Retry::No.as_str().to_string()),
        show: Some(h7_errors::Show::Message.as_str().to_string()),
        fields: holes(&doc.message),
        since: String::new(),
        deprecated: None,
        replaces: Vec::new(),
        renamed_to: None,
        link: None,
        caller_fault: false,
        retired: None,
    }
}

/// The text up to its first full stop, without it.
fn first_sentence(text: &str) -> String {
    let end = text.find(". ").unwrap_or(text.len());
    text[..end].trim_end_matches('.').to_string()
}

/// The `{name}` holes of a template, each once, in order.
fn holes(template: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else { break };
        let name = &after[..close];
        if !name.is_empty() && !out.iter().any(|h| h == name) {
            out.push(name.to_string());
        }
        rest = &after[close + 1..];
    }
    out
}

/// `h7/problems_unknown_code` for `asked`, naming up to three near codes.
fn unknown(asked: &str, home: &Path) -> H7Error {
    let spec = h7_errors::global().get(codes::PROBLEMS_UNKNOWN_CODE);
    let step = spec.map(|s| s.next).unwrap_or_default();
    let near = nearest(asked, home);
    let next = match near.as_slice() {
        [] => step.to_string(),
        [one] => format!("did you mean {one}? {step}"),
        [first @ .., last] => format!("did you mean {} or {last}? {step}", first.join(", ")),
    };
    H7Error::new(
        codes::PROBLEMS_UNKNOWN_CODE,
        format!("{asked} is not a code H7 or an installed plugin knows"),
    )
    .with_next(next.trim_end())
}

/// Up to three known names nearest `asked` by edit distance, nearest
/// first. A name further off than a quarter of its length (and more than
/// two edits) is not offered.
pub fn nearest(asked: &str, home: &Path) -> Vec<String> {
    let mut known: Vec<String> = (h7_errors::global().iter())
        .map(|s| s.code.to_string())
        .chain(h7_errors::RENAMED.iter().map(|r| r.old.to_string()))
        .chain(h7_errors::RETIRED.iter().map(|r| r.code.to_string()))
        .collect();
    if let Some((owner, _)) = asked.split_once('/')
        && owner != H7
    {
        known.extend(installed(home, owner).into_iter().map(|i| i.code));
    }
    let most = (asked.chars().count() / 4).max(2);
    let mut near: Vec<(usize, String)> = known
        .into_iter()
        .map(|k| (distance(asked, &k), k))
        .filter(|(d, _)| *d <= most)
        .collect();
    near.sort();
    near.dedup_by(|a, b| a.1 == b.1);
    near.into_iter().take(3).map(|(_, k)| k).collect()
}

/// The Levenshtein distance between two texts, by character.
fn distance(a: &str, b: &str) -> usize {
    let b: Vec<char> = b.chars().collect();
    let mut row: Vec<usize> = (0..=b.len()).collect();
    for (i, ca) in a.chars().enumerate() {
        let mut diagonal = row[0];
        row[0] = i + 1;
        for (j, cb) in b.iter().enumerate() {
            let above = row[j + 1];
            row[j + 1] = if ca == *cb {
                diagonal
            } else {
                1 + diagonal.min(above).min(row[j])
            };
            diagonal = above;
        }
    }
    row[b.len()]
}

/// Where a part's text starts: two spaces, the label, then padding.
const LABEL: usize = 10;
/// The widest line, so the output reads in an 80-column terminal.
const WIDTH: usize = 80;

/// The text form (error codes spec 12):
///
/// ```text
/// h7/limited was renamed to h7/backend_limited in 0.6.0.
///
/// h7/backend_limited: The backend's plan limit is hit
///   class:  limit · error · you can fix it · try again later
///   next:   wait until the limit resets, then try again
///   doc:    The backend's last usage report said its plan limit is hit,
///           so a helper call was refused before any CLI ran.
///   since:  0.6.0
/// ```
pub fn render(found: &Explained) -> String {
    let info = &found.info;
    if let Some(release) = &info.retired {
        let mut out = format!("{} was retired in {release}.", info.code);
        part(&mut out, "next", &info.next);
        part(&mut out, "doc", &info.doc);
        return out;
    }
    let mut out = String::new();
    if let Some(new) = &info.renamed_to {
        let since = h7_errors::renamed(&found.asked).map_or(info.since.as_str(), |r| r.since);
        out.push_str(&format!(
            "{} was renamed to {new} in {since}.\n\n",
            found.asked
        ));
    }
    out.push_str(&format!("{}: {}", info.code, info.title));
    part(&mut out, "class", &badges(info));
    part(&mut out, "text", &info.message);
    part(&mut out, "next", &info.next);
    if info.fix != info.next {
        part(&mut out, "fix", &info.fix);
    }
    if info.doc != info.title {
        part(&mut out, "doc", &info.doc);
    }
    part(&mut out, "fields", &info.fields.join(", "));
    part(&mut out, "was", &info.replaces.join(", "));
    let since = match &info.deprecated {
        Some(gone) if info.since.is_empty() => format!("removed in {gone}"),
        Some(gone) => format!("{}; removed in {gone}", info.since),
        None => info.since.clone(),
    };
    part(&mut out, "since", &since);
    out
}

/// One line per code: the code, its class and its title.
pub fn render_list(infos: &[CodeInfo]) -> String {
    let width = infos.iter().map(|i| i.code.len()).max().unwrap_or(0);
    (infos.iter())
        .map(|i| {
            let class = i.class.as_deref().unwrap_or_default();
            format!("{:width$}  {class:9}  {}", i.code, i.title)
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// The class line: class, severity, who fixes it, and whether to retry.
fn badges(info: &CodeInfo) -> String {
    let fixer = match info.fixer.as_deref().and_then(Fixer::parse) {
        Some(Fixer::Person) => "you can fix it",
        Some(Fixer::Author) => "its plugin's author fixes it",
        Some(Fixer::H7) => "a bug in H7: h7 bug reports it",
        Some(Fixer::Nobody) | None => "it heals itself",
    };
    let retry = match info.retry.as_deref().and_then(Retry::parse) {
        Some(Retry::Yes) => "try again later",
        Some(Retry::Auto) => "H7 retries it",
        Some(Retry::No) | None => "trying again fails the same way",
    };
    let class = info.class.as_deref().unwrap_or_default();
    let severity = info.severity.as_deref().unwrap_or_default();
    format!("{class} · {severity} · {fixer} · {retry}")
}

/// Adds `  label:  text` to `out`, the text wrapped under itself. Blank
/// text adds nothing, and no line ends in whitespace.
fn part(out: &mut String, label: &str, text: &str) {
    if text.trim().is_empty() {
        return;
    }
    let head = format!("  {label}:");
    let mut first = true;
    for line in wrap(text, WIDTH - LABEL) {
        out.push('\n');
        if first {
            out.push_str(format!("{head:LABEL$}{line}").trim_end());
            first = false;
        } else {
            out.push_str(format!("{:LABEL$}{line}", "").trim_end());
        }
    }
}

/// `text` in lines of at most `width` characters, broken between words;
/// a longer word has a line of its own. Its own line breaks are kept.
fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.lines() {
        let mut line = String::new();
        for word in para.split_whitespace() {
            let fits = line.chars().count() + 1 + word.chars().count() <= width;
            if !line.is_empty() && !fits {
                lines.push(std::mem::take(&mut line));
            }
            if !line.is_empty() {
                line.push(' ');
            }
            line.push_str(word);
        }
        lines.push(line);
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn distance_counts_edits() {
        assert_eq!(distance("kitten", "sitting"), 3);
        assert_eq!(distance("", "abc"), 3);
        assert_eq!(distance("same", "same"), 0);
    }

    #[test]
    fn holes_are_named_once_in_order() {
        assert_eq!(holes("{a} and {b} then {a}"), vec!["a", "b"]);
        assert_eq!(holes("no holes"), Vec::<String>::new());
    }

    #[test]
    fn wrap_breaks_between_words() {
        assert_eq!(wrap("aa bb cc", 5), vec!["aa bb", "cc"]);
        assert_eq!(wrap("one\ntwo", 80), vec!["one", "two"]);
    }

    #[test]
    fn a_blank_line_in_a_text_has_no_trailing_spaces() {
        assert_eq!(wrap("a\n\nb", 80), vec!["a", "", "b"]);
        let mut out = String::new();
        part(&mut out, "help", "a\n\nb");
        assert_eq!(out.lines().count(), 4, "{out:?}");
        assert!(out.lines().all(|l| l == l.trim_end()), "{out:?}");
        assert!(out.lines().nth(2) == Some(""), "{out:?}");
    }

    #[test]
    fn the_title_is_the_first_sentence() {
        assert_eq!(first_sentence("No repo here. Open one."), "No repo here");
        assert_eq!(first_sentence("Just this."), "Just this");
    }
}
