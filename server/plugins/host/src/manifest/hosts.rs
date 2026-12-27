//! Network hosts and storage sizes, as `docs/plugins/contract.md` defines
//! them.

use std::net::{Ipv4Addr, Ipv6Addr};

/// A `hosts` entry, normalized: lowercased, without a trailing dot.
///
/// - a bare host, `api.github.com` (https on port 443);
/// - a subdomain wildcard, `*.example.com` (not `example.com` itself);
/// - a full origin, `http://localhost:8080`: that scheme, host and port.
///
/// Loopback, private and IP-literal targets are reachable only through a
/// full origin. Refused: `*`, a path, query, fragment or user part, a
/// scheme other than http and https, and a wildcard anywhere but the whole
/// first label.
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
pub fn normalize_host(entry: &str) -> Result<String, String> {
    let lower = entry.trim().to_ascii_lowercase();
    if lower.is_empty() {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err("an empty host".to_string());
    }
    if let Some((scheme, rest)) = lower.split_once("://") {
        if scheme != "http" && scheme != "https" {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            return Err(format!(
                "{entry:?}: only http and https origins are allowed"
            ));
        }
        if rest.contains(['/', '?', '#', '@']) {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            return Err(format!(
                "{entry:?}: an origin has no path, query or user part"
            ));
        }
        let (host, port) =
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            split_port(rest).ok_or_else(|| format!("{entry:?}: not a valid port"))?;
        if host.contains('*') {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            return Err(format!("{entry:?}: an origin cannot have a wildcard"));
        }
        let host = check_name(host, entry, true)?;
        return Ok(match port {
            Some(port) => format!("{scheme}://{host}:{port}"),
            None => format!("{scheme}://{host}"),
        });
    }
    if lower.contains(['/', '?', '#', '@', ':', '[', ']']) {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err(format!(
            "{entry:?}: a host has no scheme, port, path or user part; use a full origin such as https://host:port"
        ));
    }
    if lower == "*" {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err("\"*\" would allow every host; list the hosts".to_string());
    }
    if let Some(rest) = lower.strip_prefix("*.") {
        if rest.contains('*') {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            return Err(format!(
                "{entry:?}: a wildcard may only be the whole first label"
            ));
        }
        let rest = check_name(rest, entry, false)?;
        if !rest.contains('.') {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            return Err(format!(
                "{entry:?}: a wildcard needs a domain with at least two labels"
            ));
        }
        return Ok(format!("*.{rest}"));
    }
    if lower.contains('*') {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        return Err(format!(
            "{entry:?}: a wildcard may only be the whole first label"
        ));
    }
    check_name(&lower, entry, false)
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
        return (host.parse::<Ipv6Addr>().is_ok()).then_some((host, port));
    }
    match rest.rsplit_once(':') {
        Some((host, port)) => Some((host, Some(port.parse::<u16>().ok().filter(|p| *p > 0)?))),
        None => Some((rest, None)),
    }
}

/// Whether a (lowercase) host is an IP literal or a loopback name: only a
/// full origin may name one.
fn is_local_or_ip(host: &str) -> bool {
    host.parse::<Ipv4Addr>().is_ok()
        || host.parse::<Ipv6Addr>().is_ok()
        || host == "localhost"
        || host.ends_with(".localhost")
        || host
            .split('.')
            .next_back()
            .is_some_and(|tld| tld.bytes().all(|b| b.is_ascii_digit()))
}

/// A host name: labels of letters, digits and dashes. `origin`: an IP
/// literal or a loopback name is allowed (IPv6 in brackets).
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
fn check_name(host: &str, entry: &str, origin: bool) -> Result<String, String> {
    let host = host.strip_suffix('.').unwrap_or(host);
    if host.contains(':') {
        return match host.parse::<Ipv6Addr>() {
            Ok(ip) if origin => Ok(format!("[{ip}]")),
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            _ => Err(format!("{entry:?}: not a valid host")),
        };
    }
    if is_local_or_ip(host) {
        if !origin {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            return Err(format!(
                "{entry:?}: loopback and IP-literal hosts need a full origin, such as http://{host}:8080"
            ));
        }
        if host.bytes().all(|b| b.is_ascii_digit() || b == b'.')
            && host.parse::<Ipv4Addr>().is_err()
        {
            // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
            return Err(format!("{entry:?}: not a valid address"));
        }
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
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        Err(format!("{entry:?}: not a valid host"))
    }
}

