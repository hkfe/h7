//! The toolchain against a fake download server on 127.0.0.1 and local
//! folders. Only the pinned tools' tests download (from GitHub), and only
//! with `H7_NETWORK_TESTS=1`.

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
    archive_of("fake-tool")
}

/// The archive of `tool`, for this platform.
fn archive_of(tool: &str) -> Vec<u8> {
    let name = format!("{tool}{}", std::env::consts::EXE_SUFFIX);
    zip_of(&[("README.md", b"not this"), (&name, BINARY)])
}

/// A toolchain of `tools`, each version 1.0 and built for this platform
/// as `http://127.0.0.1:9/<tool>.zip`, with its [`archive_of`]'s hash.
fn offline_chain(tools: &[&str]) -> Toolchain {
    chain_at("http://127.0.0.1:9", tools)
}

/// [`offline_chain`], with each archive at `<base>/<tool>.zip`.
fn chain_at(base: &str, tools: &[&str]) -> Toolchain {
    let mut text = String::new();
    for tool in tools {
        text.push_str(&format!(
            "[{tool}]\nversion = \"1.0\"\n[{tool}.builds.{}]\nurl = \"{base}/{tool}.zip\"\nsha256 = \"{}\"\n",
            platform(),
            sha256(&archive_of(tool))
        ));
    }
    Toolchain::parse(&text).unwrap()
}

/// Where `chain` installs `tool`.
fn installed_at(home: &Path, chain: &Toolchain, tool: &str) -> PathBuf {
    let spec = &chain.tools[tool];
    binary_path(home, tool, spec, &spec.builds[&platform()])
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

/// A download server that answers `/<tool>.zip` with [`archive_of`] for
/// each of `tools`, and 404 for anything else. Returns its base URL.
fn serve_archives(tools: &[&str]) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://127.0.0.1:{}", listener.local_addr().unwrap().port());
    let files: Vec<(String, Vec<u8>)> = (tools.iter())
        .map(|tool| (format!("/{tool}.zip"), archive_of(tool)))
        .collect();
    thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { return };
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut first = String::new();
            let _ = reader.read_line(&mut first);
            let mut line = String::new();
            while reader.read_line(&mut line).is_ok_and(|n| n > 0) && line != "\r\n" {
                line.clear();
            }
            let path = first.split(' ').nth(1).unwrap_or_default();
            let (status, body) = match files.iter().find(|(p, _)| p == path) {
                Some((_, body)) => ("200 OK", body.as_slice()),
                None => ("404 Not Found", &b""[..]),
            };
            let head = format!(
                "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(head.as_bytes());
            let _ = stream.write_all(body);
            let _ = stream.flush();
        }
    });
    base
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
fn builds_say_what_they_need_beyond_what_h7_needs() {
    // Checked in the archives: these need glibc 2.34 (H7: 2.28), the
    // Visual C++ Redistributable (H7: none), or macOS 26 (luau-analyze's
    // LC_BUILD_VERSION minos; H7: 11). StyLua's Linux builds are the
    // static musl ones.
    let pinned = pinned();
    let needs = |tool: &str, platform: &str| pinned.tools[tool].builds[platform].needs.clone();
    for (tool, platform, what) in [
        ("luau-analyze", "linux-x86_64", "glibc 2.34"),
        ("selene", "linux-x86_64", "glibc 2.34"),
        ("luau-lsp", "linux-x86_64", "glibc 2.34"),
        ("luau-lsp", "linux-aarch64", "glibc 2.34"),
        ("luau-analyze", "windows-x86_64", "Visual C++"),
        ("selene", "windows-x86_64", "Visual C++"),
        ("luau-analyze", "macos-aarch64", "macOS 26"),
    ] {
        let found = needs(tool, platform).unwrap_or_default();
        assert!(found.contains(what), "{tool} on {platform}: {found:?}");
    }
    for platform in pinned.tools["stylua"].builds.keys() {
        assert_eq!(needs("stylua", platform), None, "{platform}");
        if platform.starts_with("linux") {
            assert!(
                pinned.tools["stylua"].builds[platform]
                    .url
                    .ends_with("-musl.zip")
            );
        }
    }
    // The other macOS builds are for macOS 11 or older (checked too).
    for tool in ["selene", "luau-lsp"] {
        assert_eq!(needs(tool, "macos-aarch64"), None, "{tool}");
    }
    let header = PINNED.split("\n[").next().unwrap_or_default();
    assert!(header.contains("macOS 26"), "{header}");
}

/// Windows 11 on arm64 runs x64 programs under emulation: a tool without
/// an arm64 build uses its hash-pinned x64 one, and says what that needs.
#[test]
fn windows_on_arm64_runs_the_x64_build_where_there_is_no_arm64_one() {
    let pinned = pinned();
    for tool in ["luau-analyze", "selene", "luau-lsp"] {
        let builds = &pinned.tools[tool].builds;
        let (arm, x64) = (&builds["windows-aarch64"], &builds["windows-x86_64"]);
        assert_eq!((&arm.url, &arm.sha256), (&x64.url, &x64.sha256), "{tool}");
        let needs = arm.needs.clone().unwrap_or_default();
        assert!(
            needs.starts_with("Windows 11, which runs this x64 build under emulation"),
            "{tool}: {needs}"
        );
        if let Some(x64_needs) = &x64.needs {
            assert!(
                needs.ends_with(&format!(", and {x64_needs}")),
                "{tool}: {needs}"
            );
        }
    }
    // StyLua publishes its own arm64 build.
    let stylua = &pinned.tools["stylua"].builds["windows-aarch64"];
    assert!(
        stylua.url.ends_with("-windows-aarch64.zip"),
        "{}",
        stylua.url
    );
}

