//! Replay fixed crashes in the ordinary Rust test suite.

use std::fs;
use std::io;
use std::path::Path;

use h7_fuzz_targets as targets;

fn replay(name: &str, target: fn(&[u8])) -> io::Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fuzz/regressions")
        .join(name);
    if !dir.try_exists()? {
        return Ok(());
    }
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file() && entry.file_name() != ".gitkeep" {
            eprintln!("replaying {}", entry.path().display());
            target(&fs::read(entry.path())?);
        }
    }
    Ok(())
}

#[test]
fn regressions() -> io::Result<()> {
    replay("claude_lines", targets::claude_lines)?;
    replay("lenient_json", targets::lenient_json)?;
    replay("rules", targets::rules)?;
    replay("scrub", targets::scrub)?;
    replay("lua_api", targets::lua_api)
}
