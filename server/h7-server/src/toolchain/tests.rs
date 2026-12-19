//! The toolchain against a fake download server on 127.0.0.1 and local
//! folders. Only the pinned selene test downloads (from GitHub).

#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;

use flate2::Compression;
use flate2::write::DeflateEncoder;

use super::*;

const BINARY: &[u8] = b"#!fake tool\n";

/// A zip of `files`, each deflated, as release archives are.
fn zip_of(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut central = Vec::new();
    for (name, data) in files {
        let mut encoder = DeflateEncoder::new(Vec::new(), Compression::default());
        encoder.write_all(data).unwrap();
        let packed = encoder.finish().unwrap();
        let crc = crc32(data);
        let offset = out.len() as u32;
        out.extend(0x0403_4b50u32.to_le_bytes());
        out.extend(20u16.to_le_bytes()); // version needed
        out.extend(0u16.to_le_bytes()); // flags
        out.extend(8u16.to_le_bytes()); // deflate
        out.extend([0; 4]); // time and date
        out.extend(crc.to_le_bytes());
        out.extend((packed.len() as u32).to_le_bytes());
        out.extend((data.len() as u32).to_le_bytes());
        out.extend((name.len() as u16).to_le_bytes());
        out.extend(0u16.to_le_bytes());
        out.extend(name.as_bytes());
        out.extend(&packed);
        central.extend(0x0201_4b50u32.to_le_bytes());
        central.extend(20u16.to_le_bytes()); // made by
        central.extend(20u16.to_le_bytes()); // version needed
        central.extend(0u16.to_le_bytes());
        central.extend(8u16.to_le_bytes());
        central.extend([0; 4]);
        central.extend(crc.to_le_bytes());
        central.extend((packed.len() as u32).to_le_bytes());
        central.extend((data.len() as u32).to_le_bytes());
        central.extend((name.len() as u16).to_le_bytes());
        central.extend([0; 12]); // extra, comment, disk, attributes
        central.extend(offset.to_le_bytes());
        central.extend(name.as_bytes());
    }
    let start = out.len() as u32;
    out.extend(&central);
    out.extend(0x0605_4b50u32.to_le_bytes());
    out.extend([0; 4]); // disks
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((files.len() as u16).to_le_bytes());
    out.extend((central.len() as u32).to_le_bytes());
    out.extend(start.to_le_bytes());
    out.extend(0u16.to_le_bytes());
    out
}

fn crc32(data: &[u8]) -> u32 {
    let mut crc = !0u32;
    for byte in data {
        crc ^= u32::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 == 1 {
                (crc >> 1) ^ 0xEDB8_8320
            } else {
                crc >> 1
            };
        }
    }
    !crc
}

fn sha256(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

/// The archive of a tool named `fake-tool`, for this platform.
fn fake_archive() -> Vec<u8> {
    let name = format!("fake-tool{}", std::env::consts::EXE_SUFFIX);
    zip_of(&[("README.md", b"not this"), (&name, BINARY)])
}

/// A toolchain of one tool, `fake-tool` 1.0, built for this platform at
/// `url` with `sha256`.
fn toolchain(url: &str, sha256: &str) -> Toolchain {
    Toolchain::parse(&format!(
        "[fake-tool]\nversion = \"1.0\"\n[fake-tool.builds.{}]\nurl = \"{url}\"\nsha256 = \"{sha256}\"\n",
        platform()
    ))
    .unwrap()
}

/// A download server that answers every request with `body`, and counts
/// requests.
fn serve(body: Vec<u8>) -> (String, Arc<AtomicUsize>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!(
        "http://127.0.0.1:{}/fake.zip",
        listener.local_addr().unwrap().port()
    );
    let count = Arc::new(AtomicUsize::new(0));
    let seen = Arc::clone(&count);
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line != "\r\n" {
                line.clear();
            }
            seen.fetch_add(1, Ordering::SeqCst);
            let head = format!(
                "HTTP/1.1 200 OK\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(&body);
            let _ = stream.flush();
        }
    });
    (url, count)
}

/// A URL nothing listens on: a test that uses it must not touch the network.
const NOWHERE: &str = "http://127.0.0.1:9/fake.zip";

