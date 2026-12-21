use std::cmp::Ordering;

use anyhow::{Context, Result, bail};
use serde::Deserialize;

pub const LATEST_RELEASE_API_URL: &str =
    "https://api.github.com/repos/tjtolentino/OxidePad/releases/latest";
pub const GITHUB_RELEASES_FALLBACK_URL: &str =
    "https://github.com/tjtolentino/OxidePad/releases/latest";

/// Metadata about an available GitHub release that is newer than the running binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpdateInfo {
    pub current_version: String,
    pub latest_version: String,
    pub tag_name: String,
    pub release_url: String,
    pub asset_name: String,
    pub download_url: String,
    pub asset_size: Option<u64>,
}

/// A validated HTTPS URL pointing to a trusted GitHub host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedHttpsUrl {
    pub host: String,
    pub port: u16,
    pub path_and_query: String,
}

/// Numeric + optional single-letter build suffix version (e.g. `26.12.20`, `v26.12.21a`, `261221a`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedVersion {
    pub numbers: Vec<u64>,
    pub letter_suffix: Option<char>,
    pub is_prerelease: bool,
}

impl Ord for ParsedVersion {
    fn cmp(&self, other: &Self) -> Ordering {
        let max_len = self.numbers.len().max(other.numbers.len());
        for i in 0..max_len {
            let a = self.numbers.get(i).copied().unwrap_or(0);
            let b = other.numbers.get(i).copied().unwrap_or(0);
            match a.cmp(&b) {
                Ordering::Equal => continue,
                non_eq => return non_eq,
            }
        }
        // Final releases rank higher than prereleases of the same numeric version.
        match (self.is_prerelease, other.is_prerelease) {
            (false, true) => return Ordering::Greater,
            (true, false) => return Ordering::Less,
            _ => {}
        }
        self.letter_suffix.cmp(&other.letter_suffix)
    }
}

impl PartialOrd for ParsedVersion {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// Parses version strings such as `"26.12.20"`, `"v26.12.21"`, `"v26.12.21a"`, `"26.12.21-rc1"`,
/// or compact 6-digit date tags like `"261221"` / `"261221b"`.
pub fn parse_version(raw: &str) -> Option<ParsedVersion> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let without_v = trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed);

    // Strip optional SemVer build metadata (`+...`).
    let without_build = without_v.split('+').next().unwrap_or(without_v);
    let (core, is_prerelease) = match without_build.split_once('-') {
        Some((c, pre)) if !pre.is_empty() => (c, true),
        _ => (without_build, false),
    };

    if core.is_empty() {
        return None;
    }

    if core.contains('.') {
        let parts: Vec<&str> = core.split('.').collect();
        let mut numbers = Vec::with_capacity(parts.len());
        let mut letter_suffix = None;

        for (idx, part) in parts.iter().enumerate() {
            if part.is_empty() {
                return None;
            }
            let is_last = idx + 1 == parts.len();
            if is_last && let Some((digits, ch)) = split_trailing_ascii_letter(part) {
                numbers.push(digits.parse::<u64>().ok()?);
                letter_suffix = Some(ch.to_ascii_lowercase());
            } else {
                if !part.bytes().all(|b| b.is_ascii_digit()) {
                    return None;
                }
                numbers.push(part.parse::<u64>().ok()?);
            }
        }

        return Some(ParsedVersion {
            numbers,
            letter_suffix,
            is_prerelease,
        });
    }

    // Support compact YYMMDD[a-z] date tags (matching `build-package.ps1` archive naming).
    let (digits, letter_suffix) = match split_trailing_ascii_letter(core) {
        Some((d, ch)) => (d, Some(ch.to_ascii_lowercase())),
        None => (core, None),
    };
    if digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()) {
        let yy = digits[0..2].parse::<u64>().ok()?;
        let mm = digits[2..4].parse::<u64>().ok()?;
        let dd = digits[4..6].parse::<u64>().ok()?;
        return Some(ParsedVersion {
            numbers: vec![yy, mm, dd],
            letter_suffix,
            is_prerelease,
        });
    }

    None
}

fn split_trailing_ascii_letter(part: &str) -> Option<(&str, char)> {
    let last = part.chars().last()?;
    if !last.is_ascii_alphabetic() {
        return None;
    }
    let prefix = &part[..part.len() - last.len_utf8()];
    if prefix.is_empty() || !prefix.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((prefix, last))
}

/// Returns `true` if `candidate` parses as strictly newer than `current`.
pub fn is_newer_version(current: &str, candidate: &str) -> bool {
    match (parse_version(current), parse_version(candidate)) {
        (Some(curr), Some(cand)) => cand > curr,
        _ => false,
    }
}

/// Formats a normalized display string for a tag or version (without leading `v`).
pub fn normalize_display_version(raw: &str) -> String {
    let trimmed = raw.trim();
    trimmed
        .strip_prefix('v')
        .or_else(|| trimmed.strip_prefix('V'))
        .unwrap_or(trimmed)
        .to_owned()
}

