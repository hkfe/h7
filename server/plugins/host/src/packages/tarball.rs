//! A plugin build: a gzipped ustar archive of the plugin folder (spec
//! §9.1). Only what a plugin folder holds is read: regular files and
//! folders, with safe relative paths. Links, devices, absolute paths,
//! `..`, clutter and oversize archives are refused, so a build can only
//! ever write inside its own folder.

use std::io::Read;

/// The most an unpacked build may hold.
pub const MAX_BYTES: u64 = 32 << 20;
/// The most files a build may hold.
pub const MAX_FILES: usize = 2_000;

const BLOCK: usize = 512;

/// The files in a `.tar.gz` build, as (`/`-separated path, bytes).
pub fn unpack(gz: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut tar = Vec::new();
    (flate2::read::GzDecoder::new(gz).take(MAX_BYTES * 2))
        .read_to_end(&mut tar)
        .map_err(|e| format!("the build is not a gzip archive: {e}"))?;
    if tar.len() as u64 >= MAX_BYTES * 2 {
        return Err(format!("the build is over {} MiB", MAX_BYTES >> 20));
    }
    read_tar(&tar)
}

fn read_tar(tar: &[u8]) -> Result<Vec<(String, Vec<u8>)>, String> {
    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    // Lowercased: on a disk that ignores case, two paths that differ only
    // in case are one file.
    let mut seen = std::collections::HashSet::new();
    let mut total = 0u64;
    let mut at = 0;
    loop {
        let header = (tar.get(at..at + BLOCK)).ok_or("the build archive ends early")?;
        if header.iter().all(|b| *b == 0) {
            return Ok(files);
        }
        check_sum(header)?;
        let path = path_of(header)?;
        let size = octal(&header[124..136]).ok_or("a size in the build archive is malformed")?;
        let kind = header[156];
        at += BLOCK;
        let padded = size.div_ceil(BLOCK as u64) * BLOCK as u64;
        let end = (at as u64)
            .checked_add(padded)
            .ok_or("the build archive is malformed")?;
        if end > tar.len() as u64 {
            return Err("the build archive ends early".into());
        }
        match kind {
            b'0' | 0 => {
                let rel = safe(&path)?;
                total += size;
                if total > MAX_BYTES {
                    return Err(format!("the build is over {} MiB", MAX_BYTES >> 20));
                }
                if files.len() >= MAX_FILES {
                    return Err(format!("the build has over {MAX_FILES} files"));
                }
                if !seen.insert(rel.to_lowercase()) {
                    return Err(format!("the build lists {rel} twice"));
                }
                let bytes = tar[at..at + size as usize].to_vec();
                source_text(&rel, &bytes)?;
                files.push((rel, bytes));
            }
            b'5' => {
                safe(path.trim_end_matches('/'))?;
            }
            other => {
                return Err(format!(
                    "the build holds {path}, which is not a file or a folder (type {:?})",
                    other as char
                ));
            }
        }
        at = end as usize;
    }
}

/// The header's checksum: the bytes summed with the checksum field read
/// as spaces.
fn check_sum(header: &[u8]) -> Result<(), String> {
    let want = octal(&header[148..156]).ok_or("a checksum in the build archive is malformed")?;
    let sum: u64 = (header.iter().enumerate())
        .map(|(i, b)| {
            if (148..156).contains(&i) {
                32
            } else {
                u64::from(*b)
            }
        })
        .sum();
    if sum != want {
        return Err("a header in the build archive is damaged".into());
    }
    Ok(())
}

/// The entry's path: ustar's prefix, then its name.
fn path_of(header: &[u8]) -> Result<String, String> {
    let text = |bytes: &[u8]| {
        let end = bytes.iter().position(|b| *b == 0).unwrap_or(bytes.len());
        String::from_utf8(bytes[..end].to_vec()).map_err(|_| "a path in the build is not UTF-8")
    };
    let name = text(&header[0..100])?;
    let prefix = if &header[257..262] == b"ustar" {
        text(&header[345..500])?
    } else {
        String::new()
    };
    Ok(if prefix.is_empty() {
        name
    } else {
        format!("{prefix}/{name}")
    })
}

