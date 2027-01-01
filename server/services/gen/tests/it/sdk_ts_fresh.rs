//! The committed TS SDK sources (sdk/ts/src/gen/*.ts) must be what the
//! generator writes for today's schema (spec 2.3: one schema generates the
//! TS SDK). H7_BLESS=1 rewrites them; then run sdk/ts/scripts/gen.sh on the
//! devbox for the pb/ half.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::collections::BTreeSet;
use std::path::Path;

use h7_services_gen::build;
use h7_services_gen::emit::ts;

#[test]
fn sdk_ts_gen_is_fresh() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let schema = root.join("server/services/schema");
    // Load, lower, validate and the fields.lock check, as the CLI and
    // build.rs do: a stale lock fails here too.
    let ir =
        build::load_checked(&schema, &schema.join("fields.lock")).unwrap_or_else(|e| panic!("{e}"));
    let gen_dir = root.join("sdk/ts/src/gen");
    // test-rules: allow(snapshot): sdk/ts/src/gen is a shipped artifact; the regen label rewrites it
    let bless = std::env::var_os("H7_BLESS").is_some();
    let mut want = BTreeSet::new();
    let mut stale = Vec::new();
    for f in ts::emit(&ir) {
        let name = f.path.strip_prefix("ts/").unwrap().to_string();
        let path = gen_dir.join(&name);
        if bless {
            std::fs::create_dir_all(&gen_dir).unwrap();
            std::fs::write(&path, &f.contents).unwrap();
        } else {
            let have = std::fs::read_to_string(&path)
                .unwrap_or_default()
                .replace("\r\n", "\n");
            if have != f.contents {
                stale.push(name.clone());
            }
        }
        want.insert(name);
    }
    let extra: Vec<String> = std::fs::read_dir(&gen_dir)
        .unwrap_or_else(|e| panic!("{}: {e}", gen_dir.display()))
        .filter_map(|e| e.ok()?.file_name().into_string().ok())
        .filter(|n| n.ends_with(".ts") && !want.contains(n))
        .collect();
    if bless {
        for n in &extra {
            std::fs::remove_file(gen_dir.join(n)).unwrap();
        }
        return;
    }
    assert!(
        stale.is_empty() && extra.is_empty(),
        "sdk/ts/src/gen is stale (changed: {stale:?}, no longer generated: {extra:?}): run `bash sdk/ts/scripts/gen.sh` on the devbox (or `H7_BLESS=1 cargo test -p h7-services-gen --test sdk_ts_fresh` for the .ts half) and commit sdk/ts/src/gen"
    );
}
