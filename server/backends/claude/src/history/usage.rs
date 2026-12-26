//! Tokens Claude Code used, from its stored chats: per day (UTC) and model.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::{Path, PathBuf};

use serde_json::Value;

use crate::history::chats::{jsonl_files, subdirs};
use crate::history::rfc3339_ms;
use crate::history::transcript::parse_line;

/// What one model used on one day.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UsageRow {
    /// `YYYY-MM-DD`, in UTC.
    pub day: String,
    pub model: String,
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_creation_tokens: u64,
    pub cache_read_tokens: u64,
    /// Claude's replies counted.
    pub messages: u64,
}

/// One reply, from however many lines repeat it.
#[derive(Debug, Default)]
struct Reply {
    /// The earliest time a line of it has.
    at: u64,
    model: String,
    input: u64,
    output: u64,
    cache_creation: u64,
    cache_read: u64,
}

/// The tokens of every reply Claude stored since `since_ms` (Unix ms; all
/// with `None`), by day and model, oldest first. Chats and their
/// subagents' transcripts (`<chat>/subagents/*.jsonl`) are read.
///
/// A reply is counted once, however many lines (one per content block)
/// or chats (a resumed or forked chat copies earlier ones) repeat it: by
/// its message id, else its request id, else the line's uuid. Its tokens
/// are the most any of its lines reports (a block written early may
/// report fewer) and its time the earliest. Lines with no time, model or
/// usage, and `<synthetic>` replies, are skipped; a file that cannot be
/// read counts as empty.
pub fn usage(claude_dir: &Path, since_ms: Option<u64>) -> io::Result<Vec<UsageRow>> {
    let mut replies: HashMap<String, Reply> = HashMap::new();
    let mut anonymous: Vec<Reply> = Vec::new();
    for project in subdirs(&claude_dir.join("projects")) {
        let mut files: Vec<PathBuf> = jsonl_files(&project).collect();
        for chat in subdirs(&project).collect::<Vec<_>>() {
            let subagents = chat.join("subagents");
            files.extend(jsonl_files(&subagents).collect::<Vec<_>>());
        }
        for path in files {
            let Ok(file) = File::open(&path) else {
                continue;
            };
            let mut first = true;
            for line in BufReader::new(file).split(b'\n') {
                let Ok(line) = line else {
                    break;
                };
                let line = if first {
                    line.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&line)
                } else {
                    &line[..]
                };
                first = false;
                // Cheap check before parsing: only replies carry usage.
                if !contains(line, b"\"usage\"") {
                    continue;
                }
                let Ok(text) = std::str::from_utf8(line) else {
                    continue;
                };
                if let Some(value) = parse_line(text) {
                    read_reply(&value, &mut replies, &mut anonymous);
                }
            }
        }
    }
    let since = since_ms.unwrap_or(0);
    let mut rows: BTreeMap<(String, String), UsageRow> = BTreeMap::new();
    for reply in replies.into_values().chain(anonymous) {
        if reply.at < since {
            continue;
        }
        let day = day_of(reply.at);
        let row = (rows.entry((day.clone(), reply.model.clone()))).or_insert_with(|| UsageRow {
            day,
            model: reply.model.clone(),
            ..UsageRow::default()
        });
        row.input_tokens = row.input_tokens.saturating_add(reply.input);
        row.output_tokens = row.output_tokens.saturating_add(reply.output);
        row.cache_creation_tokens = row
            .cache_creation_tokens
            .saturating_add(reply.cache_creation);
        row.cache_read_tokens = row.cache_read_tokens.saturating_add(reply.cache_read);
        row.messages += 1;
    }
    Ok(rows.into_values().collect())
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