#[test]
fn each_tool_is_probed_with_what_it_answers() {
    // luau-analyze has no `--version` (it says "Unrecognized option" and
    // exits 1); `--help` prints its usage and exits 0.
    let pinned = pinned();
    let analyze = &pinned.tools["luau-analyze"];
    assert_eq!(analyze.probe.as_deref(), Some("--help"));
    assert_eq!(analyze.probe_prints.as_deref(), Some("Usage:"));
    for tool in ["stylua", "selene", "luau-lsp"] {
        assert_eq!(pinned.tools[tool].probe, None, "{tool}");
        assert_eq!(pinned.tools[tool].probe_prints, None, "{tool}");
    }
}

#[test]
fn help_names_each_archive_and_what_it_needs() {
    let text = usage(&pinned());
    assert!(text.starts_with("usage: h7-server plugin tools [--offline <dir>]\n"));
    for (tool, spec) in &pinned().tools {
        match spec.builds.get(&platform()) {
            Some(build) => {
                assert!(text.contains(&format!("\n    {}\n", build.url)), "{tool}");
                if let Some(needs) = &build.needs {
                    assert!(text.contains(&format!("    needs {needs}\n")), "{tool}");
                }
            }
            None => assert!(text.contains(&format!("  {tool} {}: no build", spec.version))),
        }
    }
    let help = [OsString::from("--help")];
    assert_eq!(
        format!("{:?}", command(&help)),
        format!("{:?}", ExitCode::SUCCESS)
    );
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
        .join(format!(
            "fake-tool-1.0-{}-{}",
            platform(),
            &sha256(&archive)[..12]
        ))
        .join(format!("fake-tool{}", std::env::consts::EXE_SUFFIX));
    assert_eq!(path, expected);
    assert_eq!(fs::read(&path).unwrap(), BINARY);
    assert_eq!(count.load(Ordering::SeqCst), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Execute bits for the owner and for whoever may read it, so a
        // restrictive umask (0600 becomes 0700) passes too.
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o100 | ((mode & 0o044) >> 2));
    }

    // The second use finds it installed and does not download again.
    assert_eq!(chain.ensure(home.path(), "fake-tool").unwrap(), expected);
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[test]
fn a_damaged_binary_is_installed_again() {
    let archive = fake_archive();
    let (url, count) = serve(archive.clone());
    let chain = toolchain(&url, &sha256(&archive));
    let home = tempfile::tempdir().unwrap();
    let path = chain.ensure(home.path(), "fake-tool").unwrap();

    // Changed after its install: downloaded and installed again.
    fs::write(&path, b"damaged").unwrap();
    assert_eq!(chain.ensure(home.path(), "fake-tool").unwrap(), path);
    assert_eq!(fs::read(&path).unwrap(), BINARY);
    assert_eq!(count.load(Ordering::SeqCst), 2);

    // Its SHA-256 is gone: the same.
    fs::remove_file(digest_path(&path)).unwrap();
    chain.ensure(home.path(), "fake-tool").unwrap();
    assert_eq!(count.load(Ordering::SeqCst), 3);
    assert_eq!(fs::read(&path).unwrap(), BINARY);
}

/// A cached binary that lost its executable bit (a copied home, a backup
/// tool) is made executable again, not left to fail every probe.
#[cfg(unix)]
#[test]
fn a_cached_binary_that_lost_its_executable_bit_runs_again() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let archive = fake_archive();
    let (url, count) = serve(archive.clone());
    let chain = toolchain(&url, &sha256(&archive));
    let home = tempfile::tempdir().unwrap();
    let path = chain.ensure(home.path(), "fake-tool").unwrap();

    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(chain.ensure(home.path(), "fake-tool").unwrap(), path);
    assert_eq!(mode(&path), 0o755);
    assert_eq!(count.load(Ordering::SeqCst), 1);

    // Offline, the same: kept and made executable.
    let chain = offline_chain(&["selene"]);
    let offline = tempfile::tempdir().unwrap();
    fs::write(offline.path().join("selene.zip"), archive_of("selene")).unwrap();
    let selene = installed_at(home.path(), &chain, "selene");
    chain.install_offline(home.path(), offline.path()).unwrap();
    fs::set_permissions(&selene, fs::Permissions::from_mode(0o600)).unwrap();
    fs::remove_file(offline.path().join("selene.zip")).unwrap();
    chain.install_offline(home.path(), offline.path()).unwrap();
    assert_eq!(mode(&selene), 0o700);
}

/// A cached binary its owner can run keeps its mode: the check does not
/// open it to others.
#[cfg(unix)]
#[test]
fn a_cached_binary_its_owner_can_run_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    let chain = offline_chain(&["selene"]);
    let home = tempfile::tempdir().unwrap();
    let offline = tempfile::tempdir().unwrap();
    fs::write(offline.path().join("selene.zip"), archive_of("selene")).unwrap();
    chain.install_offline(home.path(), offline.path()).unwrap();
    let selene = installed_at(home.path(), &chain, "selene");
    fs::set_permissions(&selene, fs::Permissions::from_mode(0o700)).unwrap();
    fs::remove_file(offline.path().join("selene.zip")).unwrap();
    let done = chain.install_offline(home.path(), offline.path()).unwrap();
    assert_eq!(done.installed, vec![("selene".to_string(), selene.clone())]);
    assert_eq!(mode(&selene), 0o700);
}

#[test]
fn offline_repairs_a_damaged_binary_from_a_good_archive() {
    let chain = offline_chain(&["selene"]);
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("selene.zip"), archive_of("selene")).unwrap();
    let path = installed_at(home.path(), &chain, "selene");
    chain.install_offline(home.path(), dir.path()).unwrap();
    fs::write(&path, b"damaged").unwrap();

    chain.install_offline(home.path(), dir.path()).unwrap();
    assert_eq!(fs::read(&path).unwrap(), BINARY);

    // Damaged, and no archive to repair it from: named as missing.
    fs::write(&path, b"damaged").unwrap();
    fs::remove_file(dir.path().join("selene.zip")).unwrap();
    let error = chain.install_offline(home.path(), dir.path()).unwrap_err();
    assert!(error.ends_with("lacks selene.zip"), "{error}");
}

