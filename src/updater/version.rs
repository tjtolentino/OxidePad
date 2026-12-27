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
    pub published_at: Option<String>,
    pub release_notes: String,
}

/// Detailed outcome of evaluating GitHub's latest release metadata against `current_version`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpdateCheckOutcome {
    /// A newer release with a downloadable `.zip` package is ready to install.
    UpdateAvailable(UpdateInfo),
    /// The running binary is already at or ahead of the latest published release.
    UpToDate { latest_version: String },
    /// A newer release exists on GitHub, but no downloadable `.zip` asset is attached.
    MissingReleaseAsset {
        latest_version: String,
        release_url: String,
    },
    /// The latest release is a draft/prerelease or does not contain a recognizable version.
    Unavailable,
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
            if parsed_port != 443 {
                bail!("only HTTPS port 443 is permitted (got {parsed_port})");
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
            | "raw.githubusercontent.com"
            | "objects.githubusercontent.com"
            | "release-assets.githubusercontent.com"
    )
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
    published_at: Option<String>,
    #[serde(default)]
    body: Option<String>,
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

/// Resolves the latest non-draft, non-prerelease GitHub release package without comparing
/// version numbers (used after SHA-256 manifest comparison determines an update is needed).
pub fn resolve_latest_release(
    json_bytes: &[u8],
    current_version: &str,
    fallback_version: Option<&str>,
) -> Result<UpdateCheckOutcome> {
    let release: GitHubRelease =
        serde_json::from_slice(json_bytes).context("failed to parse GitHub release JSON")?;

    if release.draft || release.prerelease {
        return Ok(UpdateCheckOutcome::Unavailable);
    }

    let selected_asset = select_release_zip_asset(&release.assets);
    let raw_candidate = resolve_release_version(&release, selected_asset);
    let latest_version = raw_candidate
        .as_deref()
        .map(normalize_display_version)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            fallback_version
                .map(normalize_display_version)
                .filter(|s| !s.is_empty())
        })
        .or_else(|| {
            let tag = normalize_display_version(&release.tag_name);
            (!tag.is_empty()).then_some(tag)
        })
        .unwrap_or_else(|| normalize_display_version(current_version));

    Ok(build_release_outcome(
        &release,
        selected_asset,
        current_version,
        raw_candidate.as_deref(),
        latest_version,
    ))
}

/// Evaluates GitHub's `/releases/latest` JSON payload against `current_version` and returns a
/// detailed outcome (update available, already up to date, missing `.zip` asset, or unavailable).
pub fn evaluate_release_update(
    json_bytes: &[u8],
    current_version: &str,
) -> Result<UpdateCheckOutcome> {
    let release: GitHubRelease =
        serde_json::from_slice(json_bytes).context("failed to parse GitHub release JSON")?;

    if release.draft || release.prerelease {
        return Ok(UpdateCheckOutcome::Unavailable);
    }

    let selected_asset = select_release_zip_asset(&release.assets);
    let Some(raw_candidate) = resolve_release_version(&release, selected_asset) else {
        return Ok(UpdateCheckOutcome::Unavailable);
    };

    let latest_version = normalize_display_version(&raw_candidate);
    if !is_newer_version(current_version, &raw_candidate) {
        return Ok(UpdateCheckOutcome::UpToDate { latest_version });
    }

    Ok(build_release_outcome(
        &release,
        selected_asset,
        current_version,
        Some(&raw_candidate),
        latest_version,
    ))
}

fn build_release_outcome(
    release: &GitHubRelease,
    selected_asset: Option<&GitHubAsset>,
    current_version: &str,
    raw_candidate: Option<&str>,
    latest_version: String,
) -> UpdateCheckOutcome {
    let release_url = if validate_https_github_url(&release.html_url).is_ok() {
        release.html_url.trim().to_owned()
    } else {
        GITHUB_RELEASES_FALLBACK_URL.to_owned()
    };

    let Some(asset) = selected_asset else {
        return UpdateCheckOutcome::MissingReleaseAsset {
            latest_version,
            release_url,
        };
    };

    let tag_name = if release.tag_name.trim().is_empty() {
        raw_candidate
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or(&latest_version)
            .to_owned()
    } else {
        release.tag_name.trim().to_owned()
    };

    let published_at = release
        .published_at
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    let release_notes = release
        .body
        .as_deref()
        .map(str::trim)
        .unwrap_or_default()
        .replace("\r\n", "\n")
        .replace('\r', "\n");

    UpdateCheckOutcome::UpdateAvailable(UpdateInfo {
        current_version: normalize_display_version(current_version),
        latest_version,
        tag_name,
        release_url,
        asset_name: asset.name.clone(),
        download_url: asset.browser_download_url.clone(),
        asset_size: asset.size,
        published_at,
        release_notes,
    })
}

