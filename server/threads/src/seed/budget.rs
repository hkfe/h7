//! How much history a seed may carry, in tokens (routes spec 7.3):
//! `floor(window * fill) - reserve`, the estimates, and the item caps
//! that apply when the whole history does not fit.

/// The window of a model whose window nobody reported.
pub const DEFAULT_WINDOW: u64 = 200_000;
/// The setting `seed_fill`'s default, and its range.
pub const DEFAULT_FILL: f64 = 0.8;
pub const MIN_FILL: f64 = 0.5;
pub const MAX_FILL: f64 = 0.9;
/// Tokens one image counts for.
pub const IMAGE_TOKENS: u64 = 1_600;
/// The budget at which the item caps are the table's.
const SCALE_AT: u64 = 200_000;
/// The longest summary, in tokens, before `budget / 10` lowers it.
const SUMMARY_MAX: u64 = 12_000;

/// Tokens a backend's CLI takes for its own system prompt and tools,
/// until `backend.toml` `[seed] reserve_tokens` says (task R8).
pub fn default_reserve(backend: &str) -> u64 {
    match backend {
        "claude" => 24_000,
        "codex" => 16_000,
        _ => 12_000,
    }
}

/// The seed's budget in tokens: `floor(window * fill) - reserve`, and no
/// more than `max_bytes` allows. An unknown window counts as
/// [`DEFAULT_WINDOW`]; `fill` is kept in its range.
pub fn budget(window: Option<u64>, fill: f64, reserve: u64, max_bytes: Option<u64>) -> u64 {
    let window = window.filter(|w| *w > 0).unwrap_or(DEFAULT_WINDOW);
    let fill = if fill.is_nan() {
        DEFAULT_FILL
    } else {
        fill.clamp(MIN_FILL, MAX_FILL)
    };
    // In thousandths, so 0.8 is 800 and the floor is exact.
    let thousandths = (fill * 1000.0).round() as u64;
    let room = (u128::from(window) * u128::from(thousandths) / 1000) as u64;
    let budget = room.saturating_sub(reserve);
    match max_bytes {
        Some(max) => budget.min(max / 3),
        None => budget,
    }
}

/// How much more of each item a big target keeps:
/// `max(1, budget / 200,000)`.
pub fn scale(budget: u64) -> f64 {
    (budget as f64 / SCALE_AT as f64).max(1.0)
}

/// The longest summary for `budget`, in tokens: `min(12,000, budget / 10)`.
/// Not scaled.
pub fn summary_cap(budget: u64) -> u64 {
    SUMMARY_MAX.min(budget / 10)
}

/// H7's estimate of `text` in tokens: `ceil(bytes / 3)`. Code and JSON
/// are denser than prose, so this errs on the safe side.
pub fn estimate_text(text: &str) -> u64 {
    (text.len() as u64).div_ceil(3)
}

/// The item caps for a budget, in characters (routes spec 7.3). A `tail`
/// of 0 keeps only the head.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub user: Split,
    pub agent: Split,
    pub chip: Split,
    pub edit_input: Split,
    pub input: Split,
    pub result: Split,
}

/// How much of a long item a cut keeps, from its start and its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Split {
    pub head: usize,
    pub tail: usize,
}

impl Split {
    /// `head` and `tail` times `max(1, budget / 200,000)`, in whole
    /// numbers, so 1.2 times 24,000 is 28,800 and not one less.
    fn scaled(head: usize, tail: usize, budget: u64) -> Split {
        let by = |n: usize| {
            if budget <= SCALE_AT {
                return n;
            }
            let n = u128::try_from(n).unwrap_or(u128::MAX);
            let scaled = n * u128::from(budget) / u128::from(SCALE_AT);
            usize::try_from(scaled).unwrap_or(usize::MAX)
        };
        Split {
            head: by(head),
            tail: by(tail),
        }
    }

    /// The most characters this cap keeps.
    pub fn max(&self) -> usize {
        self.head + self.tail
    }
}

impl Caps {
    /// The table's caps scaled for a seed of `budget` tokens.
    pub fn for_budget(budget: u64) -> Caps {
        Caps {
            user: Split::scaled(24_000, 8_000, budget),
            agent: Split::scaled(24_000, 8_000, budget),
            chip: Split::scaled(8_000, 0, budget),
            edit_input: Split::scaled(4_000, 2_000, budget),
            input: Split::scaled(2_000, 0, budget),
            result: Split::scaled(4_000, 2_000, budget),
        }
    }
}

/// `text` cut to `split`: its head, a line that says how much was left
/// out, and its tail. Text that fits is kept whole.
pub fn cut(text: &str, split: Split) -> String {
    let n = text.chars().count();
    if n <= split.max() {
        return text.to_owned();
    }
    let head: String = text.chars().take(split.head).collect();
    let tail: String = text.chars().skip(n - split.tail).collect();
    let marker = format!("[... {} chars left out ...]", thousands(n - split.max()));
    if split.tail == 0 {
        format!("{head}\n{marker}")
    } else {
        format!("{head}\n{marker}\n{tail}")
    }
}

/// `n` with a comma every three digits: `41,230`.
pub fn thousands(n: usize) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}
