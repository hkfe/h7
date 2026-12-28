//! Differential tests: the 0.6 Claude parser (`h7_backend_claude::Parser`,
//! Plan 6A Task 10) against the 0.5 one it was ported from
//! (`h7_claude::Parser`), on every recorded stream and on mutations of it.
//!
//! Both get the same lines with the same clock and context; after each
//! line their events (in the canonical form of `diff_05/canon.rs`) and
//! their replies must be equal, except for the differences Plan 6A asks
//! for, listed with citations in `canon::KNOWN_DIVERGENCES`. The 0.6
//! parser is also run as a `StreamParser` (`Lines<Parser>`), in one piece
//! and cut anywhere, against a reference framing that feeds 0.5. Neither
//! parser may panic.
//!
//! Every test here is heavy and runs nightly only (`#[ignore = "nightly"]`);
//! the proptest cases follow `PROPTEST_CASES` (default 32, nightly 20000).
//!
//! `h7-claude` and `h7-backend` are dev-dependencies only: this file goes
//! when the 0.5 crates do.

#![allow(clippy::unwrap_used, clippy::expect_used)]

#[path = "../diff_05/canon.rs"]
mod canon;
#[path = "../diff_05/fixtures.rs"]
mod fixtures;
#[path = "../diff_05/mutate.rs"]
mod mutate;
#[path = "../diff_05/pair.rs"]
mod pair;
#[path = "../diff_05/synthetic.rs"]
mod synthetic;

use std::collections::BTreeMap;
use std::sync::OnceLock;

use h7_backend_claude::{Parser, QUESTION_TOOL};
use h7_backend_contract::{EventBody, LineBuffer, Lines, StreamParser, bodies};
use proptest::prelude::*;
use proptest::sample::Index;
use serde_json::{Value, json};

use canon::{KNOWN_DIVERGENCES, SILENT_FIXTURES};
use fixtures::Fixture;
use mutate::{KINDS, Kind, Rng, Step};
use pair::{CLOCKS, CTORS, Ctor, MAX, Pair, Setup};

fn t15() -> bool {
    pair::has_t15()
}

fn setup() -> Setup {
    Setup {
        ctor: Ctor::New,
        clock: CLOCKS[1],
    }
}

/// The synthetic corpus as one more stream.
fn synthetic() -> Fixture {
    Fixture {
        name: "tests/diff_05/synthetic.rs".into(),
        bytes: synthetic::LINES.join("\n").into_bytes(),
    }
}

/// Every recorded stream and the synthetic corpus, read once.
fn corpus() -> &'static [Fixture] {
    static CORPUS: OnceLock<Vec<Fixture>> = OnceLock::new();
    CORPUS.get_or_init(|| {
        let mut all = fixtures::all();
        all.push(synthetic());
        all
    })
}

/// Feeds `lines` to a fresh pair; panics with the first difference.
/// Returns the folds and how many 0.5 events were compared.
fn diff_lines(
    name: &str,
    setup: Setup,
    lines: &[String],
) -> (BTreeMap<&'static str, usize>, usize) {
    let mut pair = Pair::new(setup, t15());
    if let Err(e) = pair.lines(lines.iter().map(String::as_str)) {
        panic!("{name} ({setup:?}): {e}");
    }
    (pair.canon.folded, pair.canon.compared)
}

fn diff_stream(name: &str, bytes: &[u8], cuts: &[usize], max: usize, setup: Setup) {
    if let Err(e) = pair::stream(bytes, cuts, max, setup, t15()) {
        panic!("{name} as a stream ({setup:?}, max {max}, cuts {cuts:?}): {e}");
    }
}

/// Cuts at random offsets of a `len`-byte stream.
fn random_cuts(len: usize, rng: &mut Rng) -> Vec<usize> {
    let n = rng.below(len.min(64) + 1);
    (0..n).map(|_| rng.below(len + 1)).collect()
}

#[test]
#[ignore = "nightly"]
fn the_fixtures_are_all_there() {
    let recorded = fixtures::recorded();
    let scenarios = fixtures::scenarios();
    let names: Vec<&str> = recorded.iter().map(|f| f.name.as_str()).collect();
    assert!(recorded.len() >= 23, "recorded fixtures: {names:?}");
    assert_eq!(scenarios.len(), 4, "scenarios");
    for fixture in recorded.iter().chain(&scenarios) {
        assert!(!fixture.lines().is_empty(), "{} is empty", fixture.name);
    }
    eprintln!(
        "{} recorded fixtures, {} scenarios, Task 15 mirroring: {}",
        recorded.len(),
        scenarios.len(),
        t15()
    );
}

