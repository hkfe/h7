//! Replay fixed crashes in the ordinary Rust test suite.

use std::fs;
use std::io;
use std::path::Path;

use h7_fuzz_targets as targets;

fn replay(name: &str, target: impl FnMut(&[u8])) -> io::Result<()> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../fuzz/regressions")
        .join(name);
    // Each target has its folder (a .gitkeep at least): a wrong path fails.
    assert!(dir.is_dir(), "no regressions folder {}", dir.display());
    replay_dir(&dir, target)
}

/// Every file in `dir` but `.gitkeep`, as its bytes, once each.
fn replay_dir(dir: &Path, mut target: impl FnMut(&[u8])) -> io::Result<()> {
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
fn a_regression_is_replayed_byte_for_byte_once() -> io::Result<()> {
    let dir = tempfile::tempdir()?;
    let input: &[u8] = b"{\"a\":\r\n\xff\xfe\x00}";
    fs::write(dir.path().join("crash-1"), input)?;
    fs::write(dir.path().join(".gitkeep"), b"")?;
    let mut seen = Vec::new();
    replay_dir(dir.path(), |data| seen.push(data.to_vec()))?;
    assert_eq!(seen, vec![input.to_vec()]);
    Ok(())
}

#[test]
fn a_path_made_twice_by_scrubbing_is_no_crash() {
    targets::scrub(b"/home//home/x");
}

#[test]
fn regressions() -> io::Result<()> {
    replay("claude_lines", targets::claude_lines)?;
    replay("lenient_json", targets::lenient_json)?;
    replay("rules", targets::rules)?;
    replay("scrub", targets::scrub)?;
    replay("contract_lines", targets::contract::contract_lines)?;
    replay("contract_lenient", targets::contract::contract_lenient)?;
    replay("contract_rpc", targets::contract::contract_rpc)?;
    replay(
        "contract_event_json",
        targets::contract::contract_event_json,
    )?;
    replay("contract_agents", targets::contract::contract_agents)?;
    replay("contract_parser", targets::contract::contract_parser)?;
    replay("codex_lines", targets::backends::codex_lines)?;
    replay("acp_lines", targets::backends::acp_lines)?;
    replay("lua_api", targets::lua_api)
}
