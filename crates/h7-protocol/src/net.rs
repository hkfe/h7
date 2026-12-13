//! The `net` permission: which hosts `h7.http` may reach, and over which scheme.
//!
//! An entry is a host name, `*.domain` or an IP literal (IPv6 in brackets), with an optional
//! `:port`. Rules no plugin can lift:
//!
//! - `https` only, except `http` to the loopback entries `localhost`, `127.0.0.1` and `[::1]`
//!   (local model and dev servers: the traffic never leaves the machine).
//! - A rule without a port matches only the scheme's default port (443, or 80 for `http`).
//! - `*.domain` matches subdomains at any depth, never the domain itself, and needs at least
//!   two labels after the `*.`.
//! - An IP is matched only by the same IP; a name never matches an IP.
//!
//! Names are ASCII only: a unicode name is written in its `xn--` form, so two spellings of one
//! name cannot hide a difference from the user who approves the list.

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostPattern {
    /// A host name, lower case.
    Exact(String),
    /// `*.domain`: the domain, lower case, without `*.`.
    Suffix(String),
    Ip(IpAddr),
}

/// One `net` entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostRule {
    pub host: HostPattern,
    pub port: Option<u16>,
}

const MAX_HOST: usize = 253;

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 63
        && label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !label.starts_with('-')
        && !label.ends_with('-')
}

fn check_hostname(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_HOST {
        return Err("the host name is empty or longer than 253 characters".into());
    }
    let labels: Vec<&str> = name.split('.').collect();
    if !labels.iter().all(|label| valid_label(label)) {
        return Err(
            "a host name is letters, digits and '-' between dots, each part at most 63 characters"
                .into(),
        );
    }
    if labels
        .last()
        .is_some_and(|label| label.bytes().all(|b| b.is_ascii_digit()))
    {
        return Err("this looks like an IP address but is not one".into());
    }
    Ok(())
}

fn parse_port(text: &str) -> Result<u16, String> {
    match text.parse::<u16>() {
        Ok(port) if port > 0 => Ok(port),
        _ => Err(format!("port {text:?} must be a number from 1 to 65535")),
    }
}

impl HostRule {
    pub fn parse(entry: &str) -> Result<HostRule, String> {
        if entry.is_empty() {
            return Err("an entry cannot be empty".into());
        }
        if entry.contains("://") {
            return Err("write the host only, without a scheme (https is implied)".into());
        }
        if entry.contains(['/', '\\', '?', '#', '@'])
            || entry.chars().any(|c| c.is_whitespace() || c.is_control())
        {
            return Err("write the host only, without a path, user or spaces".into());
        }
        if !entry.is_ascii() {
            return Err("a host name is ASCII only: write a unicode name in its xn-- form".into());
        }
        let lower = entry.to_ascii_lowercase();
        if let Some(rest) = lower.strip_prefix('[') {
            let (inside, after) = rest
                .split_once(']')
                .ok_or("an IPv6 address needs a closing ]")?;
            let ip: Ipv6Addr = inside
                .parse()
                .map_err(|_| format!("{inside:?} is not an IPv6 address"))?;
            let port = if after.is_empty() {
                None
            } else {
                let digits = after.strip_prefix(':').ok_or("only :port may follow ]")?;
                Some(parse_port(digits)?)
            };
            return Ok(HostRule {
                host: HostPattern::Ip(IpAddr::V6(ip)),
                port,
            });
        }
        let (host, port) = match lower.matches(':').count() {
            0 => (lower.as_str(), None),
            1 => {
                let (host, digits) = lower.split_once(':').unwrap_or((lower.as_str(), ""));
                (host, Some(parse_port(digits)?))
            }
            _ => return Err("an IPv6 address must be written in brackets, as [::1]".into()),
        };
        if let Ok(ip) = host.parse::<Ipv4Addr>() {
            return Ok(HostRule {
                host: HostPattern::Ip(IpAddr::V4(ip)),
                port,
            });
        }
        if let Some(domain) = host.strip_prefix("*.") {
            if domain.contains('*') {
                return Err("* is allowed only as the whole first label, as *.example.com".into());
            }
            check_hostname(domain)?;
            if !domain.contains('.') {
                return Err(format!(
                    "*.{domain} is too wide: a wildcard needs a domain of two labels or more, as *.example.com"
                ));
            }
            return Ok(HostRule {
                host: HostPattern::Suffix(domain.to_owned()),
                port,
            });
        }
        if host.contains('*') {
            return Err("* is allowed only as the whole first label, as *.example.com".into());
        }
        check_hostname(host)?;
        Ok(HostRule {
            host: HostPattern::Exact(host.to_owned()),
            port,
        })
    }