#[test]
fn a_hash_mismatch_is_refused_and_nothing_is_installed() {
    let archive = fake_archive();
    let (url, _) = serve(archive);
    let chain = toolchain(&url, &sha256(b"something else"));
    let home = tempfile::tempdir().unwrap();

    let error = chain.ensure(home.path(), "fake-tool").unwrap_err();
    assert!(error.contains("SHA-256"), "{error}");
    let path = installed_at(home.path(), &chain, "fake-tool");
    let dir = path.parent().unwrap();
    assert!(!dir.exists() || fs::read_dir(dir).unwrap().next().is_none());
}

#[test]
fn a_binary_from_another_platform_or_archive_is_not_reused() {
    let archive = fake_archive();
    let (url, count) = serve(archive.clone());
    let chain = toolchain(&url, &sha256(&archive));
    let home = tempfile::tempdir().unwrap();
    // What a pre-platform H7, another platform sharing this home, or an
    // older archive of the same version left behind.
    let tools = home.path().join("tools");
    let file = format!("fake-tool{}", std::env::consts::EXE_SUFFIX);
    let other = if platform() == "linux-aarch64" {
        "linux-x86_64"
    } else {
        "linux-aarch64"
    };
    for stale in [
        "fake-tool-1.0".to_string(),
        format!("fake-tool-1.0-{other}-{}", &sha256(&archive)[..12]),
        format!("fake-tool-1.0-{}-000000000000", platform()),
    ] {
        fs::create_dir_all(tools.join(&stale)).unwrap();
        fs::write(tools.join(&stale).join(&file), b"stale").unwrap();
    }

    let path = chain.ensure(home.path(), "fake-tool").unwrap();
    assert_eq!(fs::read(&path).unwrap(), BINARY);
    assert_eq!(count.load(Ordering::SeqCst), 1);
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

    let installed = chain
        .install_offline(home.path(), dir.path())
        .unwrap()
        .installed;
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
fn offline_refuses_a_mismatch() {
    let archive = fake_archive();
    let chain = toolchain(NOWHERE, &sha256(&archive));
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();

    // fake-tool is not one `h7 plugin check` runs: refused, but no error.
    fs::write(dir.path().join("fake.zip"), b"tampered").unwrap();
    let done = chain.install_offline(home.path(), dir.path()).unwrap();
    assert!(done.installed.is_empty());
    assert_eq!(done.failed[0].0, "fake-tool");
    assert!(done.failed[0].1.contains("SHA-256"), "{done:?}");
    assert!(!installed_at(home.path(), &chain, "fake-tool").exists());

    // A check tool's refused archive fails the install.
    let chain = offline_chain(&["selene"]);
    fs::write(dir.path().join("selene.zip"), b"tampered").unwrap();
    let error = chain.install_offline(home.path(), dir.path()).unwrap_err();
    assert!(
        error.contains("refused selene") && error.contains("SHA-256"),
        "{error}"
    );
    assert!(!installed_at(home.path(), &chain, "selene").exists());
}

#[test]
fn a_refused_check_tool_archive_still_names_the_missing_ones() {
    let chain = offline_chain(&["luau-lsp", "selene"]);
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("selene.zip"), b"tampered").unwrap();

    // selene's archive is refused and luau-lsp's is missing: both are said.
    let error = chain.install_offline(home.path(), dir.path()).unwrap_err();
    let lines: Vec<&str> = error.lines().collect();
    assert_eq!(
        lines[0],
        format!("{} lacks luau-lsp.zip", dir.path().display())
    );
    assert!(
        lines[1].contains("refused selene") && lines[1].contains("SHA-256"),
        "{error}"
    );
    assert_eq!(lines.len(), 2, "{error}");
}

#[test]
fn a_tampered_luau_analyze_archive_offline_is_a_line_and_the_configs_are_written() {
    let chain = offline_chain(&["luau-analyze", "luau-lsp", "selene", "stylua"]);
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for tool in ["luau-lsp", "selene", "stylua"] {
        fs::write(dir.path().join(format!("{tool}.zip")), archive_of(tool)).unwrap();
    }
    fs::write(dir.path().join("luau-analyze.zip"), b"tampered").unwrap();

    let lines = run(&chain, home.path(), Some(dir.path()), |_, _| Ok(())).unwrap();
    assert!(
        lines[0].starts_with("luau-analyze: refused luau-analyze: ")
            && lines[0].contains("SHA-256"),
        "{lines:?}"
    );
    assert!(!installed_at(home.path(), &chain, "luau-analyze").exists());
    for tool in ["luau-lsp", "selene", "stylua"] {
        assert!(installed_at(home.path(), &chain, tool).is_file());
    }
    assert!(home.path().join("tools").join("h7.yml").is_file());
}

#[test]
fn a_refused_luau_analyze_archive_stays_in_a_failed_install() {
    let chain = offline_chain(&["luau-analyze", "luau-lsp", "selene", "stylua"]);
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for tool in ["luau-lsp", "stylua"] {
        fs::write(dir.path().join(format!("{tool}.zip")), archive_of(tool)).unwrap();
    }
    fs::write(dir.path().join("luau-analyze.zip"), b"tampered").unwrap();

    // selene's archive is missing and luau-analyze's is refused: both are said.
    let error = run(&chain, home.path(), Some(dir.path()), |_, _| Ok(())).unwrap_err();
    let lines: Vec<&str> = error.lines().collect();
    assert_eq!(
        lines[0],
        format!("{} lacks selene.zip", dir.path().display())
    );
    assert!(
        lines[1].starts_with("luau-analyze: refused luau-analyze: ")
            && lines[1].contains("SHA-256"),
        "{error}"
    );
    assert_eq!(lines.len(), 2, "{error}");
}

