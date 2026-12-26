//! Redaction: secret values in text become `[secret NAME]`.

use zeroize::Zeroizing;

/// Values shorter than this many characters are never redacted (too many
/// false matches), nor reported by `names_in`.
pub const MIN_REDACT: usize = 4;

/// Whether a value is long enough to redact.
pub(crate) fn redactable(value: &str) -> bool {
    value.chars().nth(MIN_REDACT - 1).is_some()
}

/// `text` with each value of at least [`MIN_REDACT`] characters replaced
/// by `[secret NAME]`, longest value first.
///
/// One left-to-right pass: at each character the longest value that
/// starts there is replaced, and the scan goes on after it. A placeholder
/// is never matched again, so a value such as `secret` cannot rewrite
/// `[secret A]`. When two values overlap (the tail of one is the head of
/// another), the one that starts first wins and a fragment of the other
/// may stay.
pub fn redact_with(text: &str, secrets: &[(String, Zeroizing<String>)]) -> String {
    let mut sorted: Vec<&(String, Zeroizing<String>)> =
        secrets.iter().filter(|(_, v)| redactable(v)).collect();
    if sorted.is_empty() {
        return text.to_owned();
    }
    sorted.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then_with(|| a.0.cmp(&b.0)));
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        match sorted.iter().find(|(_, v)| rest.starts_with(v.as_str())) {
            Some((name, value)) => {
                out.push_str("[secret ");
                out.push_str(name);
                out.push(']');
                rest = rest.get(value.len()..).unwrap_or_default();
            }
            None => {
                out.push(c);
                rest = rest.get(c.len_utf8()..).unwrap_or_default();
            }
        }
    }
    out
}

/// The names of the values (of at least [`MIN_REDACT`] characters) that
/// appear in `text`, in the order given.
pub(crate) fn names_in(text: &str, secrets: &[(String, Zeroizing<String>)]) -> Vec<String> {
    secrets
        .iter()
        .filter(|(_, v)| redactable(v) && text.contains(v.as_str()))
        .map(|(n, _)| n.clone())
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(pairs: &[(&str, &str)]) -> Vec<(String, Zeroizing<String>)> {
        pairs
            .iter()
            .map(|(n, v)| ((*n).to_owned(), Zeroizing::new((*v).to_owned())))
            .collect()
    }

    #[test]
    fn longest_value_first() {
        let secrets = s(&[("SHORTER", "abcd"), ("LONG", "abcd1234")]);
        assert_eq!(
            redact_with("xabcd1234y abcd", &secrets),
            "x[secret LONG]y [secret SHORTER]"
        );
    }

    #[test]
    fn short_values_are_kept() {
        let secrets = s(&[("TWO", "ab"), ("THREE", "abc"), ("EMPTY", "")]);
        assert_eq!(redact_with("ab abc", &secrets), "ab abc");
        assert!(names_in("ab abc", &secrets).is_empty());
    }

    #[test]
    fn length_counts_characters_not_bytes() {
        // Two characters, six bytes: still too short.
        let secrets = s(&[("WIDE", "\u{65e5}\u{672c}"), ("FOUR", "\u{e9}t\u{e9}s")]);
        assert_eq!(
            redact_with("\u{65e5}\u{672c} \u{e9}t\u{e9}s", &secrets),
            "\u{65e5}\u{672c} [secret FOUR]"
        );
    }

    #[test]
    fn placeholders_are_not_matched_again() {
        let secrets = s(&[("A", "fake-token-1"), ("B", "secret")]);
        assert_eq!(
            redact_with("fake-token-1 secret", &secrets),
            "[secret A] [secret B]"
        );
    }

    #[test]
    fn every_occurrence_is_replaced() {
        let secrets = s(&[("K", "fake-key")]);
        assert_eq!(
            redact_with("fake-keyfake-key-fake-key", &secrets),
            "[secret K][secret K]-[secret K]"
        );
    }

    #[test]
    fn non_ascii_text_around_values() {
        let secrets = s(&[("K", "fake-key")]);
        assert_eq!(
            redact_with("\u{e9}fake-key\u{1f600}", &secrets),
            "\u{e9}[secret K]\u{1f600}"
        );
    }

    #[test]
    fn no_secrets_keeps_text() {
        assert_eq!(redact_with("plain", &[]), "plain");
    }

    #[test]
    fn names_in_reports_present_values() {
        let secrets = s(&[("A", "fake-a-value"), ("B", "fake-b-value"), ("C", "ab")]);
        assert_eq!(names_in("has fake-b-value and ab", &secrets), ["B"]);
    }
}