/// Formats GitHub release metadata and notes into a readable Markdown document shown in the
/// `"New Updates"` tab right after OxidePad finishes updating and relaunches.
pub fn format_release_notes_tab(info: &UpdateInfo) -> String {
    let mut out = format!("# OxidePad v{}\n\n", info.latest_version);
    if info.current_version.eq_ignore_ascii_case(&info.latest_version) {
        out.push_str(&format!(
            "Updated to latest build of v{}\n",
            info.latest_version
        ));
    } else {
        out.push_str(&format!(
            "Updated from v{} to v{}\n",
            info.current_version, info.latest_version
        ));
    }
    if let Some(published) = info.published_at.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("Published: {published}\n"));
    }
    out.push_str(&format!("Release: {}\n", info.release_url));
    out.push_str(&format!("Package: {}\n", info.asset_name));
    out.push('\n');

    let body = info.release_notes.trim();
    if body.is_empty() {
        out.push_str("No release notes were provided for this release.\n");
    } else {
        out.push_str(body);
        out.push('\n');
    }
    out
}

/// Parses GitHub's `/releases/latest` JSON payload and returns `Some(UpdateInfo)` if a newer,
/// non-draft, non-prerelease version with a valid `.zip` release asset is available.
pub fn parse_release_update(json_bytes: &[u8], current_version: &str) -> Result<Option<UpdateInfo>> {
    match evaluate_release_update(json_bytes, current_version)? {
        UpdateCheckOutcome::UpdateAvailable(info) => Ok(Some(info)),
        _ => Ok(None),
    }
}

/// Resolves the release version string in priority order:
/// 1. Exact `tag_name` (e.g. `"v26.12.24"`),
/// 2. Exact `name` (e.g. `"26.12.24"`),
/// 3. A version token inside a descriptive release title (e.g. `"OxidePad v26.12.24"`),
/// 4. A version token inside the `.zip` asset filename (e.g. `"oxidepad_261224a.zip"`).
fn resolve_release_version(
    release: &GitHubRelease,
    selected_asset: Option<&GitHubAsset>,
) -> Option<String> {
    if parse_version(&release.tag_name).is_some() {
        return Some(release.tag_name.trim().to_owned());
    }
    if parse_version(&release.name).is_some() {
        return Some(release.name.trim().to_owned());
    }
    if let Some(from_title) = extract_version_from_title(&release.name) {
        return Some(from_title);
    }
    selected_asset.and_then(|asset| extract_version_from_zip_name(&asset.name))
}

fn extract_version_from_title(title: &str) -> Option<String> {
    for raw_token in title.split(|c: char| {
        c.is_whitespace() || matches!(c, '(' | ')' | '[' | ']' | ',' | ';' | ':' | '/')
    }) {
        let token = raw_token.trim_matches(|c: char| matches!(c, '-' | '_' | '.'));
        if parse_version(token).is_some() {
            return Some(token.to_owned());
        }
    }
    None
}

/// Extracts a version string from a `.zip` package filename such as
/// `oxidepad-v26.12.24-windows-x86_64.zip` or `oxidepad_261224a.zip`.
///
/// For compact `YYMMDD<a-z>` package names created by `build-package.ps1`, the daily `a`–`z`
/// collision suffix is intentionally stripped and formatted as `YY.MM.DD` because `Cargo.toml`
/// SemVer cannot carry a trailing letter (`26.12.24a`)—keeping it would trigger an infinite
/// update loop on the same day's release.
fn extract_version_from_zip_name(filename: &str) -> Option<String> {
    let stem = filename
        .trim()
        .strip_suffix(".zip")
        .or_else(|| filename.trim().strip_suffix(".ZIP"))
        .unwrap_or(filename.trim());

    for token in stem.split(['-', '_', ' ']) {
        if token.is_empty() {
            continue;
        }
        // Prefer explicit dotted versions like `v26.12.24` or `26.12.24`.
        if token.contains('.') && parse_version(token).is_some() {
            return Some(token.to_owned());
        }
        // Compact `YYMMDD` or `YYMMDD<a-z>` date stamps.
        let (digits, _) = match split_trailing_ascii_letter(token) {
            Some((d, ch)) => (d, Some(ch)),
            None => (token, None),
        };
        if digits.len() == 6 && digits.bytes().all(|b| b.is_ascii_digit()) {
            let yy = digits[0..2].parse::<u64>().ok()?;
            let mm = digits[2..4].parse::<u64>().ok()?;
            let dd = digits[4..6].parse::<u64>().ok()?;
            return Some(format!("{yy}.{mm}.{dd}"));
        }
    }
    None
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