#[test]
#[ignore = "nightly"]
fn every_fixture_matches_line_by_line() {
    let mut folded: BTreeMap<&str, usize> = BTreeMap::new();
    let mut compared = 0;
    for fixture in corpus() {
        let lines = fixture.lines();
        let mut in_fixture = 0;
        for setup in pair::setups() {
            let (folds, n) = diff_lines(&fixture.name, setup, &lines);
            in_fixture += n;
            for (name, n) in folds {
                *folded.entry(name).or_default() += n;
            }
        }
        match SILENT_FIXTURES
            .iter()
            .find(|(name, _)| *name == fixture.name)
        {
            // Silent here by design (see `SILENT_FIXTURES`): still silent.
            Some((_, why)) => {
                assert_eq!(in_fixture, 0, "{}: listed as silent ({why})", fixture.name);
                *folded.entry(*why).or_default() += 1;
            }
            None => assert!(in_fixture > 0, "{}: no 0.5 events compared", fixture.name),
        }
        compared += in_fixture;
    }
    eprintln!(
        "{compared} 0.5 events compared; allowlisted differences folded (all fixtures, all setups):"
    );
    for (name, citation) in KNOWN_DIVERGENCES {
        eprintln!("  {name}: {} ({citation})", folded.get(name).unwrap_or(&0));
    }
    // Not vacuous: a harness slip that compares nothing, or a canon that
    // folds everything away, fails here instead of passing quietly.
    assert!(compared > 100, "only {compared} 0.5 events compared");
    for name in ["turn_ended_fields", "coded_notice", "started_mode"] {
        assert!(
            folded.get(name).copied().unwrap_or(0) > 0,
            "{name} never folded"
        );
    }
}

#[test]
#[ignore = "nightly"]
fn every_fixture_matches_as_a_stream_however_cut() {
    for fixture in corpus() {
        let bytes = &fixture.bytes;
        for (i, setup) in pair::setups().into_iter().enumerate() {
            diff_stream(&fixture.name, bytes, &[], MAX, setup);
            let mut rng = Rng::new(i as u64);
            for _ in 0..4 {
                diff_stream(
                    &fixture.name,
                    bytes,
                    &random_cuts(bytes.len(), &mut rng),
                    MAX,
                    setup,
                );
            }
        }
        for chunk in [1, 2, 3, 7, 64, 1000, 4096] {
            let cuts: Vec<usize> = (chunk..bytes.len()).step_by(chunk).collect();
            diff_stream(&fixture.name, bytes, &cuts, MAX, setup());
        }
        // `replay`, the contract's own helper, gives the same events.
        let mut lines = Lines::new(setup().new_parser());
        let replayed = h7_backend_contract::replay(&mut lines, bytes, 5);
        let mut lines = Lines::new(setup().new_parser());
        let mut whole = lines.feed(bytes);
        whole.extend(lines.finish());
        assert_eq!(replayed, whole, "{}", fixture.name);
    }
}

#[test]
#[ignore = "nightly"]
fn each_synthetic_line_matches_alone() {
    for setup in pair::setups() {
        for line in synthetic::LINES {
            let mut pair = Pair::new(setup, t15());
            pair.line(line).unwrap_or_else(|e| panic!("{setup:?}: {e}"));
        }
    }
}

/// Every line cut at every byte (a cut inside a character becomes U+FFFD,
/// as the line buffer reads it), each followed by the whole line.
#[test]
#[ignore = "nightly"]
fn every_line_truncated_at_every_byte() {
    for fixture in corpus() {
        let mut pair = Pair::new(setup(), t15());
        for (n, line) in fixture.lines().iter().enumerate() {
            let bytes = line.as_bytes();
            for cut in 0..=bytes.len() {
                let piece = String::from_utf8_lossy(&bytes[..cut]);
                pair.line(&piece).unwrap_or_else(|e| {
                    panic!("{} line {} cut at {cut}: {e}", fixture.name, n + 1)
                });
            }
        }
    }
}

/// A truncated last line, without its newline, through the stream parser
/// (sampled offsets: every byte of every fixture is the test above).
#[test]
#[ignore = "nightly"]
fn a_stream_that_ends_mid_line_matches() {
    for fixture in corpus() {
        let bytes = &fixture.bytes;
        for end in (0..=bytes.len())
            .step_by(97)
            .chain([bytes.len().saturating_sub(1)])
        {
            diff_stream(&fixture.name, &bytes[..end], &[end / 3], MAX, setup());
        }
    }
}