#[test]
fn a_refused_luau_analyze_archive_is_said_when_the_configs_cannot_be_written() {
    let chain = offline_chain(&["luau-analyze", "luau-lsp", "selene", "stylua"]);
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for tool in ["luau-lsp", "selene", "stylua"] {
        fs::write(dir.path().join(format!("{tool}.zip")), archive_of(tool)).unwrap();
    }
    fs::write(dir.path().join("luau-analyze.zip"), b"tampered").unwrap();
    // A folder where a config goes: the configs cannot be written.
    fs::create_dir_all(home.path().join("tools").join("stylua.toml").join("x")).unwrap();

    let error = run(&chain, home.path(), Some(dir.path()), |_, _| Ok(())).unwrap_err();
    let lines: Vec<&str> = error.lines().collect();
    assert!(
        lines[0].starts_with("cannot write the configs: "),
        "{error}"
    );
    assert!(
        lines[1].starts_with("luau-analyze: refused luau-analyze: ")
            && lines[1].contains("SHA-256"),
        "{error}"
    );
    assert_eq!(lines.len(), 2, "{error}");
}

#[test]
fn offline_installs_what_it_has_and_names_every_missing_archive() {
    let chain = offline_chain(&["luau-analyze", "luau-lsp", "selene", "stylua"]);
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("stylua.zip"), archive_of("stylua")).unwrap();

    // luau-lsp and selene are missing: they are named, with the optional
    // luau-analyze, and stylua is installed all the same.
    let error = chain.install_offline(home.path(), dir.path()).unwrap_err();
    assert_eq!(
        error,
        format!(
            "{} lacks luau-analyze.zip, luau-lsp.zip, selene.zip",
            dir.path().display()
        )
    );
    assert!(installed_at(home.path(), &chain, "stylua").is_file());

    // Without luau-analyze's archive only: it is not installed, the rest is.
    for tool in ["luau-lsp", "selene"] {
        fs::write(dir.path().join(format!("{tool}.zip")), archive_of(tool)).unwrap();
    }
    let installed = chain
        .install_offline(home.path(), dir.path())
        .unwrap()
        .installed;
    let names: Vec<&str> = installed.iter().map(|(tool, _)| tool.as_str()).collect();
    assert_eq!(names, ["luau-lsp", "selene", "stylua"]);

    let lines = run(&chain, home.path(), Some(dir.path()), |_, _| Ok(())).unwrap();
    assert_eq!(lines[0], "luau-analyze: not installed, no luau-analyze.zip");
}

#[test]
fn a_platform_check_cannot_run_on_still_gets_what_is_built() {
    // Only stylua and luau-lsp are built here.
    let chain = offline_chain(&["luau-lsp", "stylua"]);
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let cannot = format!(
        "`h7 plugin check` cannot run on {}: no build of selene",
        platform()
    );

    // Their archives are missing: both are named.
    let error = run(&chain, home.path(), Some(dir.path()), |_, _| Ok(())).unwrap_err();
    assert_eq!(
        error,
        format!(
            "{cannot}\n{} lacks luau-lsp.zip, stylua.zip",
            dir.path().display()
        )
    );

    // They are there: installed, and the command still fails.
    for tool in ["luau-lsp", "stylua"] {
        fs::write(dir.path().join(format!("{tool}.zip")), archive_of(tool)).unwrap();
    }
    let error = run(&chain, home.path(), Some(dir.path()), |_, _| Ok(())).unwrap_err();
    let lsp = installed_at(home.path(), &chain, "luau-lsp");
    let stylua = installed_at(home.path(), &chain, "stylua");
    assert_eq!(
        error,
        format!(
            "{cannot}\nluau-lsp: {}\nstylua: {}",
            lsp.display(),
            stylua.display()
        )
    );
    assert!(lsp.is_file() && stylua.is_file());
}

#[test]
fn a_check_tool_that_cannot_start_fails_the_command() {
    let chain = offline_chain(&["luau-analyze", "luau-lsp", "selene", "stylua"]);
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    for tool in ["luau-analyze", "luau-lsp", "selene", "stylua"] {
        fs::write(dir.path().join(format!("{tool}.zip")), archive_of(tool)).unwrap();
    }
    let probe = |tool: &str, _: &Path| match tool {
        "selene" | "luau-analyze" => Err(format!("{tool} cannot run here")),
        _ => Ok(()),
    };
    // Both are said: selene fails the command, luau-analyze is not lost.
    let error = run(&chain, home.path(), Some(dir.path()), probe).unwrap_err();
    assert_eq!(
        error,
        "selene cannot run here\nluau-analyze: luau-analyze cannot run here"
    );

    // luau-analyze is optional: it is reported, and check still works.
    let probe = |tool: &str, _: &Path| match tool {
        "luau-analyze" => Err("luau-analyze cannot run here".to_string()),
        _ => Ok(()),
    };
    let lines = run(&chain, home.path(), Some(dir.path()), probe).unwrap();
    assert_eq!(lines[0], "luau-analyze: luau-analyze cannot run here");
    assert!(lines[2].starts_with("selene: "), "{lines:?}");
}