/// Folds one line into the reply it belongs to.
fn read_reply(value: &Value, replies: &mut HashMap<String, Reply>, anonymous: &mut Vec<Reply>) {
    if value["type"] != "assistant" {
        return;
    }
    let message = &value["message"];
    let (Some(model), Some(usage)) = (message["model"].as_str(), message["usage"].as_object())
    else {
        return;
    };
    if model.is_empty() || model == "<synthetic>" {
        return;
    }
    let Some(at) = value["timestamp"].as_str().and_then(rfc3339_ms) else {
        return;
    };
    let tokens = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let line = Reply {
        at,
        model: model.to_string(),
        input: tokens("input_tokens"),
        output: tokens("output_tokens"),
        cache_creation: tokens("cache_creation_input_tokens"),
        cache_read: tokens("cache_read_input_tokens"),
    };
    let id = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_string);
    let key = (id(&message["id"]).map(|id| format!("message:{id}")))
        .or_else(|| id(&value["requestId"]).map(|id| format!("request:{id}")))
        .or_else(|| id(&value["uuid"]).map(|id| format!("line:{id}")));
    let Some(key) = key else {
        // Nothing says which reply it is: on its own.
        anonymous.push(line);
        return;
    };
    match replies.get_mut(&key) {
        Some(reply) => {
            if line.at < reply.at {
                reply.at = line.at;
            }
            reply.input = reply.input.max(line.input);
            reply.output = reply.output.max(line.output);
            reply.cache_creation = reply.cache_creation.max(line.cache_creation);
            reply.cache_read = reply.cache_read.max(line.cache_read);
        }
        None => {
            replies.insert(key, line);
        }
    }
}

/// `YYYY-MM-DD` (UTC) of Unix time `ms`.
fn day_of(ms: u64) -> String {
    // Days to a civil date (Howard Hinnant's algorithm).
    let days = i64::try_from(ms / 86_400_000).unwrap_or(0);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!("{year:04}-{month:02}-{day:02}")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;

    fn reply(id: &str, request: &str, at: &str, model: &str, input: u64, output: u64) -> String {
        json!({
            "type": "assistant", "timestamp": at, "requestId": request,
            "message": {"id": id, "model": model, "usage": {
                "input_tokens": input, "output_tokens": output,
                "cache_creation_input_tokens": 10, "cache_read_input_tokens": 100
            }}
        })
        .to_string()
    }

    #[test]
    fn days_are_utc_dates() {
        assert_eq!(day_of(0), "1970-01-01");
        assert_eq!(day_of(951_782_400_000), "2000-02-29");
        assert_eq!(day_of(1_797_551_999_999), "2026-12-17");
        assert_eq!(day_of(1_797_552_000_000), "2026-12-18");
    }

    #[test]
    fn a_reply_repeated_across_lines_and_chats_counts_once() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects").join("p");
        fs::create_dir_all(&project).unwrap();
        let day1 = "2026-12-17T10:00:00.000Z";
        let day2 = "2026-12-18T23:59:59.000Z";
        let a = [
            reply("m1", "r1", day1, "opus", 5, 7),
            // The same reply's second content block.
            reply("m1", "r1", day1, "opus", 5, 7),
            reply("m2", "r2", day1, "sonnet", 1, 2),
            reply("m3", "r3", day2, "opus", 3, 4),
            json!({"type": "user", "message": {"content": "hi"}}).to_string(),
            reply("m4", "r4", day2, "<synthetic>", 9, 9),
            "not json".to_string(),
        ]
        .join("\n");
        fs::write(project.join("a.jsonl"), a).unwrap();
        // A resumed chat copies m1.
        let b = [
            reply("m1", "r1", day1, "opus", 5, 7),
            reply("m5", "r5", day2, "opus", 1, 1),
        ]
        .join("\n");
        fs::write(project.join("b.jsonl"), b).unwrap();
        let rows = usage(dir.path(), None).unwrap();
        let summary: Vec<(&str, &str, u64, u64, u64, u64, u64)> = rows
            .iter()
            .map(|r| {
                (
                    r.day.as_str(),
                    r.model.as_str(),
                    r.input_tokens,
                    r.output_tokens,
                    r.cache_creation_tokens,
                    r.cache_read_tokens,
                    r.messages,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("2026-12-17", "opus", 5, 7, 10, 100, 1),
                ("2026-12-17", "sonnet", 1, 2, 10, 100, 1),
                ("2026-12-18", "opus", 4, 5, 20, 200, 2),
            ]
        );
        // Only what came since.
        let since = rfc3339_ms("2026-12-18T00:00:00.000Z").unwrap();
        let rows = usage(dir.path(), Some(since)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].messages, 2);
    }

    #[test]
    fn a_reply_takes_its_largest_count_its_earliest_time_and_subagents_count() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects").join("p");
        let sub = project.join("chat").join("subagents");
        fs::create_dir_all(&sub).unwrap();
        // The thinking block written first reports 1 output token; the
        // text block, a moment later and past midnight, the reply's 337.
        let a = [
            reply("m1", "r1", "2026-12-17T23:59:59.900Z", "opus", 5, 1),
            reply("m1", "r1", "2026-12-18T00:00:00.100Z", "opus", 5, 337),
        ]
        .join("\n");
        fs::write(project.join("chat.jsonl"), format!("\u{feff}{a}\n")).unwrap();
        fs::write(
            sub.join("agent-1.jsonl"),
            reply("m2", "r2", "2026-12-18T10:00:00.000Z", "haiku", 2, 3),
        )
        .unwrap();
        let rows = usage(dir.path(), None).unwrap();
        let summary: Vec<(&str, &str, u64, u64)> = (rows.iter())
            .map(|r| {
                (
                    r.day.as_str(),
                    r.model.as_str(),
                    r.output_tokens,
                    r.messages,
                )
            })
            .collect();
        assert_eq!(
            summary,
            [
                ("2026-12-17", "opus", 337, 1),
                ("2026-12-18", "haiku", 3, 1)
            ]
        );
        // Since midnight the reply is still the 17th's: not counted.
        let since = rfc3339_ms("2026-12-18T00:00:00.000Z").unwrap();
        let rows = usage(dir.path(), Some(since)).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].model, "haiku");
    }

    #[test]
    fn a_reply_with_only_a_request_id_or_none_still_counts() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("projects").join("p");
        fs::create_dir_all(&project).unwrap();
        let at = "2026-12-18T10:00:00.000Z";
        let bare = |request: &str| {
            json!({
                "type": "assistant", "timestamp": at, "requestId": request,
                "message": {"id": "", "model": "opus", "usage": {"output_tokens": 4}}
            })
            .to_string()
        };
        let none = json!({
            "type": "assistant", "timestamp": at,
            "message": {"model": "opus", "usage": {"output_tokens": 1}}
        })
        .to_string();
        let lines = [bare("r1"), bare("r1"), bare("r2"), none].join("\n");
        fs::write(project.join("a.jsonl"), lines).unwrap();
        let rows = usage(dir.path(), None).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!((rows[0].output_tokens, rows[0].messages), (9, 3));
    }

    #[test]
    fn no_projects_folder_is_no_usage() {
        let dir = tempfile::tempdir().unwrap();
        assert!(usage(dir.path(), None).unwrap().is_empty());
    }
}

