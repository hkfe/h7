//! Network hosts and storage sizes, as `docs/plugins/contract.md` defines
//! them.

/// A `hosts` entry, normalized: lowercased, without a trailing dot.
///
/// - a bare host, `api.github.com` (https on port 443);
/// - a subdomain wildcard, `*.example.com` (not `example.com` itself);
/// - a full origin, `http://localhost:8080`: that scheme, host and port.
///
/// Refused: `*`, a path, query, fragment or user part, a scheme other than
/// http and https, and a wildcard anywhere but the whole first label.
pub fn normalize_host(entry: &str) -> Result<String, String> {
    let lower = entry.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return Err("an empty host".to_string());
    }
    if let Some((scheme, rest)) = lower.split_once("://") {
        if scheme != "http" && scheme != "https" {
            return Err(format!(
                "{entry:?}: only http and https origins are allowed"
            ));
        }
        if rest.contains(['/', '?', '#', '@']) {
            return Err(format!(
                "{entry:?}: an origin has no path, query or user part"
            ));
        }
        let (host, port) =
            split_port(rest).ok_or_else(|| format!("{entry:?}: not a valid port"))?;
        if host.contains('*') {
            return Err(format!("{entry:?}: an origin cannot have a wildcard"));
        }
        let host = check_name(host, entry)?;
        return Ok(match port {
            Some(port) => format!("{scheme}://{host}:{port}"),
            None => format!("{scheme}://{host}"),
        });
    }
    if lower.contains(['/', '?', '#', '@', ':']) {
        return Err(format!(
            "{entry:?}: a host has no scheme, port, path or user part; use a full origin such as https://host:port"
        ));
    }
    if lower == "*" {
        return Err("\"*\" would allow every host; list the hosts".to_string());
    }
    if let Some(rest) = lower.strip_prefix("*.") {
        if rest.contains('*') {
            return Err(format!(
                "{entry:?}: a wildcard may only be the whole first label"
            ));
        }
        let rest = check_name(rest, entry)?;
        if !rest.contains('.') {
            return Err(format!(
                "{entry:?}: a wildcard needs a domain with at least two labels"
            ));
        }
        return Ok(format!("*.{rest}"));
    }
    if lower.contains('*') {
        return Err(format!(
            "{entry:?}: a wildcard may only be the whole first label"
        ));
    }
    check_name(&lower, entry)
}

fn split_port(rest: &str) -> Option<(&str, Option<u16>)> {
    if let Some(inner) = rest.strip_prefix('[') {
        // [::1]:8080
        let (host, after) = inner.split_once(']')?;
        let port = match after.strip_prefix(':') {
            Some(p) => Some(p.parse::<u16>().ok().filter(|p| *p > 0)?),
            None if after.is_empty() => None,
            None => return None,
        };
        return (!host.is_empty()).then_some((host, port));
    }
    match rest.rsplit_once(':') {
        Some((host, port)) => Some((host, Some(port.parse::<u16>().ok().filter(|p| *p > 0)?))),
        None => Some((rest, None)),
    }
}

fn check_name(host: &str, entry: &str) -> Result<String, String> {
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.contains(':') {
        // An IPv6 literal (from an origin in brackets).
        if host
            .chars()
            .all(|c| c.is_ascii_hexdigit() || c == ':' || c == '.')
        {
            return Ok(format!("[{host}]"));
        }
        return Err(format!("{entry:?}: not a valid host"));
    }
    let ok = !host.is_empty()
        && host.len() <= 253
        && host.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        });
    if ok {
        Ok(host.to_string())
    } else {
        Err(format!("{entry:?}: not a valid host"))
    }
}

/// Whether a normalized `hosts` entry is reachable under a list of
/// normalized network hosts: the same entry, or a bare host under a
/// wildcard.
pub fn host_covered(host: &str, allowed: &[String]) -> bool {
    allowed.iter().any(|a| {
        a == host
            || (a.strip_prefix("*.")).is_some_and(|domain| {
                let bare = host.strip_prefix("*.").unwrap_or(host);
                !host.contains("://")
                    && bare.len() > domain.len()
                    && bare.ends_with(domain)
                    && bare[..bare.len() - domain.len()].ends_with('.')
            })
    })
}

/// A size: digits and `B`, `KB`, `MB`, `GB` (or `KiB`, `MiB`, `GiB`), all
/// 1024-based, or an integer of bytes.
pub fn parse_size(v: &toml::Value) -> Result<u64, String> {
    match v {
        toml::Value::Integer(n) => u64::try_from(*n).map_err(|_| format!("{n} is not a size")),
        toml::Value::String(text) => {
            let digits = text.bytes().take_while(u8::is_ascii_digit).count();
            let (number, unit) = text.split_at(digits);
            let number: u64 = number
                .parse()
                .map_err(|_| format!("{text:?} is not a size such as \"16MB\""))?;
            let scale: u64 = match unit {
                "" | "B" => 1,
                "KB" | "KiB" => 1 << 10,
                "MB" | "MiB" => 1 << 20,
                "GB" | "GiB" => 1 << 30,
                _ => return Err(format!("{text:?} is not a size such as \"16MB\"")),
            };
            number
                .checked_mul(scale)
                .ok_or_else(|| format!("{text:?} is too large"))
        }
        other => Err(format!("{other} is not a size such as \"16MB\"")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts() {
        assert_eq!(normalize_host("API.GitHub.com.").unwrap(), "api.github.com");
        assert_eq!(normalize_host("*.Example.com").unwrap(), "*.example.com");
        assert_eq!(
            normalize_host("http://localhost:8080").unwrap(),
            "http://localhost:8080"
        );
        assert_eq!(
            normalize_host("https://10.0.0.5:8443").unwrap(),
            "https://10.0.0.5:8443"
        );
        assert_eq!(
            normalize_host("http://[::1]:80").unwrap(),
            "http://[::1]:80"
        );
        for bad in [
            "*",
            "",
            "https://a.com/x",
            "ftp://a.com",
            "a.*.com",
            "*.com",
            "user@a.com",
            "a.com:80",
            "https://a.com:0",
            "https://*.a.com",
            "a_b.com",
            "-a.com",
        ] {
            assert!(normalize_host(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn covered() {
        let allowed = vec!["api.github.com".to_string(), "*.example.com".to_string()];
        assert!(host_covered("api.github.com", &allowed));
        assert!(host_covered("a.example.com", &allowed));
        assert!(host_covered("*.b.example.com", &allowed));
        assert!(!host_covered("example.com", &allowed));
        assert!(!host_covered("badexample.com", &allowed));
        assert!(!host_covered("api.gitlab.com", &allowed));
    }

    #[test]
    fn sizes() {
        assert_eq!(
            parse_size(&toml::Value::String("16MB".into())).unwrap(),
            16 << 20
        );
        assert_eq!(
            parse_size(&toml::Value::String("2GiB".into())).unwrap(),
            2 << 30
        );
        assert_eq!(parse_size(&toml::Value::String("10".into())).unwrap(), 10);
        assert_eq!(parse_size(&toml::Value::Integer(5)).unwrap(), 5);
        assert!(parse_size(&toml::Value::String("16 MB".into())).is_err());
        assert!(parse_size(&toml::Value::String("MB".into())).is_err());
        assert!(parse_size(&toml::Value::Integer(-1)).is_err());
    }
}