#[test]
fn a_failed_luau_analyze_download_does_not_stop_the_check_tools() {
    let base = serve_archives(&["luau-lsp", "selene", "stylua"]);
    let chain = chain_at(&base, &["luau-analyze", "luau-lsp", "selene", "stylua"]);
    let home = tempfile::tempdir().unwrap();
    let lines = run(&chain, home.path(), None, |_, _| Ok(())).unwrap();
    assert!(
        lines[0].starts_with("luau-analyze: cannot download luau-analyze: ")
            && lines[0].contains("404"),
        "{lines:?}"
    );
    assert!(lines[1].starts_with("luau-lsp: "), "{lines:?}");
    for (line, tool) in [(&lines[2], "selene"), (&lines[3], "stylua")] {
        assert!(line.starts_with(&format!("{tool}: ")), "{lines:?}");
        assert!(installed_at(home.path(), &chain, tool).is_file());
    }
    assert!(home.path().join("tools").join("h7.yml").is_file());

    // A check tool that fails to download fails the command, named.
    let base = serve_archives(&["luau-analyze", "luau-lsp", "stylua"]);
    let chain = chain_at(&base, &["luau-analyze", "luau-lsp", "selene", "stylua"]);
    let home = tempfile::tempdir().unwrap();
    let error = run(&chain, home.path(), None, |_, _| Ok(())).unwrap_err();
    assert!(error.starts_with("cannot download selene: "), "{error}");
    assert!(installed_at(home.path(), &chain, "stylua").is_file());

    // With luau-analyze failing too, its line is kept.
    let base = serve_archives(&["luau-lsp", "stylua"]);
    let chain = chain_at(&base, &["luau-analyze", "luau-lsp", "selene", "stylua"]);
    let home = tempfile::tempdir().unwrap();
    let error = run(&chain, home.path(), None, |_, _| Ok(())).unwrap_err();
    let lines: Vec<&str> = error.lines().collect();
    assert!(lines[0].starts_with("cannot download selene: "), "{error}");
    assert!(
        lines[1].starts_with("luau-analyze: cannot download luau-analyze: "),
        "{error}"
    );
    assert_eq!(lines.len(), 2, "{error}");
}

#[test]
fn a_probe_that_does_not_finish_fails_and_is_killed() {
    // A tool that never answers `--version`.
    let mut blocking = Command::new(if cfg!(windows) { "ping" } else { "sleep" });
    if cfg!(windows) {
        blocking.args(["-n", "60", "127.0.0.1"]);
    } else {
        blocking.arg("60");
    }
    let start = std::time::Instant::now();
    let error = start_once(blocking, Duration::from_millis(300)).unwrap_err();
    assert!(error.contains("did not finish"), "{error}");
    // It names what the tool was started with, not always `--version`.
    assert!(!error.contains("--version"), "{error}");
    assert!(error.contains("60"), "{error}");
    // It was killed and reaped, not waited out.
    assert!(
        start.elapsed() < Duration::from_secs(20),
        "{:?}",
        start.elapsed()
    );
}

#[cfg(windows)]
#[test]
fn error_dialogs_are_off_only_while_a_tool_is_started() {
    use windows_sys::Win32::System::Diagnostics::Debug::{
        GetErrorMode, SEM_FAILCRITICALERRORS, SEM_NOGPFAULTERRORBOX,
    };
    let _only = ERROR_MODE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // SAFETY: reads this process's error mode.
    let before = unsafe { GetErrorMode() };
    // SAFETY: as above.
    let during = dialogs_off_while(|| unsafe { GetErrorMode() });
    // SAFETY: as above.
    let after = unsafe { GetErrorMode() };
    assert_ne!(
        during & SEM_FAILCRITICALERRORS,
        0,
        "the loader may show a dialog"
    );
    assert_ne!(
        during & SEM_NOGPFAULTERRORBOX,
        0,
        "a crash may show a dialog"
    );
    assert_eq!(after, before, "the process keeps its own error mode");
}

#[test]
fn a_loader_refusal_is_told_from_a_tool_that_ran() {
    // Windows: STATUS_DLL_NOT_FOUND and STATUS_ORDINAL_NOT_FOUND, as i32
    // exit codes.
    let missing_dll = 0xC000_0135_u32.cast_signed();
    assert_eq!(
        start_failure(Some(missing_dll), "").as_deref(),
        Some("a DLL it needs is missing")
    );
    assert_eq!(
        start_failure(Some(0xC000_0138_u32.cast_signed()), "").as_deref(),
        Some("a DLL it needs lacks an ordinal it uses")
    );
    // glibc: a symbol missing from an older library.
    let symbol = "./luau-analyze: symbol lookup error: ./luau-analyze: undefined symbol: _ZSt28__throw_bad_array_new_lengthv";
    assert_eq!(start_failure(Some(127), symbol).as_deref(), Some(symbol));
    // macOS: dyld refuses a binary for a newer macOS (it aborts, a
    // signal) or one whose library is missing.
    let dyld = "dyld[4021]: Symbol not found: _$s7SwiftUI4ViewMn\n  Referenced from: luau-analyze";
    assert_eq!(
        start_failure(None, dyld).as_deref(),
        Some("dyld[4021]: Symbol not found: _$s7SwiftUI4ViewMn")
    );
    assert!(start_failure(Some(1), "dyld: Library not loaded: @rpath/x.dylib").is_some());
    // A tool that exited 0 ran, whatever the loader warned about.
    assert_eq!(
        start_failure(Some(0), "dyld[4021]: warning: unknown option"),
        None
    );
    let glibc = "./selene: /lib/x86_64-linux-gnu/libc.so.6: version `GLIBC_2.34' not found (required by ./selene)\n";
    assert_eq!(start_failure(Some(1), glibc).as_deref(), Some(glibc.trim()));
    assert!(
        start_failure(
            Some(127),
            "luau-analyze: error while loading shared libraries: libstdc++.so.6"
        )
        .is_some()
    );
    // A tool that ran and failed, or did not like `--version`, started.
    assert_eq!(
        start_failure(Some(1), "error: unknown option --version"),
        None
    );
    assert_eq!(start_failure(Some(0), ""), None);
    assert_eq!(start_failure(Some(-1), ""), None);
    // A tool that crashed did not run: a signal (SIGILL, SIGSEGV) on
    // Unix, a crash code on Windows.
    assert!(start_failure(None, "").is_some_and(|why| why.contains("crashed")));
    for code in [0xC000_0005_u32, 0xC000_001D] {
        assert!(
            start_failure(Some(code.cast_signed()), "").is_some_and(|why| why.contains("crashed")),
            "{code:#x}"
        );
    }
}