#[test]
fn the_pinned_toolchain_pins_every_tool() {
    let pinned = pinned();
    for tool in ["luau-analyze", "stylua", "selene", "luau-lsp"] {
        let tool = pinned
            .tools
            .get(tool)
            .unwrap_or_else(|| panic!("{tool} is not pinned"));
        assert!(!tool.version.is_empty());
        assert!(tool.builds.contains_key("windows-x86_64"));
        assert!(tool.builds.contains_key("linux-x86_64"));
        assert!(tool.builds.contains_key("macos-aarch64"));
        for build in tool.builds.values() {
            assert!(
                build.url.starts_with("https://github.com/"),
                "{}",
                build.url
            );
            assert_eq!(build.sha256.len(), 64);
            assert!(
                build
                    .sha256
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
            );
        }
    }
}

#[test]
fn a_bad_hash_in_the_manifest_does_not_parse() {
    let text = "[t]\nversion = \"1\"\n[t.builds.linux-x86_64]\nurl = \"https://x/t.zip\"\nsha256 = \"abc\"\n";
    assert!(Toolchain::parse(text).unwrap_err().contains("sha256"));
}

#[test]
fn first_use_downloads_checks_and_installs_the_binary() {
    let archive = fake_archive();
    let (url, count) = serve(archive.clone());
    let chain = toolchain(&url, &sha256(&archive));
    let home = tempfile::tempdir().unwrap();

    let path = chain.ensure(home.path(), "fake-tool").unwrap();
    let expected = home
        .path()
        .join("tools")
        .join("fake-tool-1.0")
        .join(format!("fake-tool{}", std::env::consts::EXE_SUFFIX));
    assert_eq!(path, expected);
    assert_eq!(fs::read(&path).unwrap(), BINARY);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o111,
            0o111
        );
    }

    // The second use finds it installed and does not download again.
    assert_eq!(chain.ensure(home.path(), "fake-tool").unwrap(), expected);
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn a_hash_mismatch_is_refused_and_nothing_is_installed() {
    let archive = fake_archive();
    let (url, _) = serve(archive);
    let chain = toolchain(&url, &sha256(b"something else"));
    let home = tempfile::tempdir().unwrap();

    let error = chain.ensure(home.path(), "fake-tool").unwrap_err();
    assert!(error.contains("SHA-256"), "{error}");
    let dir = home.path().join("tools").join("fake-tool-1.0");
    assert!(!dir.exists() || fs::read_dir(&dir).unwrap().next().is_none());
}

#[test]
fn an_archive_without_the_binary_is_refused() {
    let archive = zip_of(&[("other", BINARY)]);
    let (url, _) = serve(archive.clone());
    let chain = toolchain(&url, &sha256(&archive));
    let home = tempfile::tempdir().unwrap();
    let error = chain.ensure(home.path(), "fake-tool").unwrap_err();
    assert!(error.contains("does not hold"), "{error}");
}

#[test]
fn a_platform_without_a_build_is_named() {
    let chain = Toolchain::parse(
        "[t]\nversion = \"1\"\n[t.builds.plan9-mips]\nurl = \"https://x/t.zip\"\nsha256 = \"0000000000000000000000000000000000000000000000000000000000000000\"\n",
    )
    .unwrap();
    let home = tempfile::tempdir().unwrap();
    let error = chain.ensure(home.path(), "t").unwrap_err();
    assert!(error.contains(&platform()), "{error}");
    assert!(
        chain
            .ensure(home.path(), "nope")
            .unwrap_err()
            .contains("nope")
    );
}

#[test]
fn offline_installs_from_a_folder_without_the_network() {
    let archive = fake_archive();
    let chain = toolchain(NOWHERE, &sha256(&archive));
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("fake.zip"), &archive).unwrap();

    let installed = chain.install_offline(home.path(), dir.path()).unwrap();
    assert_eq!(installed.len(), 1);
    assert_eq!(installed[0].0, "fake-tool");
    assert_eq!(fs::read(&installed[0].1).unwrap(), BINARY);
    // Installed now: no download is tried.
    assert_eq!(
        chain.ensure(home.path(), "fake-tool").unwrap(),
        installed[0].1
    );
}

#[test]
fn offline_refuses_a_mismatch_and_names_a_missing_archive() {
    let archive = fake_archive();
    let chain = toolchain(NOWHERE, &sha256(&archive));
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();

    let error = chain.install_offline(home.path(), dir.path()).unwrap_err();
    assert!(error.contains("fake.zip"), "{error}");

    fs::write(dir.path().join("fake.zip"), b"tampered").unwrap();
    let error = chain.install_offline(home.path(), dir.path()).unwrap_err();
    assert!(error.contains("SHA-256"), "{error}");
    assert!(!binary_path(home.path(), "fake-tool", "1.0").exists());
}

