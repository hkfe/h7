//! Declared command arguments: splitting, parsing against `ArgSpec`s, and
//! completion. Shared by the built-in commands and plugin commands.

use std::path::Path;

use h7_protocol::plugin::{ArgKind, ArgSpec};
use serde_json::{Map, Value};

pub struct ArgCx<'a> {
    pub cwd: &'a Path,
    pub sessions: &'a [String],
    /// Values of an `enum` argument whose spec lists none (the built-ins' models and modes).
    pub enum_values: &'a (dyn Fn(&ArgSpec) -> Vec<String> + Sync),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Completion {
    Done(Vec<String>),
    /// A `string` or `rest` argument: only its command's owner can complete it.
    Ask {
        arg: String,
        prefix: String,
    },
}

/// Words with the byte offset at which each starts in `input`.
fn split_words_at(input: &str) -> Vec<(usize, String)> {
    let mut words = Vec::new();
    let mut word = String::new();
    let (mut quoted, mut started) = (false, false);
    let mut start = 0;
    let mut chars = input.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            '\\' if matches!(chars.peek(), Some((_, '"'))) => {
                if !started {
                    start = at;
                }
                word.push('"');
                chars.next();
                started = true;
            }
            '"' => {
                if !started {
                    start = at;
                }
                quoted = !quoted;
                started = true;
            }
            c if c.is_whitespace() && !quoted => {
                if started {
                    words.push((start, std::mem::take(&mut word)));
                    started = false;
                }
            }
            c => {
                if !started {
                    start = at;
                }
                word.push(c);
                started = true;
            }
        }
    }
    if started {
        words.push((start, word));
    }
    words
}

pub fn split_words(input: &str) -> Vec<String> {
    split_words_at(input).into_iter().map(|(_, w)| w).collect()
}

pub fn usage(name: &str, args: &[ArgSpec]) -> String {
    let mut line = format!("usage: /{name}");
    for arg in args {
        let shown = if arg.kind == ArgKind::Rest {
            format!("{}…", arg.name)
        } else {
            arg.name.clone()
        };
        line.push(' ');
        line.push_str(&if arg.optional {
            format!("[{shown}]")
        } else {
            format!("<{shown}>")
        });
    }
    line
}

fn values_of(spec: &ArgSpec, cx: &ArgCx) -> Vec<String> {
    if spec.values.is_empty() {
        (cx.enum_values)(spec)
    } else {
        spec.values.clone()
    }
}

/// Binds `input` to `specs` in order. The error is the usage line and a reason.
pub fn parse_args(
    name: &str,
    specs: &[ArgSpec],
    input: &str,
    cx: &ArgCx,
) -> Result<Map<String, Value>, String> {
    let fail = |reason: String| format!("{} ({reason})", usage(name, specs));
    let words = split_words_at(input);
    let mut out = Map::new();
    let mut next = 0;
    // The first bad value; reported unless there are extra words, which say more.
    let mut bad: Option<String> = None;
    let mut missing: Option<String> = None;
    for spec in specs {
        if spec.kind == ArgKind::Rest {
            let rest = match words.get(next) {
                Some((at, _)) => input[*at..].trim(),
                None => "",
            };
            if rest.is_empty() {
                if !spec.optional {
                    missing.get_or_insert(format!("missing {}", spec.name));
                }
                continue;
            }
            out.insert(spec.name.clone(), Value::String(rest.to_string()));
            next = words.len();
            continue;
        }
        let Some((_, word)) = words.get(next) else {
            if !spec.optional {
                missing.get_or_insert(format!("missing {}", spec.name));
            }
            continue;
        };
        next += 1;
        let value = match spec.kind {
            ArgKind::Enum => {
                let values = values_of(spec, cx);
                if !values.contains(word) {
                    bad.get_or_insert(format!(
                        "{} must be one of: {}",
                        spec.name,
                        values.join(", ")
                    ));
                }
                word.clone()
            }
            ArgKind::Session => {
                if !cx.sessions.contains(word) {
                    bad.get_or_insert(format!("no session {word}"));
                }
                word.clone()
            }
            ArgKind::Path => cx.cwd.join(word).display().to_string(),
            _ => word.clone(),
        };
        out.insert(spec.name.clone(), Value::String(value));
    }
    if let Some((_, extra)) = words.get(next) {
        return Err(fail(format!("unexpected: {extra}")));
    }
    if let Some(reason) = bad.or(missing) {
        return Err(fail(reason));
    }
    Ok(out)
}