#[test]
fn a_probe_passes_only_on_exit_0_with_what_it_should_print() {
    let ran = |code: Option<i32>, stdout: &str, stderr: &str| Ran {
        code,
        stdout: stdout.to_string(),
        stderr: stderr.to_string(),
    };
    assert_eq!(
        ran(Some(0), "selene 0.33.0\n", "").verdict("--version", "0.33.0"),
        Ok(())
    );
    // An exit code no loader is known for still fails: Windows' loader
    // has more codes than H7 names, and so on.
    assert_eq!(
        ran(Some(0xC000_0142_u32.cast_signed() + 1), "", "").verdict("--version", "1"),
        Err(format!(
            "`--version` exited with code {}",
            0xC000_0143_u32.cast_signed()
        ))
    );
    assert_eq!(
        ran(Some(1), "", "\nerror: unknown option --version\n").verdict("--version", "1"),
        Err("`--version` exited with code 1: error: unknown option --version".to_string())
    );
    assert_eq!(
        ran(Some(0), "something else\n", "").verdict("--help", "Usage:"),
        Err("`--help` did not print \"Usage:\"".to_string())
    );
    assert_eq!(
        ran(None, "", "").verdict("--version", "1"),
        Err("it crashed: a signal killed it".to_string())
    );
    // macOS: a dyld warning beside the right version is not a refusal.
    assert_eq!(
        ran(Some(0), "selene 0.33.0\n", "dyld[88]: warning: x\n").verdict("--version", "0.33.0"),
        Ok(())
    );
    assert_eq!(
        ran(Some(1), "", "dyld[88]: Library not loaded: x\n").verdict("--version", "1"),
        Err("dyld[88]: Library not loaded: x".to_string())
    );
}

#[test]
fn a_tool_that_cannot_start_is_named_with_what_it_needs() {
    let chain = Toolchain::parse(&format!(
        "[t]\nversion = \"1\"\n[t.builds.{}]\nurl = \"https://x/t.zip\"\nsha256 = \"{}\"\nneeds = \"glibc 2.34 or later\"\n",
        platform(),
        "0".repeat(64)
    ))
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let error = chain.runs("t", &dir.path().join("not-there")).unwrap_err();
    assert!(error.starts_with("t cannot run here ("), "{error}");
    assert!(
        error.contains("this build needs glibc 2.34 or later"),
        "{error}"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let script = |path: &Path, body: &str| {
            fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
        };
        let old = dir.path().join("old");
        script(
            &old,
            "echo \"t: /lib/libc.so.6: version \\`GLIBC_2.34' not found (required by t)\" >&2; exit 1",
        );
        let error = chain.runs("t", &old).unwrap_err();
        assert!(error.contains("GLIBC_2.34"), "{error}");
        assert!(error.contains("this build needs glibc 2.34"), "{error}");
        let fine = dir.path().join("fine");
        script(&fine, "echo \"t $1\"; exit 0");
        let error = chain.runs("t", &fine).unwrap_err();
        assert!(error.contains("did not print \"1\""), "{error}");
        script(&fine, "[ \"$1\" = --version ] && echo t 1");
        chain.runs("t", &fine).unwrap();
        let failing = dir.path().join("failing");
        script(
            &failing,
            "echo t 1; echo 'symbol lookup error: x' >&2; exit 127",
        );
        let error = chain.runs("t", &failing).unwrap_err();
        assert!(error.contains("(symbol lookup error: x)"), "{error}");
        script(&failing, "echo t 1; exit 3");
        let error = chain.runs("t", &failing).unwrap_err();
        assert!(error.contains("exited with code 3"), "{error}");
    }
}

/// An antivirus that holds the new binary for a moment: the rename waits
/// for it instead of failing the install.
#[cfg(windows)]
#[test]
fn a_rename_waits_out_a_sharing_violation() {
    use std::os::windows::fs::OpenOptionsExt;
    let dir = tempfile::tempdir().unwrap();
    let from = dir.path().join("tool.part");
    let to = dir.path().join("tool.exe");
    fs::write(&from, BINARY).unwrap();
    // Open with no sharing, as a scanner does.
    let held = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&from)
        .unwrap();
    let error = fs::rename(&from, &to).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(32), "{error:?}");
    let release = thread::spawn(move || {
        thread::sleep(Duration::from_millis(150));
        drop(held);
    });
    rename_retrying(&from, &to).unwrap();
    release.join().unwrap();
    assert_eq!(fs::read(&to).unwrap(), BINARY);
}

