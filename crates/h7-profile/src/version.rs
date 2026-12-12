//! `MAJOR.MINOR.PATCH` versions, compared numerically. No pre-releases.

use std::fmt;
use std::str::FromStr;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
}

impl FromStr for Version {
    type Err = String;

    fn from_str(text: &str) -> Result<Self, String> {
        let number = |part: &str| {
            (!part.is_empty() && part.bytes().all(|b| b.is_ascii_digit()))
                .then(|| part.parse::<u64>().ok())
                .flatten()
        };
        let parts: Vec<&str> = text.split('.').collect();
        if let &[major, minor, patch] = parts.as_slice()
            && let (Some(major), Some(minor), Some(patch)) =
                (number(major), number(minor), number(patch))
        {
            return Ok(Version {
                major,
                minor,
                patch,
            });
        }
        Err(format!("{text:?} is not a MAJOR.MINOR.PATCH version"))
    }
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// This build's version (all crates share the workspace version).
pub fn h7_version() -> Version {
    env!("CARGO_PKG_VERSION").parse().unwrap_or(Version {
        major: 0,
        minor: 0,
        patch: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_orders_and_prints() {
        let v: Version = "1.10.2".parse().unwrap();
        assert_eq!(
            v,
            Version {
                major: 1,
                minor: 10,
                patch: 2
            }
        );
        assert_eq!(v.to_string(), "1.10.2");
        assert!("1.9.9".parse::<Version>().unwrap() < v);
        for bad in [
            "1.2",
            "1.2.3.4",
            "1.2.x",
            "v1.2.3",
            "1..3",
            "1.2.3-rc1",
            "",
            "+1.2.3",
        ] {
            assert!(bad.parse::<Version>().is_err(), "{bad:?}");
        }
        assert_eq!(h7_version().to_string(), env!("CARGO_PKG_VERSION"));
    }
}