/// Validates that `url` uses HTTPS and points strictly to a trusted GitHub host.
/// Prevents HTTPS downgrades, userinfo spoofing (`github.com@evil.com`), and SSRF/redirect abuse.
pub fn validate_https_github_url(url: &str) -> Result<ParsedHttpsUrl> {
    let trimmed = url.trim();
    if trimmed.is_empty() || trimmed.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        bail!("URL contains invalid characters");
    }
    let rest = trimmed
        .strip_prefix("https://")
        .context("only https:// URLs are permitted")?;

    let (authority, path_and_query) = match rest.find(['/', '?']) {
        Some(idx) => {
            let (auth, tail) = rest.split_at(idx);
            let normalized_path = if tail.starts_with('/') {
                tail.to_owned()
            } else {
                format!("/{tail}")
            };
            (auth, normalized_path)
        }
        None => (rest, "/".to_owned()),
    };

    // Strip any fragment (`#...`) that should not be transmitted in HTTP requests.
    let path_and_query = path_and_query
        .split('#')
        .next()
        .unwrap_or("/")
        .to_owned();

    if authority.is_empty() || authority.contains('@') {
        bail!("URL authority is empty or contains disallowed credentials");
    }

    let (host_raw, port) = match authority.rsplit_once(':') {
        Some((h, port_str)) => {
            let parsed_port: u16 = port_str.parse().context("invalid port in URL")?;
            if parsed_port == 0 {
                bail!("port 0 is not allowed");
            }
            (h, parsed_port)
        }
        None => (authority, 443),
    };

    let host = host_raw.trim_end_matches('.').to_ascii_lowercase();
    if !is_trusted_github_host(&host) {
        bail!("untrusted download host: {host}");
    }

    Ok(ParsedHttpsUrl {
        host,
        port,
        path_and_query,
    })
}

fn is_trusted_github_host(host: &str) -> bool {
    if host.is_empty()
        || !host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'.' || b == b'-')
    {
        return false;
    }

    matches!(
        host,
        "api.github.com"
            | "github.com"
            | "codeload.github.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    ) || host
        .strip_suffix(".githubusercontent.com")
        .is_some_and(|prefix| !prefix.is_empty() && !prefix.starts_with('.') && !prefix.ends_with('.'))
}

#[derive(Debug, Deserialize)]
struct GitHubRelease {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    html_url: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GitHubAsset>,
}

#[derive(Debug, Deserialize)]
struct GitHubAsset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: Option<u64>,
}

/// Parses GitHub's `/releases/latest` JSON payload and returns `Some(UpdateInfo)` if a newer,
/// non-draft, non-prerelease version with a valid `.zip` release asset is available.
pub fn parse_release_update(json_bytes: &[u8], current_version: &str) -> Result<Option<UpdateInfo>> {
    let release: GitHubRelease =
        serde_json::from_slice(json_bytes).context("failed to parse GitHub release JSON")?;

    if release.draft || release.prerelease {
        return Ok(None);
    }

    let raw_candidate = if parse_version(&release.tag_name).is_some() {
        release.tag_name.as_str()
    } else if parse_version(&release.name).is_some() {
        release.name.as_str()
    } else {
        return Ok(None);
    };

    if !is_newer_version(current_version, raw_candidate) {
        return Ok(None);
    }

    let Some(asset) = select_release_zip_asset(&release.assets) else {
        return Ok(None);
    };

    let release_url = if validate_https_github_url(&release.html_url).is_ok() {
        release.html_url.trim().to_owned()
    } else {
        GITHUB_RELEASES_FALLBACK_URL.to_owned()
    };

    let tag_name = if release.tag_name.trim().is_empty() {
        raw_candidate.trim().to_owned()
    } else {
        release.tag_name.trim().to_owned()
    };

    Ok(Some(UpdateInfo {
        current_version: normalize_display_version(current_version),
        latest_version: normalize_display_version(raw_candidate),
        tag_name,
        release_url,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
    }))
}

/// Chooses the best `.zip` asset from a GitHub release, preferring Windows x86_64 OxidePad archives
/// while staying compatible with `oxidepad_YYMMDD<a-z>.zip` naming.
fn select_release_zip_asset(assets: &[GitHubAsset]) -> Option<&GitHubAsset> {
    let mut best: Option<(u8, &GitHubAsset)> = None;

    for asset in assets {
        let lower = asset.name.to_ascii_lowercase();
        if !lower.ends_with(".zip") {
            continue;
        }
        if validate_https_github_url(&asset.browser_download_url).is_err() {
            continue;
        }

        let mut score: u8 = 0;
        if lower.contains("oxidepad") {
            score += 4;
        }
        if lower.contains("windows")
            || lower.contains("win64")
            || lower.contains("win32")
            || lower.contains("-win")
            || lower.contains("_win")
        {
            score += 2;
        }
        if lower.contains("x86_64") || lower.contains("x64") || lower.contains("amd64") {
            score += 1;
        }

        match best {
            None => best = Some((score, asset)),
            Some((best_score, _)) if score > best_score => best = Some((score, asset)),
            _ => {}
        }
    }

    best.map(|(_, asset)| asset)
}