#[test]
fn offline_refuses_an_archive_over_the_limit() {
    let chain = toolchain(NOWHERE, &sha256(b""));
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    let file = fs::File::create(dir.path().join("fake.zip")).unwrap();
    file.set_len(MAX_BYTES + 1).unwrap();
    drop(file);

    let done = chain.install_offline(home.path(), dir.path()).unwrap();
    let error = &done.failed[0].1;
    assert!(
        error.contains("fake.zip") && error.contains("128 MiB"),
        "{error}"
    );
    assert!(!installed_at(home.path(), &chain, "fake-tool").exists());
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
    // selene publishes no build for these two. Windows on arm64 runs its
    // x64 build.
    let missing = |target: &str| {
        Err(format!(
            "`h7 plugin check` cannot run on {target}: no build of selene"
        ))
    };
    assert_eq!(
        ready,
        vec![
            ("windows-x86_64", Ok(())),
            ("windows-aarch64", Ok(())),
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
    assert!(stylua.contains("quote_style = \"ForceDouble\""));
    let selene = fs::read_to_string(tools.join("selene.toml")).unwrap();
    assert!(selene.contains("std = \"h7\""));
    assert!(selene.contains("unscoped_variables = \"deny\""));
    assert!(selene.contains("ignore_pattern = \"^$\""));
    // Tests get the test harness's globals on top (spec §13.5).
    let tests = fs::read_to_string(tools.join("selene-tests.toml")).unwrap();
    assert!(tests.contains("std = \"h7+h7test\""));
    assert!(tests.contains("unscoped_variables = \"deny\""));
    let harness = fs::read_to_string(tools.join("h7test.yml")).unwrap();
    for global in ["describe", "it", "beforeEach", "expect", "H7Test"] {
        assert!(harness.contains(&format!("\n  {global}:\n")), "{global}");
    }
    let std = fs::read_to_string(tools.join("h7.yml")).unwrap();
    assert!(std.contains("base: luau"));
    for gone in ["getfenv", "setfenv", "loadstring", "debug"] {
        assert!(
            std.contains(&format!("  {gone}:\n    removed: true")),
            "{gone}"
        );
    }
}

/// The repository's root, for files the toolchain must agree with.
fn repo_file(name: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join(name)).unwrap()
}

#[test]
fn luau_analyze_checks_the_luau_the_server_runs() {
    // luau0-src's version ends in `+luau<n>`: the Luau release it builds.
    let lock = repo_file("Cargo.lock");
    let at = lock.find("name = \"luau0-src\"").unwrap();
    let version = (lock[at..].lines().nth(1).unwrap())
        .split("+luau")
        .nth(1)
        .unwrap()
        .trim_end_matches('"');
    assert_eq!(
        pinned().tools["luau-analyze"].version,
        format!("0.{version}")
    );
}

#[test]
fn luau_files_are_checked_out_with_lf() {
    // stylua.toml asks for LF, so StyLua's check fails a CRLF file (as
    // Git for Windows checks text out by default).
    let stylua = repo_file("tools/plugin-toolchain/stylua.toml");
    assert!(stylua.contains("line_endings = \"Unix\""), "{stylua}");
    let attributes = repo_file(".gitattributes");
    assert!(
        attributes.lines().any(|line| line == "*.luau text eol=lf"),
        "{attributes}"
    );
}

#[test]
fn a_changed_config_is_replaced_whole() {
    let home = tempfile::tempdir().unwrap();
    let tools = home.path().join("tools");
    fs::create_dir_all(&tools).unwrap();
    fs::write(tools.join("selene.toml"), "std = \"old\"\n").unwrap();
    write_configs(home.path()).unwrap();
    let selene = fs::read_to_string(tools.join("selene.toml")).unwrap();
    assert!(selene.contains("std = \"h7\""), "{selene}");
    let mut names: Vec<String> = (fs::read_dir(&tools).unwrap())
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [
            "h7.yml",
            "h7test.yml",
            "selene-tests.toml",
            "selene.toml",
            "stylua.toml"
        ]
    );
}

/// Every pinned archive, for every platform, downloads from its real URL
/// and matches its hash: a hash does not depend on the host. It downloads
/// from GitHub, so it runs only with `H7_NETWORK_TESTS=1`.
#[test]
fn every_pinned_archive_matches_its_hash() {
    if std::env::var_os("H7_NETWORK_TESTS").is_none_or(|v| v != "1") {
        eprintln!("skipped: set H7_NETWORK_TESTS=1 to download every pinned archive");
        return;
    }
    let mut archives = BTreeMap::new();
    for (tool, spec) in &pinned().tools {
        for (platform, build) in &spec.builds {
            let archive = (archives.entry(build.url.clone()))
                .or_insert_with(|| download(&build.url).unwrap());
            assert_eq!(
                sha256(archive),
                build.sha256,
                "{tool} on {platform}: {}",
                build.url
            );
            // The binary H7 keeps is at the archive's root, named as the
            // platform names executables.
            let exe = if platform.starts_with("windows") {
                ".exe"
            } else {
                ""
            };
            let binary = extract(archive, &format!("{tool}{exe}"));
            assert!(
                binary.is_ok_and(|binary| !binary.is_empty()),
                "{tool} on {platform}: {}",
                build.url
            );
        }
    }
    assert!(archives.len() >= 14, "{:?}", archives.keys());
}

