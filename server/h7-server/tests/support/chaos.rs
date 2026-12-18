//! What every chaos test checks afterwards (QK-3, QK-4).

use std::fs;
use std::path::Path;

/// The H7 home is sound after a fault: `threads.json` parses (or is
/// absent), and no temporary file of a write is left once a server has
/// started again.
pub fn home_is_sound(home: &Path) {
    match fs::read_to_string(home.join("threads.json")) {
        Ok(text) => {
            let value: serde_json::Value = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("threads.json is torn ({e}): {text}"));
            assert!(value["epoch"].is_u64(), "{text}");
        }
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "{e}"),
    }
    let temps: Vec<String> = fs::read_dir(home)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(temps.is_empty(), "temporary files left: {temps:?}");
}