fn octal(field: &[u8]) -> Option<u64> {
    let text = std::str::from_utf8(field).ok()?;
    let text = text.trim_matches(|c: char| c == '\0' || c == ' ');
    if text.is_empty() {
        return Some(0);
    }
    u64::from_str_radix(text, 8).ok()
}

/// A `.luau` file must be source text: UTF-8 that does not start like
/// Luau bytecode (a first byte below tab, after a BOM). Luau does not
/// verify bytecode, so the loaders only ever read text; a build that
/// holds anything else is refused before it is installed.
fn source_text(rel: &str, bytes: &[u8]) -> Result<(), String> {
    if !rel.ends_with(".luau") {
        return Ok(());
    }
    let text = std::str::from_utf8(bytes)
        .map_err(|_| format!("{rel} is not UTF-8 text: a .luau file is source code"))?;
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    if text.bytes().next().is_some_and(|b| b < b'\t') {
        return Err(format!(
            "{rel} starts like Luau bytecode: a .luau file is source code"
        ));
    }
    Ok(())
}

/// `path` if it is a plain relative path inside the plugin folder that is
/// not clutter.
fn safe(path: &str) -> Result<String, String> {
    let path = path.strip_prefix("./").unwrap_or(path);
    let refused = || {
        Err(format!(
            "the build holds a path H7 will not write: {path:?}"
        ))
    };
    if path.is_empty() || path.starts_with('/') || path.contains('\\') || path.contains(':') {
        return refused();
    }
    if (path.split('/')).any(|part| part.is_empty() || part == "." || part == "..") {
        return refused();
    }
    if clutter(path) || path.split('/').any(windows_alias) {
        return refused();
    }
    Ok(path.to_string())
}

/// Whether a file at `rel` (`/`-separated) is clutter, not plugin code:
/// under a hidden or generated folder, hidden itself (`.DS_Store`,
/// `.init.luau.swp`), `Thumbs.db`, `desktop.ini` or a backup
/// (`init.luau~`). The registry refuses such files, so no plugin has one.
/// Was 0.5's `seed::clutter`.
fn clutter(rel: &str) -> bool {
    rel.split('/').any(|part| {
        let lower = part.to_ascii_lowercase();
        part.starts_with('.')
            || part.ends_with('~')
            || matches!(lower.as_str(), "thumbs.db" | "desktop.ini" | "__pycache__")
    })
}

/// A name Windows reads as another: it drops a trailing dot or space, and
/// `con`, `nul.luau`, `com1` and the like are devices, not files.
fn windows_alias(part: &str) -> bool {
    if part.ends_with('.') || part.ends_with(' ') {
        return true;
    }
    let stem = part.split('.').next().unwrap_or(part);
    let stem = stem.trim_end_matches(' ').to_ascii_lowercase();
    let numbered = |prefix: &str| {
        stem.strip_prefix(prefix)
            .is_some_and(|n| n.len() == 1 && matches!(n.as_bytes()[0], b'1'..=b'9'))
    };
    matches!(
        stem.as_str(),
        "con" | "prn" | "aux" | "nul" | "conin$" | "conout$"
    ) || numbered("com")
        || numbered("lpt")
}

/// A `.tar.gz` of `files`, in the order given, as `h7 plugin pack`
/// writes it: every header the same but for path and size (mode 0644,
/// owner 0, time 0), and a gzip header with no time or name, so the same
/// files give the same bytes on every machine. Paths are not checked:
/// the caller gives safe ones of at most 100 bytes.
pub fn pack(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut tar = Vec::new();
    for (path, bytes) in files {
        tar.extend(header(path, bytes.len() as u64, b'0'));
        tar.extend_from_slice(bytes);
        tar.resize(tar.len().div_ceil(BLOCK) * BLOCK, 0);
    }
    tar.extend([0u8; BLOCK * 2]);
    gzip(&tar)
}

/// A ustar header for `path` (at most 100 bytes).
pub fn header(path: &str, size: u64, kind: u8) -> [u8; BLOCK] {
    let mut h = [0u8; BLOCK];
    h[..path.len()].copy_from_slice(path.as_bytes());
    h[100..107].copy_from_slice(b"0000644");
    h[108..115].copy_from_slice(b"0000000");
    h[116..123].copy_from_slice(b"0000000");
    h[124..135].copy_from_slice(format!("{size:011o}").as_bytes());
    h[136..147].copy_from_slice(b"00000000000");
    h[156] = kind;
    h[257..263].copy_from_slice(b"ustar\0");
    h[263..265].copy_from_slice(b"00");
    h[148..156].copy_from_slice(b"        ");
    let sum: u32 = h.iter().map(|b| u32::from(*b)).sum();
    h[148..155].copy_from_slice(format!("{sum:06o}\0").as_bytes());
    h
}