fn filtered(mut all: Vec<String>, prefix: &str) -> Completion {
    all.retain(|v| v.starts_with(prefix));
    all.sort();
    Completion::Done(all)
}

fn complete_path(cx: &ArgCx, prefix: &str) -> Vec<String> {
    let split = prefix.rfind('/').map_or(0, |i| i + 1);
    let (dir_part, file_part) = prefix.split_at(split);
    let Ok(entries) = std::fs::read_dir(cx.cwd.join(dir_part)) else {
        return Vec::new();
    };
    let mut found = Vec::new();
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with(file_part) || (name.starts_with('.') && !file_part.starts_with('.')) {
            continue;
        }
        let is_dir = entry.file_type().is_ok_and(|t| t.is_dir())
            || (entry.file_type().is_ok_and(|t| t.is_symlink()) && entry.path().is_dir());
        found.push(format!("{dir_part}{name}{}", if is_dir { "/" } else { "" }));
    }
    found
}

/// Completes the last word of `input` for the argument it falls in.
pub fn complete(specs: &[ArgSpec], input: &str, cx: &ArgCx) -> Completion {
    let words = split_words_at(input);
    let at_space = input.is_empty() || input.ends_with(char::is_whitespace);
    let (index, prefix) = if at_space {
        (words.len(), String::new())
    } else {
        let last = words.len().saturating_sub(1);
        (
            last,
            words.last().map(|(_, w)| w.clone()).unwrap_or_default(),
        )
    };
    let spec = match specs.get(index) {
        Some(spec) => spec,
        None => match specs.last() {
            Some(last) if last.kind == ArgKind::Rest => last,
            _ => return Completion::Done(Vec::new()),
        },
    };
    // Within a `rest` argument the prefix is the last word of the whole input.
    match spec.kind {
        ArgKind::Enum => filtered(values_of(spec, cx), &prefix),
        ArgKind::Session => filtered(cx.sessions.to_vec(), &prefix),
        ArgKind::Path => {
            let mut found = complete_path(cx, &prefix);
            found.sort();
            Completion::Done(found)
        }
        ArgKind::String | ArgKind::Rest => Completion::Ask {
            arg: spec.name.clone(),
            prefix,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn spec(name: &str, kind: ArgKind, optional: bool, values: &[&str]) -> ArgSpec {
        ArgSpec {
            name: name.into(),
            kind,
            description: String::new(),
            values: values.iter().map(|v| v.to_string()).collect(),
            optional,
        }
    }

    fn cx<'a>(cwd: &'a Path, sessions: &'a [String]) -> ArgCx<'a> {
        ArgCx {
            cwd,
            sessions,
            enum_values: &|_| vec![],
        }
    }

    #[test]
    fn words_split_on_spaces_and_quotes() {
        assert_eq!(split_words(r#"a  "b c" d\"e "#), ["a", "b c", "d\"e"]);
        assert_eq!(split_words(""), Vec::<String>::new());
        assert_eq!(split_words(r#""unterminated text"#), ["unterminated text"]);
    }

    #[test]
    fn usage_lines() {
        let args = [
            spec("model", ArgKind::Enum, true, &[]),
            spec("to", ArgKind::Session, false, &[]),
            spec("text", ArgKind::Rest, false, &[]),
        ];
        assert_eq!(usage("x", &args), "usage: /x [model] <to> <text…>");
    }

    #[test]
    fn arguments_bind_in_order() {
        let dir = Path::new("/work");
        let sessions = ["s1".to_string()];
        let args = [
            spec("color", ArgKind::Enum, false, &["red", "blue"]),
            spec("to", ArgKind::Session, false, &[]),
            spec("file", ArgKind::Path, false, &[]),
            spec("note", ArgKind::Rest, true, &[]),
        ];
        let parsed = parse_args(
            "x",
            &args,
            r#"red s1 src/a.rs  keep  "this" text "#,
            &cx(dir, &sessions),
        )
        .unwrap();
        assert_eq!(parsed["color"], "red");
        assert_eq!(parsed["to"], "s1");
        assert_eq!(
            parsed["file"],
            Path::new("/work").join("src/a.rs").display().to_string()
        );
        assert_eq!(parsed["note"], r#"keep  "this" text"#);
        let none = parse_args("x", &args, "blue s1 f", &cx(dir, &sessions)).unwrap();
        assert!(!none.contains_key("note"));
    }

    #[test]
    fn bad_input_gives_the_usage() {
        let sessions = ["s1".to_string()];
        let args = [
            spec("color", ArgKind::Enum, false, &["red"]),
            spec("to", ArgKind::Session, true, &[]),
        ];
        let c = cx(Path::new("/"), &sessions);
        assert_eq!(
            parse_args("x", &args, "", &c).unwrap_err(),
            "usage: /x <color> [to] (missing color)"
        );
        assert_eq!(
            parse_args("x", &args, "green", &c).unwrap_err(),
            "usage: /x <color> [to] (color must be one of: red)"
        );
        assert_eq!(
            parse_args("x", &args, "red s9", &c).unwrap_err(),
            "usage: /x <color> [to] (no session s9)"
        );
        assert_eq!(
            parse_args("x", &args, "red s1 extra", &c).unwrap_err(),
            "usage: /x <color> [to] (unexpected: extra)"
        );
    }

    #[test]
    fn enum_values_may_come_from_the_context() {
        let args = [spec("model", ArgKind::Enum, false, &[])];
        let c = ArgCx {
            cwd: Path::new("/"),
            sessions: &[],
            enum_values: &|_| vec!["opus".into(), "haiku".into()],
        };
        assert_eq!(
            parse_args("model", &args, "opus", &c).unwrap()["model"],
            "opus"
        );
        assert!(parse_args("model", &args, "gpt", &c).is_err());
        assert_eq!(
            complete(&args, "h", &c),
            Completion::Done(vec!["haiku".into()])
        );
    }

    #[test]
    fn completion_by_kind() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("src")).unwrap();
        std::fs::write(dir.path().join("setup.py"), "").unwrap();
        std::fs::write(dir.path().join(".hidden"), "").unwrap();
        let sessions = ["ab12".to_string(), "cd34".to_string()];
        let c = cx(dir.path(), &sessions);
        let args = [
            spec("color", ArgKind::Enum, false, &["red", "rose", "blue"]),
            spec("to", ArgKind::Session, false, &[]),
            spec("file", ArgKind::Path, false, &[]),
            spec("note", ArgKind::Rest, false, &[]),
        ];
        assert_eq!(
            complete(&args, "r", &c),
            Completion::Done(vec!["red".into(), "rose".into()])
        );
        assert_eq!(
            complete(&args, "red ", &c),
            Completion::Done(vec!["ab12".into(), "cd34".into()])
        );
        assert_eq!(
            complete(&args, "red a", &c),
            Completion::Done(vec!["ab12".into()])
        );
        assert_eq!(
            complete(&args, "red ab12 s", &c),
            Completion::Done(vec!["setup.py".into(), "src/".into()])
        );
        assert_eq!(
            complete(&args, "red ab12 .", &c),
            Completion::Done(vec![".hidden".into()])
        );
        assert_eq!(
            complete(&args, "red ab12 src/ wh", &c),
            Completion::Ask {
                arg: "note".into(),
                prefix: "wh".into()
            }
        );
        assert_eq!(
            complete(&args, "red ab12 src/ a b c", &c),
            Completion::Ask {
                arg: "note".into(),
                prefix: "c".into()
            }
        );
        assert_eq!(complete(&[], "x", &c), Completion::Done(vec![]));
    }
}
