//! The code passes of `plugin check` (error codes spec 8.5): what a
//! plugin's source does with error codes, checked against its `[errors]`,
//! H7's registry and its dependencies' manifests.
//!
//! - `h7:Error("lit")` names a code plugin.toml declares
//!   (`h7/check_code_undeclared`), and never another owner's
//!   (`h7/check_code_foreign`);
//! - `h7:Is(err, "lit")` and `err.code == "lit"` name a known code: an
//!   `h7/` code of H7's registry, one of the plugin's own, or one a
//!   declared dependency declares (`h7/check_code_unknown`);
//! - a literal that names a renamed code is a warning that names the new
//!   code (`h7/check_code_renamed`);
//! - a table literal that sets `code` to an `h7/` code or another plugin's
//!   is an error (`h7/check_code_foreign`);
//! - a declared code the source never raises is a warning
//!   (`h7/check_code_unused`);
//! - in `src/health.luau`, an item's `Code = "lit"` names one of the
//!   plugin's declared codes (`h7/check_code_undeclared`) or an `h7/` code
//!   it received (`h7/check_code_unknown`), never another plugin's
//!   (`h7/check_code_foreign`), plugin API v3 16.3.
//!
//! The first check of 8.5, that each `[errors.*]` entry has its keys and
//! passes the rules of 6.7, is the manifest parser's
//! (`h7/manifest_invalid` at the key). H7's codes, renames and retired
//! codes come from `h7_errors`: the tables `errors.json` is written from.
//! A dependency's codes come from its `plugin.toml` beside this plugin's
//! folder, as the registry and a plugin repo lay them out; one that is not
//! there is not judged.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use h7_errors::{Code, codes};

use super::code::pairs;
use super::lex::{Tok, Token, lex};
use crate::manifest::Manifest;
use crate::manifest::parse::{parse_dir, valid_name};
use crate::manifest::problem::{Code as CodeText, ErrorDoc, Problem};

/// What a code literal names.
enum Known {
    Yes,
    /// An old name; the code that took it over.
    Renamed(String),
    /// Nobody declares it, and why.
    Undeclared(String),
    /// A dependency whose manifest is not here: nothing to judge by.
    Unjudged,
}

/// The code passes over every file of a plugin.
pub(crate) struct Passes<'a> {
    m: &'a Manifest,
    out: Vec<Problem>,
    /// Each declared dependency's `[errors]`, by name; `None` when its
    /// plugin.toml is not beside this plugin or does not read.
    deps: BTreeMap<String, Option<BTreeMap<String, ErrorDoc>>>,
    /// The plugin's own codes the source raises, by the name after the
    /// slash.
    raised: BTreeSet<String>,
    /// An `h7:Error` whose code is not a literal: which codes it raises is
    /// not known statically.
    dynamic: bool,
}

/// One file's tokens and its bracket pairs.
struct File<'a> {
    path: &'a str,
    t: Vec<Token>,
    pairs: Vec<usize>,
}

