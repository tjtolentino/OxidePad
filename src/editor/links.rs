use std::net::{Ipv4Addr, Ipv6Addr};
use std::ops::Range;
use std::sync::LazyLock;

use regex::Regex;

/// Lines longer than 8 KiB skip URL scanning to match the syntax highlighter bound
/// and keep frame times predictable on minified/single-line files.
const MAX_URL_SCAN_LINE_BYTES: usize = 8 * 1024;

/// Maximum URL length accepted when opening in the default browser.
const MAX_OPENABLE_URL_BYTES: usize = 4096;

/// Safe web schemes permitted for Ctrl+Click opening.
const ALLOWED_WEB_SCHEMES: &[&str] = &["http://", "https://"];

/// Common web TLDs recognized for bare domain URLs (without an explicit scheme or `www.`).
/// Intentionally excludes common source-file extensions (e.g. `.rs`, `.go`, `.py`, `.js`,
/// `.ts`, `.md`, `.sh`, `.to`, `.is`, `.in`, `.it`, `.as`, `.at`, `.id`, `.so`) to avoid
/// turning code identifiers or filenames into clickable links.
const BARE_DOMAIN_TLDS: &[&str] = &[
    "ai", "app", "au", "biz", "blog", "br", "ca", "ch", "cloud", "co", "com", "de", "dev", "edu",
    "es", "eu", "fr", "gg", "gov", "hk", "info", "int", "io", "jp", "kr", "link", "me", "mil",
    "net", "news", "nl", "nz", "online", "org", "page", "ph", "pro", "se", "sg", "site", "store",
    "tech", "tv", "tw", "uk", "wiki", "xyz",
];

static URL_CANDIDATE_REGEX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?ix)
        (?:
            # Explicit web scheme URLs: http:// or https://
            https?://[^\s<>"'`\\]+
            |
            # Bare localhost with explicit port (e.g. localhost:5173, localhost:3000/api)
            localhost:[0-9]{1,5}(?:[/?\#][^\s<>"'`\\]*)?
            |
            # www. prefixed web URLs with domain + TLD
            www\.[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)+(?:[:/?\#][^\s<>"'`\\]*)?
            |
            # Bare domain + TLD URLs (optional subdomain, e.g. github.com/user/repo, docs.example.co.uk)
            (?:[A-Za-z0-9](?:[A-Za-z0-9\-]*[A-Za-z0-9])?\.)+[A-Za-z]{2,24}(?::[0-9]{1,5})?(?:[/?\#][^\s<>"'`\\]*)?
        )
        "#,
    )
    .expect("URL candidate regex is valid")
});

/// A detected clickable URL within a single logical line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UrlSpan {
    /// Line-local UTF-8 byte range of the visible URL text.
    pub range: Range<usize>,
    /// Normalized, validated URL ready to hand to the OS browser handler.
    pub url: String,
}

/// Scans a single LF-normalized line for valid URLs and returns their line-local
/// byte ranges paired with normalized openable URLs.
pub fn find_urls_in_line(line: &str) -> Vec<UrlSpan> {
    if line.is_empty() || line.len() > MAX_URL_SCAN_LINE_BYTES {
        return Vec::new();
    }

    let mut spans = Vec::new();

    for m in URL_CANDIDATE_REGEX.find_iter(line) {
        let start = m.start();
        let raw_candidate = trim_trailing_url_punctuation(m.as_str());
        if raw_candidate.is_empty() {
            continue;
        }
        let end = start + raw_candidate.len();

        let prev_char = line[..start].chars().next_back();
        if !has_valid_leading_boundary(raw_candidate, prev_char) {
            continue;
        }

        let Some(normalized) = validate_and_normalize_candidate(raw_candidate) else {
            continue;
        };

        spans.push(UrlSpan {
            range: start..end,
            url: normalized,
        });
    }

    spans
}

/// Final defense-in-depth validation before launching a URL in the default browser.
/// Ensures only safe web/network schemes with no control or whitespace characters are opened.
pub fn sanitize_openable_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > MAX_OPENABLE_URL_BYTES
        || trimmed.chars().any(|c| {
            c.is_control()
                || c.is_whitespace()
                || matches!(c, '"' | '\'' | '`' | '<' | '>' | '\\')
        })
    {
        return None;
    }

    let lowered = trimmed.to_ascii_lowercase();
    for &scheme in ALLOWED_WEB_SCHEMES {
        if lowered.starts_with(scheme) {
            let rest = &trimmed[scheme.len()..];
            if has_valid_authority(rest) {
                return Some(format!("{scheme}{rest}"));
            }
            return None;
        }
    }

    None
}

fn has_valid_leading_boundary(candidate: &str, prev_char: Option<char>) -> bool {
    let Some(prev) = prev_char else {
        return true;
    };

    let lowered = candidate.to_ascii_lowercase();
    let has_explicit_scheme = lowered.starts_with("http://") || lowered.starts_with("https://");

    if has_explicit_scheme {
        // Reject mid-identifier matches like `myhttps://example.com`.
        !prev.is_ascii_alphanumeric() && prev != '_'
    } else {
        // Reject email addresses (`user@example.com`), member access (`obj.example.com`),
        // path tails (`/foo/bar.com`), or mid-identifier tokens.
        !prev.is_ascii_alphanumeric() && !matches!(prev, '_' | '.' | '/' | '@' | '\\' | ':')
    }
}

fn validate_and_normalize_candidate(candidate: &str) -> Option<String> {
    let lowered = candidate.to_ascii_lowercase();

    // 1. Explicit web scheme (`http://` or `https://`).
    for &scheme in ALLOWED_WEB_SCHEMES {
        if lowered.starts_with(scheme) {
            return sanitize_openable_url(candidate);
        }
    }

    let authority = authority_slice(candidate);
    let (host, port_opt) = split_unbracketed_host_port(authority)?;
    if let Some(port_str) = port_opt
        && !is_valid_port(port_str)
    {
        return None;
    }

    // 2. Bare `localhost:<port>` -> normalize to `http://` (local dev servers typically use HTTP).
    if host.eq_ignore_ascii_case("localhost") && port_opt.is_some() {
        return sanitize_openable_url(&format!("http://{candidate}"));
    }

    // 3. `www.` subdomain + domain + TLD (any valid TLD) -> normalize to `https://`.
    if lowered.starts_with("www.") && host.split('.').count() >= 3 {
        return sanitize_openable_url(&format!("https://{candidate}"));
    }

    // 4. Bare domain + TLD URL (optional subdomain) -> verify TLD allowlist, normalize to `https://`.
    let tld = host.rsplit('.').next()?.to_ascii_lowercase();
    if !BARE_DOMAIN_TLDS.contains(&tld.as_str()) {
        return None;
    }

    sanitize_openable_url(&format!("https://{candidate}"))
}

fn authority_slice(after_scheme: &str) -> &str {
    let end = after_scheme
        .find(['/', '?', '#'])
        .unwrap_or(after_scheme.len());
    &after_scheme[..end]
}

fn has_valid_authority(after_scheme: &str) -> bool {
    let authority = authority_slice(after_scheme);
    // Reject empty authorities and `userinfo@` phishing forms such as `https://trusted.com@evil.com`.
    if authority.is_empty() || authority.contains('@') {
        return false;
    }
    let host_port = authority;

    // Bracketed IPv6 literal, e.g. `[::1]` or `[::1]:5173`.
    if let Some(rest) = host_port.strip_prefix('[') {
        let Some((ipv6_str, after_bracket)) = rest.split_once(']') else {
            return false;
        };
        if ipv6_str.parse::<Ipv6Addr>().is_err() {
            return false;
        }
        return match after_bracket {
            "" => true,
            _ => after_bracket
                .strip_prefix(':')
                .is_some_and(is_valid_port),
        };
    }

    let Some((host, port_opt)) = split_unbracketed_host_port(host_port) else {
        return false;
    };
    if let Some(port_str) = port_opt
        && !is_valid_port(port_str)
    {
        return false;
    }

    has_valid_host(host)
}

fn split_unbracketed_host_port(host_port: &str) -> Option<(&str, Option<&str>)> {
    if host_port.contains(['[', ']']) {
        return None;
    }
    match host_port.split_once(':') {
        Some((host, port)) => Some((host, Some(port))),
        None => Some((host_port, None)),
    }
}

fn is_valid_port(port_str: &str) -> bool {
    !port_str.is_empty()
        && port_str.bytes().all(|b| b.is_ascii_digit())
        && port_str.parse::<u16>().is_ok_and(|p| p > 0)
}

/// Validates that `host` is an IPv4 literal, a valid single-label hostname
/// (such as `localhost` or `intranet`), or a multi-label DNS domain with a valid TLD.
fn has_valid_host(host: &str) -> bool {
    if host.parse::<Ipv4Addr>().is_ok() {
        return true;
    }

    if !host.contains('.') {
        // Require at least one letter so decimal-encoded IPs like `http://2130706433` are rejected.
        return is_valid_dns_label(host) && host.bytes().any(|b| b.is_ascii_alphabetic());
    }

    has_valid_domain_host(host)
}

/// Validates that `host` has a domain and top-level domain (with optional subdomains).
fn has_valid_domain_host(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || host.starts_with('.') || host.ends_with('.') {
        return false;
    }

    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }

    if !labels.iter().all(|label| is_valid_dns_label(label)) {
        return false;
    }

    is_valid_tld(labels[labels.len() - 1])
}