/// Every pinned tool built for this platform downloads from its real URL,
/// matches its hash and starts here: `h7-server plugin tools` end to end.
/// It downloads from GitHub, so it runs only with `H7_NETWORK_TESTS=1`.
#[test]
fn the_pinned_tools_download_and_start_here() {
    if std::env::var_os("H7_NETWORK_TESTS").is_none_or(|v| v != "1") {
        eprintln!("skipped: set H7_NETWORK_TESTS=1 to download and run the pinned tools");
        return;
    }
    let chain = pinned();
    if chain.check_ready(&platform()).is_err() {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let lines = run(&chain, home.path(), None, |tool, path| {
        chain.runs(tool, path)
    })
    .unwrap();
    let built = (chain.tools.values())
        .filter(|spec| spec.builds.contains_key(&platform()))
        .count();
    assert_eq!(lines.len(), chain.tools.len(), "{lines:?}");
    for (tool, spec) in &chain.tools {
        if spec.builds.contains_key(&platform()) {
            let path = installed_at(home.path(), &chain, tool);
            assert!(
                lines.contains(&format!("{tool}: {}", path.display())),
                "{tool}: {lines:?}"
            );
        }
    }
    assert!(built >= CHECK_TOOLS.len());
}

/// H7's selene config, run by the pinned selene: what the plugin sandbox
/// lacks is refused, and plain H7 code passes. It downloads selene from
/// GitHub, so it runs only with `H7_NETWORK_TESTS=1`.
#[test]
fn the_pinned_selene_refuses_what_the_sandbox_lacks() {
    if std::env::var_os("H7_NETWORK_TESTS").is_none_or(|v| v != "1") {
        eprintln!("skipped: set H7_NETWORK_TESTS=1 to download and run selene");
        return;
    }
    let chain = pinned();
    if !chain.tools["selene"].builds.contains_key(&platform()) {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let selene = chain.ensure(home.path(), "selene").unwrap();
    write_configs(home.path()).unwrap();
    let tools = home.path().join("tools");
    let lint_with = |config: &str, code: &str| {
        fs::write(tools.join("check.luau"), code).unwrap();
        let out = Command::new(&selene)
            .args(["--config", config])
            .args(["--display-style", "quiet", "--no-summary", "check.luau"])
            .current_dir(&tools)
            .output()
            .unwrap();
        (
            out.status.success(),
            String::from_utf8_lossy(&out.stdout).into_owned(),
        )
    };
    let lint = |code: &str| lint_with("selene.toml", code);

    // A spec (as samples/git/tests/segment.spec.luau): the test harness's
    // globals pass with selene-tests.toml, and only there.
    let spec = "--!strict\nbeforeEach(function() end)\ndescribe(\"parts\", function()\n\tit(\"works\", function()\n\t\tlocal h = H7Test.new()\n\t\texpect(h):toBeTruthy()\n\tend)\nend)\n";
    let (ok, text) = lint_with("selene-tests.toml", spec);
    assert!(ok, "{text}");
    let (ok, text) = lint(spec);
    assert!(
        !ok && text.contains("`describe`") && text.contains("`H7Test`"),
        "{text}"
    );
    let (ok, text) = lint_with("selene-tests.toml", "print(io.open(\"x\"))\n");
    assert!(!ok && text.contains("`io`"), "{text}");
    // expect takes a call's values (only the first counts).
    let (ok, text) = lint_with(
        "selene-tests.toml",
        "--!strict\nexpect(string.find(\"ab\", \"b\")):toBeTruthy()\nexpect(1, 2):toBe(1)\n",
    );
    assert!(ok, "{text}");

    // Luau's escapes and assert without a message are valid Luau.
    for config in ["selene.toml", "selene-tests.toml"] {
        let (ok, text) = lint_with(
            config,
            "--!strict\nlocal s = \"\\u{A0}\\z\n  x\"\nassert(s)\nassert(s, \"why\")\n",
        );
        assert!(ok, "{config}: {text}");
    }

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
        ("counter = 1\nprint(counter)\n", "`counter`"),
        ("_counter = 1\nprint(_counter)\n", "`_counter`"),
        ("local unused = 1\n", "unused"),
    ] {
        let (ok, text) = lint(code);
        assert!(!ok && text.contains(named), "{code}: {text}");
    }
}

/// H7's StyLua config, run by the pinned StyLua on typed Luau: tabs,
/// double quotes and call parentheses, and LF only. It downloads StyLua
/// from GitHub, so it runs only with `H7_NETWORK_TESTS=1`.
#[test]
fn the_pinned_stylua_formats_with_h7s_config() {
    if std::env::var_os("H7_NETWORK_TESTS").is_none_or(|v| v != "1") {
        eprintln!("skipped: set H7_NETWORK_TESTS=1 to download and run StyLua");
        return;
    }
    let chain = pinned();
    if !chain.tools["stylua"].builds.contains_key(&platform()) {
        return;
    }
    let home = tempfile::tempdir().unwrap();
    let stylua = chain.ensure(home.path(), "stylua").unwrap();
    write_configs(home.path()).unwrap();
    let tools = home.path().join("tools");
    let style = |args: &[&str], code: &str| {
        fs::write(tools.join("check.luau"), code).unwrap();
        let out = Command::new(&stylua)
            .args(["--config-path", "stylua.toml"])
            .args(args)
            .arg("check.luau")
            .current_dir(&tools)
            .output()
            .unwrap();
        let text = fs::read_to_string(tools.join("check.luau")).unwrap();
        (out.status.success(), text)
    };

    let raw = "--!strict\ntype Point = { x: number, y: number }\nlocal function add(a: Point, b: Point): Point\n    return { x = a.x + b.x, y = a.y + b.y }\nend\nlocal name: string = 'h7'\nprint(add({ x = 1, y = 2 }, { x = 3, y = 4 }).x, name)\nprint \"bare\"\n";
    let formatted = "--!strict\ntype Point = { x: number, y: number }\nlocal function add(a: Point, b: Point): Point\n\treturn { x = a.x + b.x, y = a.y + b.y }\nend\nlocal name: string = \"h7\"\nprint(add({ x = 1, y = 2 }, { x = 3, y = 4 }).x, name)\nprint(\"bare\")\n";
    assert!(!style(&["--check"], raw).0);
    assert_eq!(style(&[], raw), (true, formatted.to_string()));
    assert!(style(&["--check"], formatted).0);
    // The same code with CRLF fails the check: `h7 plugin check` must give
    // StyLua LF.
    assert!(!style(&["--check"], &formatted.replace('\n', "\r\n")).0);
}

#[test]
fn zip_reading_refuses_garbage() {
    assert!(extract(b"not a zip", "x").is_err());
    let zip = zip_of(&[("x", b"data")]);
    assert_eq!(extract(&zip, "x").unwrap(), b"data");
    assert!(extract(&zip[..zip.len() - 30], "x").is_err());
}

#[test]
fn installed_is_the_pinned_build_only_while_it_is_intact() {
    let chain = offline_chain(&["selene"]);
    let home = tempfile::tempdir().unwrap();
    let dir = tempfile::tempdir().unwrap();
    assert_eq!(chain.installed(home.path(), "selene"), None);
    // Another version's folder is not the pinned build.
    let other = home.path().join("tools").join("selene-99.0.0-x-aa");
    fs::create_dir_all(&other).unwrap();
    fs::write(
        other.join(format!("selene{}", std::env::consts::EXE_SUFFIX)),
        "x",
    )
    .unwrap();
    assert_eq!(chain.installed(home.path(), "selene"), None);
    fs::write(dir.path().join("selene.zip"), archive_of("selene")).unwrap();
    chain.install_offline(home.path(), dir.path()).unwrap();
    let path = installed_at(home.path(), &chain, "selene");
    assert_eq!(chain.installed(home.path(), "selene"), Some(path.clone()));
    // Changed since its install: not run.
    fs::write(&path, "changed").unwrap();
    assert_eq!(chain.installed(home.path(), "selene"), None);
    assert_eq!(chain.installed(home.path(), "not-a-tool"), None);
}