#[cfg(test)]
mod props {
    use super::*;
    use crate::history::fuzz::{cases, line, value};
    use proptest::prelude::*;

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(cases(32)))]

        #[test]
        fn any_time_has_a_day(ms in any::<u64>()) {
            let day = day_of(ms);
            prop_assert!(day.len() >= 10, "{}", day);
        }

        // `day_of` and `rfc3339_ms` agree: a time's day is its date in UTC.
        #[test]
        fn a_time_falls_on_its_own_date(
            y in 1970i64..=9999,
            mo in 1u32..=12,
            d in 1u32..=28,
            h in 0u32..24,
            mi in 0u32..60,
            s in 0u32..60,
        ) {
            let date = format!("{y:04}-{mo:02}-{d:02}");
            let ms = rfc3339_ms(&format!("{date}T{h:02}:{mi:02}:{s:02}Z")).unwrap();
            prop_assert_eq!(day_of(ms), date);
        }

        #[test]
        fn any_line_folds_into_replies(lines in prop::collection::vec(
            prop_oneof![line(), value()],
            0..8,
        )) {
            let mut replies = HashMap::new();
            let mut anonymous = Vec::new();
            for line in &lines {
                read_reply(line, &mut replies, &mut anonymous);
            }
        }

        // A reply repeated on many lines is counted once, with the most
        // tokens any line reports and the earliest time.
        #[test]
        fn a_repeated_reply_counts_once(
            reports in prop::collection::vec((any::<u64>(), 0u32..60), 1..6),
        ) {
            let mut replies = HashMap::new();
            let mut anonymous = Vec::new();
            for (tokens, second) in &reports {
                let line = serde_json::json!({
                    "type": "assistant",
                    "timestamp": format!("2026-12-17T10:00:{second:02}Z"),
                    "message": {"id": "m1", "model": "x", "usage": {"input_tokens": tokens}},
                });
                read_reply(&line, &mut replies, &mut anonymous);
            }
            prop_assert!(anonymous.is_empty());
            prop_assert_eq!(replies.len(), 1);
            let reply = &replies["message:m1"];
            prop_assert_eq!(reply.input, reports.iter().map(|r| r.0).max().unwrap());
            let first = reports.iter().map(|r| r.1).min().unwrap();
            let want = rfc3339_ms(&format!("2026-12-17T10:00:{first:02}Z")).unwrap();
            prop_assert_eq!(reply.at, want);
        }
    }
}