/// `bytes` gzipped at the best level, with time 0 and OS "unknown" in
/// the header.
pub fn gzip(bytes: &[u8]) -> Vec<u8> {
    use std::io::Write;
    let builder = flate2::GzBuilder::new().mtime(0).operating_system(255);
    let mut gz = builder.write(Vec::new(), flate2::Compression::best());
    gz.write_all(bytes).unwrap_or_default();
    gz.finish().unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn files_round_trip() {
        let gz = pack(&[
            ("plugin.toml", b"name = 'a'"),
            ("src/init.luau", b"return {}"),
        ]);
        let files = unpack(&gz).unwrap();
        assert_eq!(
            files,
            [
                ("plugin.toml".to_string(), b"name = 'a'".to_vec()),
                ("src/init.luau".to_string(), b"return {}".to_vec()),
            ]
        );
    }

    #[test]
    fn unsafe_paths_are_refused() {
        for path in [
            "../x",
            "/etc/x",
            "a/../../x",
            "C:/x",
            "a\\b",
            ".git/config",
            "a//b",
            "con",
            "src/nul.luau",
            "AUX.txt",
            "src/com1",
            "lpt9.luau",
            "src/init.luau.",
            "src/init.luau ",
            "dir./x",
        ] {
            let err = unpack(&pack(&[(path, b"x")])).unwrap_err();
            assert!(err.contains("will not write"), "{path}: {err}");
        }
    }

    #[test]
    fn names_near_windows_devices_are_kept() {
        for path in [
            "console.luau",
            "src/com10.luau",
            "nullable.luau",
            "lpt.luau",
        ] {
            assert!(unpack(&pack(&[(path, b"x")])).is_ok(), "{path}");
        }
    }

    #[test]
    fn a_path_listed_twice_in_any_case_is_refused() {
        for (a, b) in [("src/a.luau", "src/a.luau"), ("src/a.luau", "SRC/A.luau")] {
            let err = unpack(&pack(&[(a, b"1"), (b, b"2")])).unwrap_err();
            assert!(err.contains("twice"), "{b}: {err}");
        }
    }

    #[test]
    fn a_luau_file_that_is_not_source_text_is_refused() {
        for (path, bytes) in [
            ("src/init.luau", &b"\x00message from a fake chunk"[..]),
            ("src/m.luau", b"\x06\x03\x01"),
            ("src/m.luau", b"\xef\xbb\xbf\x01x"),
            ("tests/a.spec.luau", b"\xff\xfe"),
        ] {
            let err = unpack(&pack(&[(path, bytes)])).unwrap_err();
            assert!(
                err.starts_with(path) && err.contains("source code"),
                "{path}: {err}"
            );
        }
        // Source text, with a BOM or tabs, and bytes in other files, are kept.
        for (path, bytes) in [
            ("src/init.luau", &b"\xef\xbb\xbfreturn {}"[..]),
            ("src/m.luau", b"\treturn 1"),
            ("src/empty.luau", b""),
            ("assets/shot.png", b"\x00\x01\x02"),
        ] {
            assert!(unpack(&pack(&[(path, bytes)])).is_ok(), "{path}");
        }
    }

    #[test]
    fn links_and_damage_are_refused() {
        let mut tar = header("link", 0, b'2').to_vec();
        tar.extend([0u8; BLOCK * 2]);
        assert!(unpack(&gzip(&tar)).unwrap_err().contains("not a file"));
        let mut tar = header("a", 0, b'0').to_vec();
        tar[0] = b'b';
        tar.extend([0u8; BLOCK * 2]);
        assert!(unpack(&gzip(&tar)).unwrap_err().contains("damaged"));
        assert!(unpack(b"not gzip").unwrap_err().contains("gzip"));
        let mut tar = header("a", 10, b'0').to_vec();
        tar.extend([0u8; 4]);
        assert!(unpack(&gzip(&tar)).unwrap_err().contains("ends early"));
    }
}