/// Runs `variants` of each line of each fixture, each followed by the
/// line itself, through one pair per fixture.
fn each_line_variant(variants: impl Fn(&Value) -> Vec<Vec<u8>>) {
    for fixture in corpus() {
        let mut pair = Pair::new(setup(), t15());
        for (n, line) in fixture.lines().iter().enumerate() {
            let Ok(value) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            for variant in variants(&value) {
                let text = String::from_utf8_lossy(&variant);
                pair.line(&text)
                    .unwrap_or_else(|e| panic!("{} line {}: {e}", fixture.name, n + 1));
                pair.line(line)
                    .unwrap_or_else(|e| panic!("{} line {} (unchanged): {e}", fixture.name, n + 1));
            }
        }
    }
}

#[test]
#[ignore = "nightly"]
fn every_field_dropped() {
    each_line_variant(|value| {
        (mutate::paths(value).iter())
            .map(|path| {
                let mut value = value.clone();
                mutate::drop_path(&mut value, path);
                value.to_string().into_bytes()
            })
            .collect()
    });
}

#[test]
#[ignore = "nightly"]
fn every_value_of_another_type() {
    each_line_variant(|value| {
        let mut out = Vec::new();
        for (i, path) in mutate::paths(value).iter().enumerate() {
            let here = mutate::get(value, path).unwrap();
            let options = mutate::wrong_types(here);
            // Every type near the top; deeper, a few that rotate.
            let chosen: Vec<&Value> = if path.len() <= 3 {
                options.iter().collect()
            } else {
                (0..3)
                    .map(|k| &options[(i * 3 + k) % options.len()])
                    .collect()
            };
            for new in chosen {
                let mut value = value.clone();
                mutate::set(&mut value, path, new.clone());
                out.push(value.to_string().into_bytes());
            }
        }
        out
    });
}

#[test]
#[ignore = "nightly"]
fn unknown_types_subtypes_blocks_and_parents() {
    each_line_variant(|value| {
        let mut out = Vec::new();
        let mut with = |path: &[&str], new: Value| {
            let mut value = value.clone();
            let path: Vec<Step> = path.iter().map(|k| Step::Key((*k).into())).collect();
            mutate::set(&mut value, &path, new);
            out.push(value.to_string().into_bytes());
        };
        for name in mutate::TYPE_NAMES {
            with(&["type"], json!(name));
            with(&["event", "type"], json!(name));
            with(&["event", "delta", "type"], json!(name));
            with(&["event", "content_block", "type"], json!(name));
        }
        for name in mutate::SUBTYPE_NAMES {
            with(&["subtype"], json!(name));
            with(&["request", "subtype"], json!(name));
            with(&["response", "subtype"], json!(name));
        }
        for parent in [
            Value::Null,
            json!("toolu_task1"),
            json!("toolu_new"),
            json!(""),
            json!(1),
            json!({}),
        ] {
            with(&["parent_tool_use_id"], parent);
        }
        let mut missing = value.clone();
        if let Some(map) = missing.as_object_mut() {
            map.remove("parent_tool_use_id");
        }
        out.push(missing.to_string().into_bytes());
        if let Some(blocks) = value["message"]["content"].as_array() {
            for block in mutate::odd_blocks() {
                for at in [0, blocks.len()] {
                    let mut value = value.clone();
                    value["message"]["content"]
                        .as_array_mut()
                        .unwrap()
                        .insert(at, block.clone());
                    out.push(value.to_string().into_bytes());
                }
            }
            for i in (0..blocks.len()).filter(|&i| blocks[i].is_object()) {
                let mut value = value.clone();
                value["message"]["content"][i]["type"] = json!("brand_new_block");
                out.push(value.to_string().into_bytes());
            }
        }
        out
    });
}

#[test]
#[ignore = "nightly"]
fn keys_and_arrays_in_any_order() {
    each_line_variant(|value| {
        let mut out: Vec<Vec<u8>> = (0..6)
            .map(|seed| mutate::shuffled_text(value, &mut Rng::new(seed)).into_bytes())
            .collect();
        for path in mutate::paths(value) {
            if let Some(Value::Array(items)) = mutate::get(value, &path)
                && items.len() >= 2
            {
                let mut value = value.clone();
                if let Some(Value::Array(items)) = mutate::get_mut(&mut value, &path) {
                    items.reverse();
                }
                out.push(value.to_string().into_bytes());
            }
        }
        out
    });
}

