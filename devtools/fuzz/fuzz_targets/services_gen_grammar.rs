//! The small grammars: field types, rates, error-message placeholders.
#![no_main]

use h7_services_gen::types::{parse_rate, parse_type};
use h7_services_gen::validate::{is_snake, placeholders};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    if let Ok(t) = parse_type(s) {
        let shown = t.display_in("\u{0}");
        assert_eq!(parse_type(&shown), Ok(t), "{s:?} -> {shown:?}");
    }
    if let Ok(r) = parse_rate(s) {
        assert_eq!(parse_rate(&r.to_string()), Ok(r));
    }
    if let Ok(names) = placeholders(s) {
        assert!(
            names
                .iter()
                .all(|n| is_snake(n) && s.contains(&format!("{{{n}}}")))
        );
    }
});