#[test]
fn offline_refuses_an_archive_over_the_limit() {
    let chain = toolchain(NOWHERE, &sha256(b""));
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = fs::File::create(dir.path().join("fake.zip")).unwrap();
    file.set_len(MAX_BYTES + 1).unwrap();
    drop(file);

    let error = chain.install_offline(home.path(), dir.path()).unwrap_err();
    assert!(
        error.contains("fake.zip") && error.contains("128 MiB"),
        "{error}"
    );
    assert!(!binary_path(home.path(), "fake-tool", "1.0").exists());
}

/// The targets build.yml releases, as [`platform`] names them.
const RELEASE_TARGETS: [&str; 6] = [
    "windows-x86_64",
    "windows-aarch64",
    "linux-x86_64",
    "linux-aarch64",
    "macos-x86_64",
    "macos-aarch64",
];

#[test]
fn check_runs_where_its_tools_are_built_and_says_where_not() {
    let pinned = pinned();
    for tool in pinned.tools.values() {
        for platform in tool.builds.keys() {
            assert!(RELEASE_TARGETS.contains(&platform.as_str()), "{platform}");
        }
    }
    let ready: Vec<(&str, Result<(), String>)> = (RELEASE_TARGETS.iter())
        .map(|target| (*target, pinned.check_ready(target)))
        .collect();
    // luau-analyze and selene publish no build for these three.
    let missing = |target: &str| {
        Err(format!(
            "`h7 plugin check` cannot run on {target}: no build of luau-analyze, selene"
        ))
    };
    assert_eq!(
        ready,
        vec![
            ("windows-x86_64", Ok(())),
            ("windows-aarch64", missing("windows-aarch64")),
            ("linux-x86_64", Ok(())),
            ("linux-aarch64", missing("linux-aarch64")),
            ("macos-x86_64", missing("macos-x86_64")),
            ("macos-aarch64", Ok(())),
        ]
    );
}

#[test]
fn the_configs_are_written_next_to_the_tools() {
    let home = tempfile::tempdir().unwrap();
    write_configs(home.path()).unwrap();
    let tools = home.path().join("tools");
    let stylua = fs::read_to_string(tools.join("stylua.toml")).unwrap();
    assert!(stylua.contains("indent_type = \"Tabs\""));
    assert!(stylua.contains("column_width = 120"));
    assert!(stylua.contains("AutoPreferDouble"));
    let selene = fs::read_to_string(tools.join("selene.toml")).unwrap();
    assert!(selene.contains("std = \"h7\""));
    let std = fs::read_to_string(tools.join("h7.yml")).unwrap();
    assert!(std.contains("base: luau"));
    for gone in ["getfenv", "setfenv", "loadstring", "debug"] {
        assert!(
            std.contains(&format!("  {gone}:\n    removed: true")),
            "{gone}"
        );
    }
}

/// H7's selene config, run by the pinned selene: what the plugin sandbox
/// lacks is refused, and plain H7 code passes.
#[test]
fn the_pinned_selene_refuses_what_the_sandbox_lacks() {
    let chain = pinned();
    if !chain.tools["selene"].builds.contains_key(&platform()) {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let selene = chain.ensure(home.path(), "selene").unwrap();
    write_configs(home.path()).unwrap();
    let tools = home.path().join("tools");
    let lint = |code: &str| {
        fs::write(tools.join("check.luau"), code).unwrap();
        let out = Command::new(&selene)
            .args(["--display-style", "quiet", "--no-summary", "check.luau"])
            .current_dir(&tools)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };

    let (ok, text) = lint(
        "--!strict\nlocal version = h7.version\nprint(string.format(\"%s\", tostring(version)), os.time(), math.floor(1.5))\n",
    );
    assert!(ok, "{text}");
    for (code, named) in [
        ("print(io.open(\"x\"))\n", "`io`"),
        ("local file = io\nprint(file)\n", "`io`"),
        ("os.execute(\"x\")\n", "execute"),
        ("loadstring(\"x\")\n", "loadstring"),
        ("print(debug.traceback())\n", "`debug`"),
        ("print(getfenv(1))\n", "getfenv"),
        ("setfenv(1, {})\n", "setfenv"),
        ("print(other)\n", "`other`"),
        ("local unused = 1\n", "unused"),
    ] {
        let (ok, text) = lint(code);
        assert!(!ok && text.contains(named), "{code}: {text}");
    }
}

#[test]
fn zip_reading_refuses_garbage() {
    assert!(extract(b"not a zip", "x").is_err());
    let zip = zip_of(&[("x", b"data")]);
    assert_eq!(extract(&zip, "x").unwrap(), b"data");
    assert!(extract(&zip[..zip.len() - 30], "x").is_err());
}