#[test]
#[ignore = "nightly"]
fn lone_surrogates_and_escapes() {
    each_line_variant(|value| {
        (0..24)
            .map(|seed| {
                let mut rng = Rng::new(seed);
                let text = value.to_string();
                mutate::mutate(&text, Kind::RawString, &mut rng)
            })
            .collect()
    });
}

#[test]
#[ignore = "nightly"]
fn duplicated_lines_crlf_bom_and_blank_lines() {
    for fixture in corpus() {
        let lines = fixture.lines();
        let twice: Vec<String> = lines.iter().flat_map(|l| [l.clone(), l.clone()]).collect();
        let blank: Vec<String> = lines
            .iter()
            .flat_map(|l| [String::new(), l.clone(), " \t".into()])
            .collect();
        let bom_each: Vec<String> = lines.iter().map(|l| format!("\u{feff}{l}")).collect();
        let cr_each: Vec<String> = lines.iter().map(|l| format!("{l}\r")).collect();
        for variant in [&twice, &blank, &bom_each, &cr_each] {
            diff_lines(&fixture.name, setup(), variant);
            let bytes = variant.join("\n").into_bytes();
            diff_stream(&fixture.name, &bytes, &[], MAX, setup());
            diff_stream(
                &fixture.name,
                &bytes,
                &[1, 2, 3, bytes.len() / 2],
                MAX,
                setup(),
            );
        }
        // The file with CRLF line ends, with and without a last one, and
        // with a byte order mark before its first line.
        for (crlf, bom, last) in [
            (true, false, true),
            (true, false, false),
            (false, true, true),
            (true, true, false),
        ] {
            let mut text = lines.join(if crlf { "\r\n" } else { "\n" });
            if last {
                text.push_str(if crlf { "\r\n" } else { "\n" });
            }
            if bom {
                text.insert(0, '\u{feff}');
            }
            let bytes = text.into_bytes();
            diff_stream(&fixture.name, &bytes, &[], MAX, setup());
            let cuts: Vec<usize> = (0..bytes.len()).step_by(3).collect();
            diff_stream(&fixture.name, &bytes, &cuts, MAX, setup());
        }
    }
}

/// Lines of every length around small limits, cut at random: each over
/// the limit is one coded warning, each under it parses as 0.5 parses it.
#[test]
#[ignore = "nightly"]
fn line_limits_hold_however_the_stream_is_cut() {
    for fixture in corpus() {
        let bytes = &fixture.bytes;
        let mut rng = Rng::new(bytes.len() as u64);
        for max in [0, 1, 2, 50, 200, 500, 1000, 2000, 4096] {
            diff_stream(&fixture.name, bytes, &[], max, setup());
            for _ in 0..3 {
                diff_stream(
                    &fixture.name,
                    bytes,
                    &random_cuts(bytes.len(), &mut rng),
                    max,
                    setup(),
                );
            }
        }
    }
}

/// A text line of exactly `len` bytes.
fn text_line(len: usize) -> Vec<u8> {
    let head = br#"{"type":"assistant","message":{"content":[{"type":"text","text":""#;
    let tail = br#""}]},"parent_tool_use_id":null}"#;
    let mut line = head.to_vec();
    line.resize(len - tail.len(), b'a');
    line.extend_from_slice(tail);
    assert_eq!(line.len(), len);
    line
}

#[test]
#[ignore = "nightly"]
fn a_line_over_the_default_limit_is_one_warning() {
    let max = LineBuffer::DEFAULT_MAX;
    let mut bytes = Vec::new();
    for (len, end) in [
        (max + 1, &b"\n"[..]),
        (max, &b"\n"[..]),
        (max, &b"\r\n"[..]),
        (max + 1, &b"\r\n"[..]),
        (max + 2, &b"\n"[..]),
    ] {
        bytes.extend(text_line(len));
        bytes.extend_from_slice(end);
    }
    bytes.extend_from_slice(
        br#"{"type":"assistant","message":{"content":[{"type":"text","text":"after"}]}}"#,
    );
    let cuts: Vec<usize> = (0..bytes.len()).step_by(1 << 20).collect();
    diff_stream("over DEFAULT_MAX", &bytes, &cuts, MAX, setup());
    // Through `Lines::new` itself (the default limit), counted.
    let mut lines = Lines::new(setup().new_parser());
    let mut events = lines.feed(&bytes);
    events.extend(lines.finish());
    let warnings = (events.iter())
        .filter(|e| matches!(&e.body, EventBody::Notice { code: Some(c), .. } if c == h7_backend_contract::codes::BAD_LINE))
        .count();
    let texts = (events.iter())
        .filter(|e| matches!(&e.body, EventBody::Text { .. }))
        .count();
    assert_eq!(
        (warnings, texts),
        (3, 3),
        "{:?}",
        bodies(events)
            .iter()
            .map(|b| format!("{b:?}").chars().take(80).collect::<String>())
            .collect::<Vec<_>>()
    );
}