fn is_valid_dns_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    if bytes.is_empty() || bytes.len() > 63 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[bytes.len() - 1].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || b == b'-')
}

fn is_valid_tld(tld: &str) -> bool {
    let bytes = tld.as_bytes();
    if bytes.len() >= 2 && bytes.iter().all(u8::is_ascii_alphabetic) {
        return true;
    }
    // Support IDN punycode TLDs such as `xn--p1ai`.
    tld.len() >= 6
        && tld.is_ascii()
        && tld[..4].eq_ignore_ascii_case("xn--")
        && tld[4..].bytes().any(|b| b.is_ascii_alphabetic())
}

/// Strips trailing sentence punctuation and unmatched closing brackets/parentheses/braces
/// in O(N) time so URLs wrapped in prose, Markdown (`[text](url)`), or code stay clean.
fn trim_trailing_url_punctuation(mut s: &str) -> &str {
    let mut open_paren = 0usize;
    let mut close_paren = 0usize;
    let mut open_bracket = 0usize;
    let mut close_bracket = 0usize;
    let mut open_brace = 0usize;
    let mut close_brace = 0usize;

    for ch in s.chars() {
        match ch {
            '(' => open_paren += 1,
            ')' => close_paren += 1,
            '[' => open_bracket += 1,
            ']' => close_bracket += 1,
            '{' => open_brace += 1,
            '}' => close_brace += 1,
            _ => {}
        }
    }

    while let Some(last) = s.chars().next_back() {
        let should_trim = match last {
            '.' | ',' | ';' | ':' | '!' | '?' => true,
            ')' if close_paren > open_paren => {
                close_paren -= 1;
                true
            }
            ']' if close_bracket > open_bracket => {
                close_bracket -= 1;
                true
            }
            '}' if close_brace > open_brace => {
                close_brace -= 1;
                true
            }
            _ => false,
        };

        if should_trim {
            s = &s[..s.len() - last.len_utf8()];
        } else {
            break;
        }
    }
    s
}