impl File<'_> {
    fn op(&self, i: usize, op: &str) -> bool {
        matches!(self.t.get(i), Some(Token { tok: Tok::Op(o), .. }) if o == op)
    }

    fn name(&self, i: usize) -> Option<&str> {
        match self.t.get(i) {
            Some(Token {
                tok: Tok::Name(n), ..
            }) => Some(n.as_str()),
            _ => None,
        }
    }

    fn string(&self, i: usize) -> Option<&str> {
        match self.t.get(i) {
            Some(Token {
                tok: Tok::Str(s), ..
            }) => Some(s.as_str()),
            _ => None,
        }
    }

    /// The string at `i` when it is a whole value: no `..` joins it to
    /// anything on either side.
    fn whole(&self, i: usize) -> Option<&str> {
        let joined = self.op(i + 1, "..") || (i > 0 && self.op(i - 1, ".."));
        if joined { None } else { self.string(i) }
    }

    fn close(&self, open: usize) -> usize {
        self.pairs.get(open).copied().unwrap_or(self.t.len())
    }

    /// The token index of each top-level argument of the call whose `(`
    /// is at `open`. `f"x"` and `f{...}` give their one argument.
    fn args(&self, open: usize) -> Vec<usize> {
        if self.string(open).is_some() || self.op(open, "{") {
            return vec![open];
        }
        if !self.op(open, "(") {
            return Vec::new();
        }
        let end = self.close(open);
        let mut out = Vec::new();
        let mut k = open + 1;
        if k < end {
            out.push(k);
        }
        while k < end {
            if matches!(&self.t[k].tok, Tok::Op(o) if matches!(o.as_str(), "(" | "{" | "[")) {
                k = self.close(k) + 1;
                continue;
            }
            if self.op(k, ",") && k + 1 < end {
                out.push(k + 1);
            }
            k += 1;
        }
        out
    }

    /// The literal argument at `k` of a call: a string followed by `,` or
    /// the call's end.
    fn arg_literal(&self, k: usize) -> Option<&str> {
        let s = self.string(k)?;
        let ends = self.op(k + 1, ",") || self.op(k + 1, ")") || k + 1 == self.t.len();
        let single = matches!(
            self.t.get(k.wrapping_sub(1)),
            Some(Token {
                tok: Tok::Name(_),
                ..
            })
        );
        (ends || single).then_some(s)
    }

    /// In the table constructor opening at `open`, the token holding the
    /// value of its top-level `code` key, written `code = v` or
    /// `["code"] = v`.
    fn code_value(&self, open: usize) -> Option<usize> {
        self.key_value(open, "code")
    }

    /// In the table constructor opening at `open`, the token holding the
    /// value of its top-level `key`, written `key = v` or `["key"] = v`.
    fn key_value(&self, open: usize, key: &str) -> Option<usize> {
        let end = self.close(open);
        let mut k = open + 1;
        while k < end {
            let starts = self.op(k - 1, "{") || self.op(k - 1, ",") || self.op(k - 1, ";");
            if starts
                && self.op(k, "[")
                && self.string(k + 1) == Some(key)
                && self.op(k + 2, "]")
                && self.op(k + 3, "=")
            {
                return Some(k + 4);
            }
            if matches!(&self.t[k].tok, Tok::Op(o) if matches!(o.as_str(), "(" | "{" | "[")) {
                k = self.close(k) + 1;
                continue;
            }
            if starts && self.name(k) == Some(key) && self.op(k + 1, "=") {
                return Some(k + 2);
            }
            k += 1;
        }
        None
    }
}

/// What `name` of plugin `owner` (whose codes are `errors`) is: declared,
/// an old name one of them replaces, or neither.
fn of_plugin(errors: &BTreeMap<String, ErrorDoc>, owner: &str, name: &str) -> Known {
    if errors.contains_key(name) {
        return Known::Yes;
    }
    let full = format!("{owner}/{name}");
    let took = errors
        .iter()
        .find(|(_, spec)| spec.replaces.iter().any(|r| *r == name || *r == full));
    match took {
        Some((new, _)) => Known::Renamed(format!("{owner}/{new}")),
        None => Known::Undeclared(format!("{owner} declares no code {name}")),
    }
}

/// What the `h7/` code `code` is in H7's registry.
fn of_h7(code: &str) -> Known {
    if h7_errors::global().iter().any(|s| s.code.as_str() == code) {
        return Known::Yes;
    }
    if let Some(r) = h7_errors::renamed(code) {
        return if r.resolves() {
            Known::Renamed(r.new.as_str().to_string())
        } else {
            Known::Undeclared(format!(
                "H7 renamed it to {} and the old name stopped working in {}",
                r.new, r.alias_until
            ))
        };
    }
    if let Some(r) = h7_errors::retired(code) {
        let instead = r
            .replaced_by
            .map(|c| format!("; match {c} instead"))
            .unwrap_or_default();
        return Known::Undeclared(format!("H7 retired it in {}{instead}", r.release));
    }
    Known::Undeclared("H7 declares no such code".into())
}