#[test]
#[ignore = "nightly"]
fn the_constants_are_0_5s() {
    assert_eq!(QUESTION_TOOL, h7_backend::QUESTION_TOOL);
    assert_eq!(QUESTION_TOOL, h7_claude::QUESTION_TOOL);
    // 0.5's private `EFFORTS` fallback is gone in 0.6 (a model's efforts
    // come only from its `supportedEffortLevels`), so it is not compared.
}

/// Allowlisted `models_offered`: only the 0.6 parser can `initialize`
/// (0.5 kept it crate-private). The awaited answer offers the models it
/// lists; the rest of the stream then matches 0.5.
#[test]
#[ignore = "nightly"]
fn the_initialize_answer_offers_its_models() {
    let fixture = fixtures::recorded()
        .into_iter()
        .find(|f| f.name.ends_with("/initialize_models.jsonl"))
        .unwrap();
    let line = fixture.lines().remove(0);
    let value: Value = serde_json::from_str(&line).unwrap();
    let listed: Vec<String> = (value["response"]["response"]["models"]
        .as_array()
        .unwrap()
        .iter())
    .filter_map(|m| {
        m["value"]
            .as_str()
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(str::to_owned)
    })
    .collect();
    let mut parser = Parser::new();
    let _ = parser.initialize(&[]);
    let events = bodies(parser.line(&line));
    // The whole model list (the answer holds no commands, so no
    // `CommandsOffered`).
    let Some(models) = events.iter().find_map(|e| match e {
        EventBody::ModelsOffered { models } => Some(models),
        _ => None,
    }) else {
        panic!("{events:?}");
    };
    let ids: Vec<&str> = models.iter().map(|m| m.id.as_str()).collect();
    assert_eq!(ids, listed);
    // The 0.5 parser, never initialized, reads the same line as an answer
    // to some other request: it says nothing either.
    assert!(h7_claude::Parser::new().line(&line).is_empty());
    // Initialized, the 0.6 parser then reads every fixture as 0.5 does.
    for fixture in fixtures::all() {
        let mut pair = Pair::new(setup(), t15());
        let _ = pair.new.initialize(&[]);
        let _ = pair.line(&line);
        pair.canon = canon::Canon::new(t15());
        pair.lines(fixture.lines().iter().map(String::as_str))
            .unwrap_or_else(|e| panic!("{} after initialize: {e}", fixture.name));
    }
}

/// Strategy: any JSON value, small.
fn any_json() -> impl Strategy<Value = Value> {
    let leaf = prop_oneof![
        Just(Value::Null),
        any::<bool>().prop_map(Value::Bool),
        any::<i64>().prop_map(|n| json!(n)),
        any::<u64>().prop_map(|n| json!(n)),
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(|f| json!(f)),
        ".{0,12}".prop_map(Value::String),
        prop::sample::select(vec!["text", "type", "", "\u{1F600}"]).prop_map(|s| json!(s)),
    ];
    leaf.prop_recursive(4, 48, 6, |inner| {
        prop_oneof![
            prop::collection::vec(inner.clone(), 0..6).prop_map(Value::Array),
            prop::collection::vec(
                (
                    prop::sample::select(vec!["text", "type", "content", "x"]),
                    inner
                ),
                0..6
            )
            .prop_map(|pairs| Value::Object(
                pairs.into_iter().map(|(k, v)| (k.to_owned(), v)).collect()
            )),
        ]
    })
}