    /// `localhost`, `127.0.0.1` or `[::1]`: plain `http` is allowed to these.
    pub fn is_loopback(&self) -> bool {
        match &self.host {
            HostPattern::Exact(name) => name == "localhost",
            HostPattern::Ip(IpAddr::V4(ip)) => *ip == Ipv4Addr::LOCALHOST,
            HostPattern::Ip(IpAddr::V6(ip)) => *ip == Ipv6Addr::LOCALHOST,
            HostPattern::Suffix(_) => false,
        }
    }

    /// `host`: lower case, an IPv6 address without brackets.
    pub fn matches_host(&self, host: &str) -> bool {
        match &self.host {
            HostPattern::Exact(name) => host.parse::<IpAddr>().is_err() && name == host,
            HostPattern::Suffix(domain) => {
                host.parse::<IpAddr>().is_err()
                    && host.len() > domain.len() + 1
                    && host.ends_with(domain.as_str())
                    && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
            }
            HostPattern::Ip(ip) => host.parse::<IpAddr>().is_ok_and(|h| h == *ip),
        }
    }
}

impl fmt::Display for HostRule {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.host {
            HostPattern::Exact(name) => f.write_str(name)?,
            HostPattern::Suffix(domain) => write!(f, "*.{domain}")?,
            HostPattern::Ip(IpAddr::V4(ip)) => write!(f, "{ip}")?,
            HostPattern::Ip(IpAddr::V6(ip)) => write!(f, "[{ip}]")?,
        }
        if let Some(port) = self.port {
            write!(f, ":{port}")?;
        }
        Ok(())
    }
}

pub fn default_port(scheme: &str) -> Option<u16> {
    match scheme {
        "https" => Some(443),
        "http" => Some(80),
        _ => None,
    }
}

/// `scheme://host[:port]` as the user reads it; an IPv6 host in brackets.
pub fn target_text(scheme: &str, host: &str, port: Option<u16>) -> String {
    let host = if host.contains(':') {
        format!("[{host}]")
    } else {
        host.to_owned()
    };
    match port {
        Some(port) => format!("{scheme}://{host}:{port}"),
        None => format!("{scheme}://{host}"),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalReason {
    /// Neither `https` nor `http`.
    Scheme,
    /// No rule names this host and port.
    NotListed,
    /// A rule names it, but plain `http` to a host that is not loopback.
    PlainHttp,
}

/// Why `allows` said no. Its `Display` is `<target>: <reason>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetRefusal {
    pub target: String,
    pub reason: RefusalReason,
}

impl fmt::Display for NetRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let why = match self.reason {
            RefusalReason::Scheme => {
                "only https is allowed (and http to localhost, 127.0.0.1 or [::1] when listed)"
            }
            RefusalReason::NotListed => "not in the plugin's net list",
            RefusalReason::PlainHttp => {
                "needs https; plain http is allowed only to localhost, 127.0.0.1 and [::1]"
            }
        };
        write!(f, "{}: {why}", self.target)
    }
}

