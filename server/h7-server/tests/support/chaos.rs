//! What every chaos test checks afterwards (QK-3, QK-4).

use std::fs;
use std::path::Path;

/// `threads.json` parses, or is absent: never torn.
pub fn file_is_whole(home: &Path) {
    match fs::read_to_string(home.join("threads.json")) {
        Ok(text) => {
            let value: serde_json::Value = serde_json::from_str(&text)
                .unwrap_or_else(|e| panic!("threads.json is torn ({e}): {text}"));
            assert!(value["epoch"].is_u64(), "{text}");
        }
        Err(e) => assert_eq!(e.kind(), std::io::ErrorKind::NotFound, "{e}"),
    }
}

/// The temporary files in the home.
pub fn temps(home: &Path) -> Vec<String> {
    fs::read_dir(home)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect()
}

/// The home is sound once no write is under way (a server freshly
/// started, or stopped): the file is whole and no temporary file is left.
pub fn home_is_sound(home: &Path) {
    file_is_whole(home);
    let left = temps(home);
    assert!(left.is_empty(), "temporary files left: {left:?}");
}