/// A fixture (or the synthetic corpus) with up to three of its lines
/// mutated and its lines maybe duplicated, dropped or swapped.
fn mutated_lines(
    fixture: usize,
    picks: &[(Index, usize, u64)],
    reorder: u64,
) -> (String, Vec<Vec<u8>>) {
    let corpus = corpus();
    let fixture = &corpus[fixture % corpus.len()];
    let mut lines: Vec<Vec<u8>> = fixture
        .lines()
        .into_iter()
        .map(String::into_bytes)
        .collect();
    for (at, kind, seed) in picks {
        if lines.is_empty() {
            break;
        }
        let at = at.index(lines.len());
        let mut rng = Rng::new(*seed);
        let text = String::from_utf8_lossy(&lines[at]).into_owned();
        lines[at] = mutate::mutate(&text, KINDS[kind % KINDS.len()], &mut rng);
    }
    let mut rng = Rng::new(reorder);
    if !lines.is_empty() {
        let at = rng.below(lines.len());
        match rng.below(5) {
            0 => {
                let copy = lines[at].clone();
                lines.insert(at, copy);
            }
            1 => {
                lines.remove(at);
            }
            2 if at + 1 < lines.len() => lines.swap(at, at + 1),
            _ => {}
        }
    }
    (fixture.name.clone(), lines)
}

proptest! {
    #![proptest_config(h7_test_support::prop::config(32))]

    /// Mutated fixtures: both parsers agree line by line and as a stream
    /// cut anywhere, and neither panics.
    #[test]
    #[ignore = "nightly"]
    fn mutated_streams_match(
        fixture in 0usize..64,
        picks in prop::collection::vec((any::<Index>(), 0usize..KINDS.len(), any::<u64>()), 1..4),
        reorder in any::<u64>(),
        setup_at in 0usize..(CTORS.len() * CLOCKS.len()),
        cut_seed in any::<u64>(),
        small_limit in prop::option::weighted(0.2, 0usize..3000),
    ) {
        let (name, lines) = mutated_lines(fixture, &picks, reorder);
        let setup = pair::setups()[setup_at];
        let texts: Vec<String> = lines.iter().map(|l| String::from_utf8_lossy(l).into_owned()).collect();
        let mut pair = Pair::new(setup, t15());
        if let Err(e) = pair.lines(texts.iter().map(String::as_str)) {
            return Err(TestCaseError::fail(format!("{name} {picks:?} ({setup:?}): {e}")));
        }
        let bytes = lines.join(&b"\n"[..]);
        let mut rng = Rng::new(cut_seed);
        let cuts = random_cuts(bytes.len(), &mut rng);
        let max = small_limit.unwrap_or(MAX);
        if let Err(e) = pair::stream(&bytes, &cuts, max, setup, t15()) {
            return Err(TestCaseError::fail(format!("{name} {picks:?} as a stream ({setup:?}, max {max}): {e}")));
        }
    }

    /// Random bytes and random JSON lines: no panic, the same events.
    #[test]
    #[ignore = "nightly"]
    fn random_lines_match(
        raw in prop::collection::vec(any::<u8>(), 0..300),
        value in any_json(),
        setup_at in 0usize..(CTORS.len() * CLOCKS.len()),
    ) {
        let setup = pair::setups()[setup_at];
        let mut pair = Pair::new(setup, t15());
        for line in [String::from_utf8_lossy(&raw).into_owned(), value.to_string()] {
            pair.line(&line).map_err(TestCaseError::fail)?;
        }
        let mut bytes = raw.clone();
        bytes.push(b'\n');
        bytes.extend(value.to_string().into_bytes());
        pair::stream(&bytes, &[raw.len() / 2], MAX, setup, t15()).map_err(TestCaseError::fail)?;
    }

    /// Typed lines with random JSON where each part goes.
    #[test]
    #[ignore = "nightly"]
    fn random_values_in_known_shapes_match(
        kind in prop::sample::select(mutate::TYPE_NAMES.to_vec()),
        subtype in prop::sample::select(mutate::SUBTYPE_NAMES.to_vec()),
        parts in prop::collection::vec((prop::sample::select(vec![
            "message", "event", "request", "response", "rate_limit_info", "parent_tool_use_id",
            "usage", "modelUsage", "content", "output", "data", "compact_metadata", "is_error",
            "request_id", "tool_use_id", "goal_not_met", "local_command_run", "errors", "result",
        ]), any_json()), 0..5),
        setup_at in 0usize..(CTORS.len() * CLOCKS.len()),
    ) {
        let mut value = json!({"type": kind, "subtype": subtype});
        for (key, part) in parts {
            value[key] = part;
        }
        let setup = pair::setups()[setup_at];
        let mut pair = Pair::new(setup, t15());
        pair.line(&value.to_string()).map_err(TestCaseError::fail)?;
    }

    #[test]

    #[ignore = "nightly"]
    fn content_text_is_0_5s(value in any_json()) {
        prop_assert_eq!(h7_backend_claude::content_text(&value), h7_claude::content_text(&value));
    }
}