/// Whether `scheme://host[:port]` may be reached under `rules`. `host` may be any case and an
/// IPv6 address with or without brackets.
pub fn allows(
    rules: &[HostRule],
    scheme: &str,
    host: &str,
    port: Option<u16>,
) -> Result<(), NetRefusal> {
    let scheme = scheme.to_ascii_lowercase();
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let refuse = |reason| {
        Err(NetRefusal {
            target: target_text(&scheme, &host, port),
            reason,
        })
    };
    let Some(default) = default_port(&scheme) else {
        return refuse(RefusalReason::Scheme);
    };
    // Rules are ASCII (`xn--` form); a host in another spelling is never theirs.
    if !host.is_ascii() {
        return refuse(RefusalReason::NotListed);
    }
    let wanted = port.unwrap_or(default);
    let mut listed_for_https = false;
    for rule in rules {
        if !rule.matches_host(&host) || rule.port.unwrap_or(default) != wanted {
            continue;
        }
        if scheme == "https" || rule.is_loopback() {
            return Ok(());
        }
        listed_for_https = true;
    }
    if listed_for_https {
        refuse(RefusalReason::PlainHttp)
    } else {
        refuse(RefusalReason::NotListed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plugin::is_loopback_host_entry;

    fn rule(text: &str) -> HostRule {
        HostRule::parse(text).unwrap()
    }

    fn rules(texts: &[&str]) -> Vec<HostRule> {
        texts.iter().map(|t| rule(t)).collect()
    }

    #[test]
    fn entries_parse() {
        assert_eq!(
            rule("api.example.com"),
            HostRule {
                host: HostPattern::Exact("api.example.com".into()),
                port: None
            }
        );
        assert_eq!(
            rule("API.Example.COM").host,
            HostPattern::Exact("api.example.com".into())
        );
        assert_eq!(rule("example.com:8443").port, Some(8443));
        assert_eq!(
            rule("localhost"),
            HostRule {
                host: HostPattern::Exact("localhost".into()),
                port: None
            }
        );
        assert_eq!(
            rule("*.example.com").host,
            HostPattern::Suffix("example.com".into())
        );
        assert_eq!(rule("*.a.example.com:9").port, Some(9));
        assert_eq!(
            rule("127.0.0.1:11434").host,
            HostPattern::Ip("127.0.0.1".parse().unwrap())
        );
        assert_eq!(rule("[::1]").host, HostPattern::Ip("::1".parse().unwrap()));
        assert_eq!(rule("[2001:db8::1]:443").port, Some(443));
        assert_eq!(
            rule("xn--bcher-kva.example").host,
            HostPattern::Exact("xn--bcher-kva.example".into())
        );
    }

    #[test]
    fn bad_entries_say_why() {
        let why = |text: &str| HostRule::parse(text).unwrap_err();
        assert!(why("").contains("empty"));
        assert!(why("https://example.com").contains("scheme"));
        assert!(why("example.com/path").contains("path"));
        assert!(why("user@example.com").contains("path, user"));
        assert!(why("exa mple.com").contains("spaces"));
        assert!(why("bücher.example").contains("xn--"));
        assert!(why("*.com").contains("too wide"));
        assert!(why("*").contains("first label"));
        assert!(why("a.*.example.com").contains("first label"));
        assert!(why("foo*.example.com").contains("first label"));
        assert!(why("::1").contains("brackets"));
        assert!(why("[::1").contains("]"));
        assert!(why("[::1]x").contains(":port"));
        assert!(why("[nope]").contains("IPv6"));
        assert!(why("example.com:0").contains("1 to 65535"));
        assert!(why("example.com:65536").contains("1 to 65535"));
        assert!(why("example.com:").contains("1 to 65535"));
        assert!(why("-a.example.com").contains("letters, digits"));
        assert!(why("a-.example.com").contains("letters, digits"));
        assert!(why("a..example.com").contains("letters, digits"));
        assert!(why(&format!("{}.example.com", "a".repeat(64))).contains("letters, digits"));
        assert!(why(&format!("{}.com", "a.".repeat(126))).contains("253"));
        assert!(why("999.1.1.1").contains("IP address"));
        assert!(why("1.2.3.4.5").contains("IP address"));
    }

    #[test]
    fn rules_print_as_written_canonically() {
        for text in [
            "api.example.com",
            "*.example.com:8443",
            "127.0.0.1:11434",
            "[::1]",
            "[2001:db8::1]:443",
        ] {
            assert_eq!(rule(text).to_string(), text);
        }
        assert_eq!(rule("Example.COM").to_string(), "example.com");
    }

    #[test]
    fn loopback_agrees_with_the_protocol_helper() {
        for text in [
            "localhost",
            "localhost:8080",
            "127.0.0.1",
            "127.0.0.1:11434",
            "[::1]",
            "[::1]:9",
            "example.com",
            "localhost.example.com",
            "127.0.0.2",
            "10.0.0.1",
            "*.localhost.example",
            "[2001:db8::1]",
            "LOCALHOST",
            "[0:0:0:0:0:0:0:1]:80",
        ] {
            assert_eq!(
                rule(text).is_loopback(),
                is_loopback_host_entry(text),
                "{text}"
            );
        }
    }

    #[test]
    fn https_reaches_listed_hosts_on_their_ports() {
        let r = rules(&[
            "api.example.com",
            "*.example.org",
            "example.net:8443",
            "192.0.2.7",
        ]);
        assert!(allows(&r, "https", "api.example.com", None).is_ok());
        assert!(allows(&r, "https", "api.example.com", Some(443)).is_ok());
        assert!(allows(&r, "HTTPS", "API.EXAMPLE.COM", None).is_ok());
        assert!(allows(&r, "https", "a.example.org", None).is_ok());
        assert!(allows(&r, "https", "a.b.example.org", None).is_ok());
        assert!(allows(&r, "https", "example.net", Some(8443)).is_ok());
        assert!(allows(&r, "https", "192.0.2.7", None).is_ok());
        let not =
            |host: &str, port: Option<u16>| allows(&r, "https", host, port).unwrap_err().reason;
        assert_eq!(not("example.org", None), RefusalReason::NotListed); // never the bare domain
        assert_eq!(not("badexample.org", None), RefusalReason::NotListed);
        assert_eq!(not("api.example.com", Some(8443)), RefusalReason::NotListed); // no port: 443 only
        assert_eq!(not("example.net", None), RefusalReason::NotListed); // 8443 only
        assert_eq!(not("other.example.com", None), RefusalReason::NotListed);
        assert_eq!(not("192.0.2.8", None), RefusalReason::NotListed);
    }

    #[test]
    fn plain_http_only_to_listed_loopback_hosts() {
        let r = rules(&[
            "api.example.com",
            "127.0.0.1:11434",
            "localhost",
            "[::1]:8080",
        ]);
        assert!(allows(&r, "http", "127.0.0.1", Some(11434)).is_ok());
        assert!(allows(&r, "https", "127.0.0.1", Some(11434)).is_ok());
        assert!(allows(&r, "http", "localhost", None).is_ok()); // port 80
        assert!(allows(&r, "http", "[::1]", Some(8080)).is_ok());
        assert!(allows(&r, "http", "::1", Some(8080)).is_ok());
        let refusal = allows(&r, "http", "api.example.com", None).unwrap_err();
        assert_eq!(refusal.reason, RefusalReason::PlainHttp);
        assert_eq!(
            refusal.to_string(),
            "http://api.example.com: needs https; plain http is allowed only to localhost, 127.0.0.1 and [::1]"
        );
        assert_eq!(
            allows(&r, "http", "127.0.0.1", Some(9)).unwrap_err().reason,
            RefusalReason::NotListed
        );
        assert_eq!(
            allows(&r, "http", "localhost", Some(3000))
                .unwrap_err()
                .reason,
            RefusalReason::NotListed
        );
        let ftp = allows(&r, "ftp", "api.example.com", None).unwrap_err();
        assert_eq!(ftp.reason, RefusalReason::Scheme);
        assert_eq!(
            ftp.to_string(),
            "ftp://api.example.com: only https is allowed (and http to localhost, 127.0.0.1 or [::1] when listed)"
        );
        assert_eq!(
            allows(&[], "https", "example.com", Some(8443))
                .unwrap_err()
                .to_string(),
            "https://example.com:8443: not in the plugin's net list"
        );
    }

    #[test]
    fn a_wildcard_never_matches_an_ip() {
        let r = rules(&["*.example.com"]);
        assert!(allows(&r, "https", "1.2.3.4", None).is_err());
        assert_eq!(
            allows(&r, "https", "bücher.example.com", None)
                .unwrap_err()
                .reason,
            RefusalReason::NotListed
        );
        assert_eq!(target_text("http", "::1", Some(80)), "http://[::1]:80");
        assert_eq!(default_port("https"), Some(443));
        assert_eq!(default_port("http"), Some(80));
        assert_eq!(default_port("ws"), None);
    }
}
