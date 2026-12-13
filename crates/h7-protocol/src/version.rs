//! `MAJOR.MINOR.PATCH` versions of plugins and the requirements `[dependencies]` states.
//! Pre-release and build suffixes are not supported: plugin versions are plain.

use std::fmt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

fn number(part: &str, text: &str) -> Result<u64, String> {
    let digits = !part.is_empty() && part.bytes().all(|b| b.is_ascii_digit());
    if !digits || (part.len() > 1 && part.starts_with('0')) {
        return Err(format!("version {text:?} is not MAJOR.MINOR.PATCH"));
    }
    part.parse()
        .map_err(|_| format!("version {text:?} has a number that is too large"))
}

impl Version {
    pub const ZERO: Version = Version {
        major: 0,
        minor: 0,
        patch: 0,
    };

    pub fn parse(text: &str) -> Result<Version, String> {
        let parts: Vec<&str> = text.split('.').collect();
        let [major, minor, patch] = parts.as_slice() else {
            return Err(format!("version {text:?} is not MAJOR.MINOR.PATCH"));
        };
        Ok(Version {
            major: number(major, text)?,
            minor: number(minor, text)?,
            patch: number(patch, text)?,
        })
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Op {
    Caret,
    Tilde,
    Exact,
    AtLeast,
    Any,
}

/// One requirement: `^1.2`, `~1.2.3`, `=1.2.3`, `>=1.0.0`, `*`, or a bare version (caret).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VersionReq {
    op: Op,
    base: Version,
    /// How many of MAJOR.MINOR.PATCH were written (1 to 3).
    parts: u8,
    text: String,
}

impl VersionReq {
    pub fn parse(text: &str) -> Result<VersionReq, String> {
        let trimmed = text.trim();
        let bad =
            || format!("version requirement {text:?} is not ^x.y.z, ~x.y.z, =x.y.z, >=x.y.z or *");
        if trimmed == "*" {
            return Ok(VersionReq {
                op: Op::Any,
                base: Version::ZERO,
                parts: 0,
                text: "*".into(),
            });
        }
        let (op, rest) = if let Some(rest) = trimmed.strip_prefix(">=") {
            (Op::AtLeast, rest)
        } else if let Some(rest) = trimmed.strip_prefix('^') {
            (Op::Caret, rest)
        } else if let Some(rest) = trimmed.strip_prefix('~') {
            (Op::Tilde, rest)
        } else if let Some(rest) = trimmed.strip_prefix('=') {
            (Op::Exact, rest)
        } else {
            (Op::Caret, trimmed)
        };
        let numbers: Vec<&str> = rest.split('.').collect();
        if numbers.is_empty() || numbers.len() > 3 {
            return Err(bad());
        }
        let mut values = [0u64; 3];
        for (i, part) in numbers.iter().enumerate() {
            values[i] = number(part, text).map_err(|_| bad())?;
        }
        let parts = numbers.len() as u8;
        if op == Op::AtLeast && parts != 3 {
            return Err(bad());
        }
        Ok(VersionReq {
            op,
            base: Version {
                major: values[0],
                minor: values[1],
                patch: values[2],
            },
            parts,
            text: trimmed.to_owned(),
        })
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }

    pub fn matches(&self, version: &Version) -> bool {
        let base = self.base;
        // The first version past the range; `None` when it would overflow (no upper bound).
        let bump = |major: u64, minor: u64, patch: u64| Version {
            major,
            minor,
            patch,
        };
        let upper = match self.op {
            Op::Any => return true,
            Op::AtLeast => return *version >= base,
            Op::Exact => {
                return match self.parts {
                    1 => version.major == base.major,
                    2 => (version.major, version.minor) == (base.major, base.minor),
                    _ => *version == base,
                };
            }
            Op::Tilde if self.parts == 1 => {
                base.major.checked_add(1).map(|major| bump(major, 0, 0))
            }
            Op::Tilde => base
                .minor
                .checked_add(1)
                .map(|minor| bump(base.major, minor, 0)),
            Op::Caret if self.parts == 1 || base.major > 0 => {
                base.major.checked_add(1).map(|major| bump(major, 0, 0))
            }
            Op::Caret if self.parts == 2 || base.minor > 0 => {
                base.minor.checked_add(1).map(|minor| bump(0, minor, 0))
            }
            Op::Caret => base.patch.checked_add(1).map(|patch| bump(0, 0, patch)),
        };
        *version >= base && upper.is_none_or(|upper| *version < upper)
    }
}

impl fmt::Display for VersionReq {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.text)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn v(text: &str) -> Version {
        Version::parse(text).unwrap()
    }

    #[test]
    fn versions_parse_print_and_order() {
        assert_eq!(
            v("1.2.3"),
            Version {
                major: 1,
                minor: 2,
                patch: 3
            }
        );
        assert_eq!(v("0.10.0").to_string(), "0.10.0");
        assert!(v("1.10.0") > v("1.9.9"));
        for bad in [
            "",
            "1",
            "1.2",
            "1.2.3.4",
            "01.2.3",
            "1.x.3",
            "-1.2.3",
            "1.2.3-beta",
            " 1.2.3",
        ] {
            assert!(Version::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn requirements_match_like_cargo() {
        let ok = |req: &str, version: &str| VersionReq::parse(req).unwrap().matches(&v(version));
        // caret, also the bare form
        assert!(
            ok("^1.2", "1.2.0")
                && ok("^1.2", "1.9.9")
                && !ok("^1.2", "2.0.0")
                && !ok("^1.2", "1.1.9")
        );
        assert!(ok("1.2.3", "1.4.0") && !ok("1.2.3", "1.2.2"));
        assert!(ok("^0.2.3", "0.2.9") && !ok("^0.2.3", "0.3.0"));
        assert!(ok("^0.0.3", "0.0.3") && !ok("^0.0.3", "0.0.4"));
        assert!(ok("^1", "1.99.0") && !ok("^1", "2.0.0"));
        assert!(ok("^0", "0.9.0") && !ok("^0", "1.0.0"));
        // tilde
        assert!(ok("~1.2.3", "1.2.9") && !ok("~1.2.3", "1.3.0") && ok("~1", "1.5.0"));
        // exact, at least, any
        assert!(ok("=1.2.3", "1.2.3") && !ok("=1.2.3", "1.2.4") && ok("=1.2", "1.2.7"));
        assert!(ok(">=1.2.0", "7.0.0") && !ok(">=1.2.0", "1.1.0"));
        assert!(ok("*", "0.0.0") && ok("*", "9.9.9"));
        assert_eq!(VersionReq::parse(" ^1.2 ").unwrap().as_str(), "^1.2");
        for bad in ["", "^", "^x", "1.2.3.4", ">1.0.0", "<2", "^1.2,<2", "1.*"] {
            assert!(VersionReq::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_largest_numbers_match_without_overflow() {
        let max = u64::MAX;
        let ok =
            |req: String, version: String| VersionReq::parse(&req).unwrap().matches(&v(&version));
        assert!(ok(format!("^{max}"), format!("{max}.5.0")));
        assert!(ok(format!("~1.{max}"), format!("1.{max}.3")));
        assert!(ok(format!("^0.0.{max}"), format!("0.0.{max}")));
        assert!(!ok(format!("^{max}"), "1.0.0".into()));
    }
}
