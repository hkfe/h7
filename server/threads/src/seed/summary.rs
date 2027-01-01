//! The overflow summary's text (routes spec 8): the prompt the outgoing
//! session gets for its summary turn, the prompt of each helper call, the
//! chunks a helper reads, and whether a reply counts. Pure, no I/O: the
//! thread actor runs the makers (`summarize.rs`).

use super::budget::{self, Split, cut, estimate_text};

/// The mode a summary turn runs in: read-only where the backend has it
/// (Claude `plan`; Codex `plan`, in its read-only sandbox). A backend
/// without it, or that cannot switch modes live, gets no summary turn.
pub const READ_ONLY_MODE: &str = "plan";
/// The mode a summary turn goes back to when the thread named none.
pub const DEFAULT_MODE: &str = "default";
/// A reply shorter than this, in words, is no summary (routes spec 8.3).
pub const MIN_WORDS: usize = 50;
/// How a summary turn's prompt quotes the turn it ends on.
pub const FIRST_CHARS: usize = 60;

/// The headings every summary uses (routes spec 8.2).
const HEADINGS: &str = "Use plain text with these headings: Goal, Decisions and why, Work \
     done, Current state, Open items, Files, The person's preferences.";

/// How a reply that refuses begins, in lower case.
const REFUSALS: [&str; 12] = [
    "i can't",
    "i cannot",
    "i can not",
    "i won't",
    "i will not",
    "i'm sorry",
    "i am sorry",
    "sorry,",
    "i'm unable",
    "i am unable",
    "i'm not able",
    "i am not able",
];

/// The most words a summary may have for a seed of `budget` tokens: the
/// summary cap in tokens divided by 1.5.
pub fn words(budget: u64) -> u64 {
    budget::summary_cap(budget) * 2 / 3
}

/// The summary turn's prompt (routes spec 8.2): a summary up to and
/// including turn `n`, which began with `first`.
pub fn prompt(target: &str, n: u32, first: &str, words: u64) -> String {
    let first = quoted(first);
    format!(
        "This thread is moving to {target}. Write a summary of this conversation from its \
         start up to and including turn {n}, the turn that began \"{first}\". Later turns \
         will be sent in full, so cover only what came before. {HEADINGS} Do not call \
         tools. At most {words} words."
    )
}

/// One helper call's prompt (routes spec 8.3, `outgoing_helper`): a
/// summary of `part`, rolled into `prior` when there is one.
pub fn helper_prompt(target: &str, prior: Option<&str>, part: &str, words: u64) -> String {
    let mut out = format!("This thread is moving to {target}. ");
    match prior {
        Some(_) => out.push_str(
            "Below are a summary of its start and the turns after it, as H7 recorded \
             them. Write one summary of all of it.",
        ),
        None => out
            .push_str("Below is the earlier part of it, as H7 recorded it. Write a summary of it."),
    }
    out.push_str(&format!(" {HEADINGS} At most {words} words.\n\n"));
    if let Some(prior) = prior {
        out.push_str(&format!("<summary>\n{prior}\n</summary>\n\n"));
    }
    out.push_str(part);
    out
}

/// The first line of `text` for the prompt, cut to [`FIRST_CHARS`].
fn quoted(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty());
    let line = line.unwrap_or_default().replace('"', "'");
    line.chars().take(FIRST_CHARS).collect()
}

/// Whether a reply counts as a summary: not empty, at least
/// [`MIN_WORDS`] words, and not a refusal (routes spec 8.3).
pub fn usable(text: &str) -> bool {
    let text = text.trim();
    text.split_whitespace().count() >= MIN_WORDS && !refusal(text)
}

/// Whether `text` begins as a refusal does.
pub fn refusal(text: &str) -> bool {
    let start: String = text.trim_start().chars().take(32).collect();
    let start = start.to_lowercase().replace('\u{2019}', "'");
    REFUSALS.iter().any(|r| start.starts_with(r))
}

/// `blocks` packed in order into chunks of at most `tokens` tokens each.
/// A block bigger than that is cut to fit, alone in its chunk.
pub fn chunks(blocks: &[String], tokens: u64) -> Vec<String> {
    let tokens = tokens.max(1);
    let most = usize::try_from(tokens.saturating_mul(3)).unwrap_or(usize::MAX);
    let mut out: Vec<String> = Vec::new();
    let mut used = 0;
    for block in blocks {
        let cost = estimate_text(block) + 1;
        if cost > tokens {
            out.push(cut(
                block,
                Split {
                    head: most,
                    tail: 0,
                },
            ));
            used = tokens;
            continue;
        }
        match out.last_mut() {
            Some(last) if used + cost <= tokens => {
                last.push_str("\n\n");
                last.push_str(block);
                used += cost;
            }
            _ => {
                out.push(block.clone());
                used = cost;
            }
        }
    }
    out
}
