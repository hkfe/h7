//! Tokens Claude Code used, from its stored chats: per day (UTC) and model.

use std::collections::{BTreeMap, HashSet};
use std::fs::File;
use std::io::{self, BufRead, BufReader};
use std::path::Path;
use std::time::UNIX_EPOCH;

use serde_json::Value;

use crate::chats::{jsonl_files, subdirs};
use crate::rfc3339_ms;
use crate::transcript::parse_line;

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

/// The tokens of every reply Claude stored since `since_ms` (Unix ms; all
/// with `None`), by day and model, oldest first. A reply is counted once,
/// however many lines (one per content block) or chats (a resumed or
/// forked chat copies earlier ones) repeat it. Lines with no time, no
/// model or no usage, and H7's own `<synthetic>` replies, are skipped.
pub fn usage(claude_dir: &Path, since_ms: Option<u64>) -> io::Result<Vec<UsageRow>> {
    let mut rows: BTreeMap<(String, String), UsageRow> = BTreeMap::new();
    let mut seen: HashSet<String> = HashSet::new();
    let since = since_ms.unwrap_or(0);
    for project in subdirs(&claude_dir.join("projects")) {
        for path in jsonl_files(&project) {
            // A file last written before `since` has nothing newer.
            let modified = (path.metadata().and_then(|m| m.modified()).ok())
                .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                .map_or(u64::MAX, |d| {
                    u64::try_from(d.as_millis()).unwrap_or(u64::MAX)
                });
            if modified < since {
                continue;
            }
            let Ok(file) = File::open(&path) else {
                continue;
            };
            for line in BufReader::new(file).split(b'\n') {
                let Ok(line) = line else {
                    break;
                };
                // Cheap check before parsing: only replies carry usage.
                if !contains(&line, b"\"usage\"") {
                    continue;
                }
                let Ok(text) = std::str::from_utf8(&line) else {
                    continue;
                };
                let Some(value) = parse_line(text) else {
                    continue;
                };
                count(&value, since, &mut seen, &mut rows);
            }
        }
    }
    Ok(rows.into_values().collect())
}

fn contains(haystack: &[u8], needle: &[u8]) -> bool {
    haystack.windows(needle.len()).any(|w| w == needle)
}

fn count(
    value: &Value,
    since: u64,
    seen: &mut HashSet<String>,
    rows: &mut BTreeMap<(String, String), UsageRow>,
) {
    if value["type"] != "assistant" {
        return;
    }
    let message = &value["message"];
    let (Some(model), Some(usage)) = (message["model"].as_str(), message["usage"].as_object())
    else {
        return;
    };
    if model == "<synthetic>" {
        return;
    }
    let Some(at) = value["timestamp"].as_str().and_then(rfc3339_ms) else {
        return;
    };
    if at < since {
        return;
    }
    // The reply's id, with the request's when given: the same reply
    // written again counts once.
    let id = match (message["id"].as_str(), value["requestId"].as_str()) {
        (Some(id), Some(request)) => format!("{id}:{request}"),
        (Some(id), None) => id.to_string(),
        // No id: each line on its own.
        (None, _) => match value["uuid"].as_str() {
            Some(uuid) => format!("uuid:{uuid}"),
            None => String::new(),
        },
    };
    if !id.is_empty() && !seen.insert(id) {
        return;
    }
    let tokens = |key: &str| usage.get(key).and_then(Value::as_u64).unwrap_or(0);
    let day = day_of(at);
    let row = (rows.entry((day.clone(), model.to_string()))).or_insert_with(|| UsageRow {
        day,
        model: model.to_string(),
        ..UsageRow::default()
    });
    row.input_tokens += tokens("input_tokens");
    row.output_tokens += tokens("output_tokens");
    row.cache_creation_tokens += tokens("cache_creation_input_tokens");
    row.cache_read_tokens += tokens("cache_read_input_tokens");
    row.messages += 1;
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
    fn no_projects_folder_is_no_usage() {
        let dir = tempfile::tempdir().unwrap();
        assert!(usage(dir.path(), None).unwrap().is_empty());
    }
}