impl<'a> Passes<'a> {
    /// The passes for the plugin in `dir`, whose manifest is `m`.
    pub(crate) fn new(dir: &Path, m: &'a Manifest) -> Passes<'a> {
        let deps = m
            .dependencies
            .keys()
            .map(|dep| {
                // Only a plugin name becomes a folder: never `..` or a path.
                let errors = valid_name(dep)
                    .then(|| dir.parent().map(|up| up.join(dep)))
                    .flatten()
                    .and_then(|at| parse_dir(&at).ok())
                    .filter(|d| d.name == *dep)
                    .map(|d| d.errors);
                (dep.clone(), errors)
            })
            .collect();
        Passes {
            m,
            out: Vec::new(),
            deps,
            raised: BTreeSet::new(),
            dynamic: false,
        }
    }

    fn at(&mut self, f: &File<'_>, i: usize, code: Code, message: String) {
        let mut p = Problem::core(&self.m.name, code, message);
        if let Some(t) = f.t.get(i) {
            p.at = Some((f.path.to_string(), t.line, t.col));
        }
        self.out.push(p);
    }

    /// What the full code `code` names.
    fn known(&self, code: &str) -> Known {
        let Some((owner, name)) = code.split_once('/') else {
            return Known::Undeclared("a code is <owner>/<name>".into());
        };
        if owner == "h7" {
            return of_h7(code);
        }
        if owner == self.m.name {
            return of_plugin(&self.m.errors, owner, name);
        }
        match self.deps.get(owner) {
            Some(Some(errors)) => of_plugin(errors, owner, name),
            Some(None) => Known::Unjudged,
            None => Known::Undeclared(format!(
                "{owner} is not a dependency in plugin.toml, so its codes are not known here"
            )),
        }
    }

    /// Judges the code literal `code` that `what` names at `i`.
    fn judge(&mut self, f: &File<'_>, i: usize, code: &str, what: &str) {
        match self.known(code) {
            Known::Yes | Known::Unjudged => {}
            Known::Renamed(new) => {
                let message = format!("{what} names {code}, which is now {new}; use {new}");
                self.at(f, i, codes::CHECK_CODE_RENAMED, message);
            }
            Known::Undeclared(why) => {
                let message = format!("{what} names {code}, which nobody declares: {why}");
                self.at(f, i, codes::CHECK_CODE_UNKNOWN, message);
            }
        }
    }

    /// Runs the passes on one source file; `path` names it in problems.
    pub(crate) fn file(&mut self, path: &str, src: &str) {
        let health = path == "src/health.luau";
        let t = lex(src);
        let f = File {
            path,
            pairs: pairs(&t),
            t,
        };
        for i in 0..f.t.len() {
            // `h7:Error(...)` and `h7:Is(...)`.
            if f.name(i) == Some("h7") && f.op(i + 1, ":") {
                match f.name(i + 2) {
                    Some("Error") => self.error(&f, i + 3),
                    Some("Is") => self.is(&f, i + 3),
                    _ => {}
                }
            }
            // `<x>.code == "lit"` and `<x>.code ~= "lit"`.
            if f.op(i, ".")
                && f.name(i + 1) == Some("code")
                && (f.op(i + 2, "==") || f.op(i + 2, "~="))
            {
                self.compared(&f, i + 3);
            }
            // `"lit" == <x>.code`.
            if (f.op(i, "==") || f.op(i, "~="))
                && f.name(i + 1).is_some()
                && f.op(i + 2, ".")
                && f.name(i + 3) == Some("code")
                && i > 0
            {
                self.compared(&f, i - 1);
            }
            // `{ code = "lit" }`: a table literal that names a code.
            if f.op(i, "{")
                && let Some(v) = f.code_value(i)
            {
                self.table(&f, v);
            }
            // `{ Level = ..., Code = "lit" }`: a health item's code.
            if health
                && f.op(i, "{")
                && let Some(v) = f.key_value(i, "Code")
            {
                self.health_code(&f, v);
            }
            // `Notices:Raise(level, "<plugin>/<code>", ...)`: the
            // four-argument form raises the code it names.
            if f.op(i, ":") && f.name(i + 1) == Some("Raise") {
                let args = f.args(i + 2);
                if let Some(code) = args.get(1).and_then(|k| f.arg_literal(*k)) {
                    self.raises_full(code);
                }
            }
        }
    }

    /// Notes `code` as raised when it is one of the plugin's own, written
    /// in full.
    fn raises_full(&mut self, code: &str) {
        if let Some((owner, name)) = code.split_once('/')
            && owner == self.m.name
        {
            self.raised.insert(name.to_string());
        }
    }

    /// `h7:Error(...)` with its arguments at `open`.
    fn error(&mut self, f: &File<'_>, open: usize) {
        let Some(&first) = f.args(open).first() else {
            return;
        };
        let Some(lit) = f.arg_literal(first).map(String::from) else {
            self.dynamic = true;
            return;
        };
        let plugin = self.m.name.clone();
        let name = match lit.split_once('/') {
            None => lit.as_str(),
            Some((owner, name)) if owner == plugin => name,
            Some(_) => {
                let message = format!(
                    "h7:Error({lit:?}) makes another owner's code; h7:Error makes only {plugin}'s own codes"
                );
                self.at(f, first, codes::CHECK_CODE_FOREIGN, message);
                return;
            }
        };
        match of_plugin(&self.m.errors, &plugin, name) {
            Known::Yes => {
                self.raised.insert(name.to_string());
            }
            Known::Renamed(new) => {
                if let Some((_, local)) = new.split_once('/') {
                    self.raised.insert(local.to_string());
                }
                let message = format!("h7:Error({lit:?}) names an old name of {new}; use {new}");
                self.at(f, first, codes::CHECK_CODE_RENAMED, message);
            }
            Known::Undeclared(_) | Known::Unjudged => {
                let message = format!("h7:Error({lit:?}): plugin.toml declares no [errors.{name}]");
                self.at(f, first, codes::CHECK_CODE_UNDECLARED, message);
            }
        }
    }

    /// `h7:Is(err, ...)` with its arguments at `open`: a bare name is the
    /// plugin's own.
    fn is(&mut self, f: &File<'_>, open: usize) {
        let Some(&second) = f.args(open).get(1) else {
            return;
        };
        let Some(lit) = f.arg_literal(second) else {
            return;
        };
        let full = if lit.contains('/') {
            lit.to_string()
        } else {
            format!("{}/{lit}", self.m.name)
        };
        self.judge(f, second, &full, &format!("h7:Is(err, {lit:?})"));
    }

    /// The string at `i` compared with an error's `code`. Only a literal
    /// in the form of a code is judged: a `code` field holds other things
    /// too (a key's code, say).
    fn compared(&mut self, f: &File<'_>, i: usize) {
        let Some(lit) = f.whole(i) else {
            return;
        };
        if CodeText::new(lit).is_none() {
            return;
        }
        let lit = lit.to_string();
        self.judge(f, i, &lit, &format!("a compared code {lit:?}"));
    }

    /// The value of a table literal's `code` key at `v`.
    fn table(&mut self, f: &File<'_>, v: usize) {
        let Some(lit) = f.whole(v) else {
            return;
        };
        if CodeText::new(lit).is_none() {
            return;
        }
        let lit = lit.to_string();
        let plugin = self.m.name.clone();
        if lit
            .split_once('/')
            .is_some_and(|(owner, _)| owner == plugin)
        {
            self.raises_full(&lit);
            return;
        }
        let message = format!(
            "a table sets code = {lit:?}, another owner's code; raise h7:Error with a code of {plugin}'s own, or pass on the error you were given"
        );
        self.at(f, v, codes::CHECK_CODE_FOREIGN, message);
    }

    /// The value of a health item's `Code` key at `v` (plugin API v3
    /// 16.3): a bare name is the plugin's own.
    fn health_code(&mut self, f: &File<'_>, v: usize) {
        let Some(lit) = f.whole(v).map(String::from) else {
            return;
        };
        let plugin = self.m.name.clone();
        let (owner, name) = lit
            .split_once('/')
            .unwrap_or((plugin.as_str(), lit.as_str()));
        if owner == "h7" {
            self.judge(f, v, &lit, &format!("a health item's Code = {lit:?}"));
            return;
        }
        if owner != plugin {
            let message = format!(
                "a health item's Code = {lit:?} names another owner's code; use one of {plugin}'s own codes, or an h7/ code it received"
            );
            self.at(f, v, codes::CHECK_CODE_FOREIGN, message);
            return;
        }
        match of_plugin(&self.m.errors, &plugin, name) {
            Known::Yes => {
                self.raised.insert(name.to_string());
            }
            Known::Renamed(new) => {
                let message =
                    format!("a health item's Code = {lit:?} names an old name of {new}; use {new}");
                self.at(f, v, codes::CHECK_CODE_RENAMED, message);
            }
            Known::Undeclared(_) | Known::Unjudged => {
                let message = format!(
                    "a health item's Code = {lit:?}: plugin.toml declares no [errors.{name}]"
                );
                self.at(f, v, codes::CHECK_CODE_UNDECLARED, message);
            }
        }
    }

    /// The problems found, with a warning for each declared code the
    /// source never raises.
    pub(crate) fn finish(mut self) -> Vec<Problem> {
        if !self.dynamic {
            let unused: Vec<String> = (self.m.errors.keys())
                .filter(|name| !self.raised.contains(*name))
                .cloned()
                .collect();
            for name in unused {
                let message = format!(
                    "[errors.{name}] is declared but the code never raises it with h7:Error"
                );
                self.out.push(
                    Problem::core(&self.m.name, codes::CHECK_CODE_UNUSED, message)
                        .with_key(vec!["errors".into(), name]),
                );
            }
        }
        self.out
    }
}