/// What a normalized entry reaches: `(scheme, host, port)`, the host
/// starting with `*.` for a wildcard.
fn scope(entry: &str) -> (&str, &str, u16) {
    match entry.split_once("://") {
        Some((scheme, rest)) => {
            let default = if scheme == "http" { 80 } else { 443 };
            let (host, port) = split_port(rest).unwrap_or((rest, None));
            let host = if rest.starts_with('[') {
                &rest[..rest.find(']').map_or(rest.len(), |i| i + 1)]
            } else {
                host
            };
            (scheme, host, port.unwrap_or(default))
        }
        None => ("https", entry, 443),
    }
}

/// Whether a normalized `hosts` entry is reachable under a list of
/// normalized network hosts: the same scheme, host and port, or a name
/// under a wildcard (https, port 443; never an IP literal).
pub fn host_covered(host: &str, allowed: &[String]) -> bool {
    let (scheme, name, port) = scope(host);
    allowed.iter().any(|a| {
        let (a_scheme, a_name, a_port) = scope(a);
        if (scheme, port) != (a_scheme, a_port) {
            return false;
        }
        if name == a_name {
            return true;
        }
        match a_name.strip_prefix("*.") {
            Some(domain) => {
                let bare = name.strip_prefix("*.").unwrap_or(name);
                !is_local_or_ip(bare)
                    && bare.len() > domain.len() + 1
                    && bare.ends_with(&format!(".{domain}"))
            }
            None => false,
        }
    })
}

/// A size: digits and a unit, `B`, `KB`, `MB` or `GB` (also `KiB`, `MiB`,
/// `GiB`), all 1024-based; or an integer of bytes.
// h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
pub fn parse_size(v: &toml::Value) -> Result<u64, String> {
    match v {
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
        toml::Value::Integer(n) => u64::try_from(*n).map_err(|_| format!("{n} is not a size")),
        toml::Value::String(text) => {
            let digits = text.bytes().take_while(u8::is_ascii_digit).count();
            let (number, unit) = text.split_at(digits);
            let number: u64 = number
                .parse()
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                .map_err(|_| format!("{text:?} is not a size such as \"16MB\""))?;
            let scale: u64 = match unit {
                "B" => 1,
                "KB" | "KiB" => 1 << 10,
                "MB" | "MiB" => 1 << 20,
                "GB" | "GiB" => 1 << 30,
                _ => {
                    // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                    return Err(format!(
                        "{text:?} is not a size such as \"16MB\" (a unit is needed in text)"
                    ));
                }
            };
            number
                .checked_mul(scale)
                // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
                .ok_or_else(|| format!("{text:?} is too large"))
        }
        // h7-lint: allow(plain-error) ported 0.5 checker: the text is the Problem message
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
            "127.0.0.1",
            "localhost",
            "10.0.0.5",
            "a.localhost",
            "*.0.0.1",
            "::1",
            "http://[::::]",
            "http://[zz]:80",
            "http://999.1.1.1",
        ] {
            assert!(normalize_host(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn covered() {
        let allowed = vec![
            "api.github.com".to_string(),
            "*.example.com".to_string(),
            "http://localhost:8080".to_string(),
        ];
        assert!(host_covered("api.github.com", &allowed));
        assert!(host_covered("https://api.github.com", &allowed));
        assert!(host_covered("https://api.github.com:443", &allowed));
        assert!(!host_covered("http://api.github.com", &allowed));
        assert!(!host_covered("https://api.github.com:8443", &allowed));
        assert!(host_covered("a.example.com", &allowed));
        assert!(host_covered("*.b.example.com", &allowed));
        assert!(!host_covered("example.com", &allowed));
        assert!(!host_covered("badexample.com", &allowed));
        assert!(!host_covered("api.gitlab.com", &allowed));
        assert!(host_covered("http://localhost:8080", &allowed));
        assert!(!host_covered("http://localhost:8081", &allowed));
        let wild = vec!["*.0.0.1".to_string()];
        assert!(!host_covered("https://127.0.0.1", &wild));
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
        assert_eq!(parse_size(&toml::Value::String("10B".into())).unwrap(), 10);
        assert_eq!(parse_size(&toml::Value::Integer(5)).unwrap(), 5);
        assert!(parse_size(&toml::Value::String("10".into())).is_err());
        assert!(parse_size(&toml::Value::String("16 MB".into())).is_err());
        assert!(parse_size(&toml::Value::String("MB".into())).is_err());
        assert!(parse_size(&toml::Value::Integer(-1)).is_err());
    }
}
