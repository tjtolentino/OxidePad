use std::collections::BTreeMap;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::updater::version::normalize_display_version;

/// Raw GitHub URL pointing to the repository's `oxidepad.exe.sha256` verification file.
pub const GITHUB_CHECKSUM_FILE_URL: &str =
    "https://raw.githubusercontent.com/tjtolentino/OxidePad/main/oxidepad.exe.sha256";
/// Raw GitHub URL pointing to the repository's `oxidepadupdater.exe.sha256` verification file.
pub const GITHUB_UPDATER_CHECKSUM_FILE_URL: &str =
    "https://raw.githubusercontent.com/tjtolentino/OxidePad/main/oxidepadupdater.exe.sha256";

/// Parsed metadata from `oxidepad.exe.sha256`.
/// Supports both single-entry legacy manifests and multi-binary manifests
/// (e.g. `oxidepad.exe` + `oxidepadupdater.exe`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpectedChecksum {
    pub version: Option<String>,
    /// Primary SHA-256 digest (for `oxidepad.exe`, or the sole entry in a bare/legacy manifest).
    pub sha256: String,
    pub filename: Option<String>,
    /// Per-file SHA-256 digests keyed by lowercase filename.
    pub file_hashes: BTreeMap<String, String>,
}

impl ExpectedChecksum {
    /// Looks up the expected SHA-256 digest for `filename` (case-insensitive).
    /// Falls back to the primary unnamed hash only when `filename` is `oxidepad.exe` and
    /// the manifest contained a bare/unnamed hash entry.
    pub fn hash_for(&self, filename: &str) -> Option<&str> {
        let key = filename.trim().to_ascii_lowercase();
        if let Some(exact) = self.file_hashes.get(&key) {
            return Some(exact.as_str());
        }
        if self.file_hashes.is_empty() && key == "oxidepad.exe" {
            return Some(self.sha256.as_str());
        }
        None
    }

    /// Looks up the expected SHA-256 digest for `filename`, accepting an unnamed bare-hash
    /// manifest for dedicated single-binary checksum files (e.g. `oxidepadupdater.exe.sha256`).
    pub fn bare_or_named_hash_for(&self, filename: &str) -> Option<&str> {
        let key = filename.trim().to_ascii_lowercase();
        if let Some(exact) = self.file_hashes.get(&key) {
            return Some(exact.as_str());
        }
        if self.file_hashes.is_empty() {
            return Some(self.sha256.as_str());
        }
        None
    }
}

/// Validates and normalizes a 64-character SHA-256 hexadecimal string into uppercase ASCII.
pub fn normalize_sha256_hex(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.len() != 64 || !trimmed.bytes().all(|b| b.is_ascii_hexdigit()) {
        bail!("invalid SHA-256 digest: expected 64 hexadecimal characters");
    }
    Ok(trimmed.to_ascii_uppercase())
}

/// Parses an `oxidepad.exe.sha256` manifest.
///
/// Supported formats include standard `sha256sum` output with optional metadata comments:
/// ```text
/// # OxidePad SHA-256 Checksum
/// # Version: 26.12.24
/// 4FA4CA2A...  oxidepad.exe
/// ```
/// as well as key-value (`version=...`, `sha256=...`) or bare 64-hex-character lines.
pub fn parse_sha256_manifest(raw: &str) -> Result<ExpectedChecksum> {
    let content = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let mut version: Option<String> = None;
    let mut kv_sha256: Option<String> = None;
    let mut kv_filename: Option<String> = None;
    let mut bare_sha256: Option<String> = None;
    let mut file_hashes: BTreeMap<String, String> = BTreeMap::new();
    let mut first_filename: Option<String> = None;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }

        if let Some(comment) = line.strip_prefix('#') {
            let comment = comment.trim();
            if let Some(rest) = strip_ascii_prefix_ignore_case(comment, "version:")
                .or_else(|| strip_ascii_prefix_ignore_case(comment, "version="))
            {
                let v = normalize_display_version(rest);
                if !v.is_empty() {
                    if let Some(existing) = version.as_deref()
                        && !existing.eq_ignore_ascii_case(&v)
                    {
                        bail!("conflicting version entries in oxidepad.exe.sha256");
                    }
                    version = Some(v);
                }
            }
            continue;
        }

        if let Some(rest) = strip_ascii_prefix_ignore_case(line, "version=")
            .or_else(|| strip_ascii_prefix_ignore_case(line, "version:"))
        {
            let v = normalize_display_version(rest);
            if !v.is_empty() {
                if let Some(existing) = version.as_deref()
                    && !existing.eq_ignore_ascii_case(&v)
                {
                    bail!("conflicting version entries in oxidepad.exe.sha256");
                }
                version = Some(v);
            }
            continue;
        }

        if let Some(rest) = strip_ascii_prefix_ignore_case(line, "sha256=")
            .or_else(|| strip_ascii_prefix_ignore_case(line, "sha256:"))
        {
            let normalized = normalize_sha256_hex(rest)?;
            if let Some(existing) = kv_sha256.as_deref()
                && existing != normalized
            {
                bail!("conflicting sha256 entries in oxidepad.exe.sha256");
            }
            kv_sha256 = Some(normalized);
            continue;
        }

        if let Some(rest) = strip_ascii_prefix_ignore_case(line, "file=")
            .or_else(|| strip_ascii_prefix_ignore_case(line, "file:"))
        {
            let f = rest.trim();
            if !f.is_empty() {
                kv_filename = Some(f.to_owned());
            }
            continue;
        }

        // Standard `<64-hex>  <filename>` or bare `<64-hex>` line.
        let mut parts = line.split_whitespace();
        if let Some(first) = parts.next()
            && let Ok(normalized) = normalize_sha256_hex(first)
        {
            if let Some(file_token) = parts.next() {
                let cleaned = file_token.trim_start_matches('*');
                if !cleaned.is_empty() {
                    let key = cleaned.to_ascii_lowercase();
                    if let Some(existing) = file_hashes.get(&key)
                        && existing != &normalized
                    {
                        bail!("conflicting SHA-256 entries for '{cleaned}' in oxidepad.exe.sha256");
                    }
                    if first_filename.is_none() {
                        first_filename = Some(cleaned.to_owned());
                    }
                    file_hashes.insert(key, normalized);
                    continue;
                }
            }
            if let Some(existing) = bare_sha256.as_deref()
                && existing != normalized
            {
                bail!("conflicting unnamed SHA-256 entries in oxidepad.exe.sha256");
            }
            bare_sha256 = Some(normalized);
        }
    }

    if let Some(hash) = kv_sha256 {
        if let Some(file) = kv_filename.clone() {
            let key = file.to_ascii_lowercase();
            if let Some(existing) = file_hashes.get(&key)
                && existing != &hash
            {
                bail!("conflicting SHA-256 entries for '{file}' in oxidepad.exe.sha256");
            }
            if first_filename.is_none() {
                first_filename = Some(file);
            }
            file_hashes.insert(key, hash);
        } else {
            if let Some(existing) = bare_sha256.as_deref()
                && existing != hash
            {
                bail!("conflicting unnamed SHA-256 entries in oxidepad.exe.sha256");
            }
            bare_sha256 = Some(hash);
        }
    }

    let (primary_sha256, primary_filename) = if let Some(exe_hash) = file_hashes.get("oxidepad.exe")
    {
        (exe_hash.clone(), Some("oxidepad.exe".to_owned()))
    } else if let Some(first_name) = first_filename {
        let key = first_name.to_ascii_lowercase();
        let hash = file_hashes
            .get(&key)
            .cloned()
            .context("oxidepad.exe.sha256 did not contain a valid SHA-256 hash")?;
        (hash, Some(first_name))
    } else if let Some(hash) = bare_sha256 {
        (hash, kv_filename)
    } else {
        bail!("oxidepad.exe.sha256 did not contain a valid SHA-256 hash");
    };

    Ok(ExpectedChecksum {
        version,
        sha256: primary_sha256,
        filename: primary_filename,
        file_hashes,
    })
}

/// Computes the uppercase hexadecimal SHA-256 hash of `path` using streaming 64 KiB reads.
pub fn compute_file_sha256(path: &Path) -> Result<String> {
    let mut file = File::open(path)
        .with_context(|| format!("failed to open '{}' for SHA-256 hashing", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];

    loop {
        let read = file
            .read(&mut buf)
            .with_context(|| format!("failed reading '{}' while hashing", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buf[..read]);
    }

    let digest = hasher.finalize();
    let mut hex = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02X}");
    }
    Ok(hex)
}

/// Self-contained FIPS 180-4 SHA-256 streaming hasher (zero external crate dependencies).
struct Sha256 {
    state: [u32; 8],
    buffer: [u8; 64],
    buffer_len: usize,
    total_len: u64,
}

impl Sha256 {
    const INIT_STATE: [u32; 8] = [
        0x6a09_e667,
        0xbb67_ae85,
        0x3c6e_f372,
        0xa54f_f53a,
        0x510e_527f,
        0x9b05_688c,
        0x1f83_d9ab,
        0x5be0_cd19,
    ];

    const K: [u32; 64] = [
        0x428a_2f98, 0x7137_4491, 0xb5c0_fbcf, 0xe9b5_dba5, 0x3956_c25b, 0x59f1_11f1, 0x923f_82a4,
        0xab1c_5ed5, 0xd807_aa98, 0x1283_5b01, 0x2431_85be, 0x550c_7dc3, 0x72be_5d74, 0x80de_b1fe,
        0x9bdc_06a7, 0xc19b_f174, 0xe49b_69c1, 0xefbe_4786, 0x0fc1_9dc6, 0x240c_a1cc, 0x2de9_2c6f,
        0x4a74_84aa, 0x5cb0_a9dc, 0x76f9_88da, 0x983e_5152, 0xa831_c66d, 0xb003_27c8, 0xbf59_7fc7,
        0xc6e0_0bf3, 0xd5a7_9147, 0x06ca_6351, 0x1429_2967, 0x27b7_0a85, 0x2e1b_2138, 0x4d2c_6dfc,
        0x5338_0d13, 0x650a_7354, 0x766a_0abb, 0x81c2_c92e, 0x9272_2c85, 0xa2bf_e8a1, 0xa81a_664b,
        0xc24b_8b70, 0xc76c_51a3, 0xd192_e819, 0xd699_0624, 0xf40e_3585, 0x106a_a070, 0x19a4_c116,
        0x1e37_6c08, 0x2748_774c, 0x34b0_bcb5, 0x391c_0cb3, 0x4ed8_aa4a, 0x5b9c_ca4f, 0x682e_6ff3,
        0x748f_82ee, 0x78a5_636f, 0x84c8_7814, 0x8cc7_0208, 0x90be_fffa, 0xa450_6ceb, 0xbef9_a3f7,
        0xc671_78f2,
    ];

    fn new() -> Self {
        Self {
            state: Self::INIT_STATE,
            buffer: [0u8; 64],
            buffer_len: 0,
            total_len: 0,
        }
    }

    fn update(&mut self, mut input: &[u8]) {
        self.total_len = self.total_len.wrapping_add(input.len() as u64);

        if self.buffer_len > 0 {
            let take = (64 - self.buffer_len).min(input.len());
            self.buffer[self.buffer_len..self.buffer_len + take].copy_from_slice(&input[..take]);
            self.buffer_len += take;
            input = &input[take..];

            if self.buffer_len == 64 {
                let block = self.buffer;
                self.compress(&block);
                self.buffer_len = 0;
            }
        }

        let (chunks, remainder) = input.as_chunks::<64>();
        for block in chunks {
            self.compress(block);
        }
        input = remainder;

        if !input.is_empty() {
            self.buffer[..input.len()].copy_from_slice(input);
            self.buffer_len = input.len();
        }
    }

    fn finalize(mut self) -> [u8; 32] {
        let bit_len = self.total_len.wrapping_mul(8);
        self.buffer[self.buffer_len] = 0x80;
        self.buffer_len += 1;

        if self.buffer_len > 56 {
            self.buffer[self.buffer_len..64].fill(0);
            let block = self.buffer;
            self.compress(&block);
            self.buffer_len = 0;
        }

        self.buffer[self.buffer_len..56].fill(0);
        self.buffer[56..64].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buffer;
        self.compress(&block);

        let mut out = [0u8; 32];
        for (i, &word) in self.state.iter().enumerate() {
            out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
        }
        out
    }

    fn compress(&mut self, block: &[u8; 64]) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                block[i * 4],
                block[i * 4 + 1],
                block[i * 4 + 2],
                block[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.state;
        for (&k_i, &w_i) in Self::K.iter().zip(w.iter()) {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k_i)
                .wrapping_add(w_i);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        self.state[0] = self.state[0].wrapping_add(a);
        self.state[1] = self.state[1].wrapping_add(b);
        self.state[2] = self.state[2].wrapping_add(c);
        self.state[3] = self.state[3].wrapping_add(d);
        self.state[4] = self.state[4].wrapping_add(e);
        self.state[5] = self.state[5].wrapping_add(f);
        self.state[6] = self.state[6].wrapping_add(g);
        self.state[7] = self.state[7].wrapping_add(h);
    }
}

/// Compares two SHA-256 hexadecimal digests after normalization using constant-time equality.
/// Returns `false` if either input is not a valid 64-character hex digest.
pub fn hashes_match(a: &str, b: &str) -> bool {
    let Ok(norm_a) = normalize_sha256_hex(a) else {
        return false;
    };
    let Ok(norm_b) = normalize_sha256_hex(b) else {
        return false;
    };
    constant_time_ascii_eq(norm_a.as_bytes(), norm_b.as_bytes())
}

/// Result of comparing locally installed executable SHA-256 hashes against remote manifests.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestHashComparison {
    pub expected_exe_hash: String,
    pub local_exe_hash: Option<String>,
    pub expected_updater_hash: Option<String>,
    pub local_updater_hash: Option<String>,
    pub manifest_version: Option<String>,
}

impl ManifestHashComparison {
    /// Returns `true` when the main executable is missing locally or its SHA-256 differs
    /// from the remote manifest.
    pub fn exe_differs(&self) -> bool {
        match self.local_exe_hash.as_deref() {
            Some(local) => !hashes_match(local, &self.expected_exe_hash),
            None => true,
        }
    }

    /// Returns `true` when the local updater binary exists and its SHA-256 differs from
    /// its remote manifest hash.
    pub fn updater_differs(&self) -> bool {
        match (
            self.local_updater_hash.as_deref(),
            self.expected_updater_hash.as_deref(),
        ) {
            (Some(local), Some(expected)) => !hashes_match(local, expected),
            _ => false,
        }
    }

    /// Returns `true` when any tracked local executable differs from the remote manifest.
    pub fn update_needed(&self) -> bool {
        self.exe_differs() || self.updater_differs()
    }
}

/// Verification outcome for a single installed executable compared against its remote manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinaryHashStatus {
    Verified,
    Mismatch,
    MissingLocal,
    ManifestUnavailable,
}

impl BinaryHashStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Verified => "Verified",
            Self::Mismatch => "Mismatch",
            Self::MissingLocal => "Not Found",
            Self::ManifestUnavailable => "Manifest Unavailable",
        }
    }
}

/// Detailed local vs. manifest SHA-256 comparison for one binary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BinaryHashResult {
    pub filename: String,
    pub local_sha256: Option<String>,
    pub manifest_sha256: Option<String>,
    pub status: BinaryHashStatus,
}

/// Complete hash verification summary for an OxidePad installation folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HashVerificationReport {
    pub install_dir: String,
    pub binaries: Vec<BinaryHashResult>,
}

impl HashVerificationReport {
    pub fn all_verified(&self) -> bool {
        !self.binaries.is_empty()
            && self
                .binaries
                .iter()
                .all(|b| b.status == BinaryHashStatus::Verified)
    }

    pub fn has_mismatch(&self) -> bool {
        self.binaries
            .iter()
            .any(|b| b.status == BinaryHashStatus::Mismatch)
    }

    pub fn format_clipboard_report(&self) -> String {
        let mut out = format!("OxidePad Hash Verification\nInstall Folder: {}\n", self.install_dir);
        for bin in &self.binaries {
            out.push_str(&format!(
                "\n{} [{}]\n  Local:    {}\n  Manifest: {}\n",
                bin.filename,
                bin.status.label(),
                bin.local_sha256.as_deref().unwrap_or("<not found>"),
                bin.manifest_sha256.as_deref().unwrap_or("<unavailable>"),
            ));
        }
        out
    }
}

/// Verifies `path`'s SHA-256 hash against `expected_hex`, returning `(is_match, actual_hex)`.
pub fn verify_file_sha256(path: &Path, expected_hex: &str) -> Result<(bool, String)> {
    let expected = normalize_sha256_hex(expected_hex)?;
    let actual = compute_file_sha256(path)?;
    let is_match = constant_time_ascii_eq(expected.as_bytes(), actual.as_bytes());
    Ok((is_match, actual))
}

/// Formats the canonical contents of `oxidepad.exe.sha256` for a single file.
pub fn format_sha256_manifest(version: &str, filename: &str, sha256_hex: &str) -> Result<String> {
    format_multi_sha256_manifest(version, &[(filename, sha256_hex)])
}

/// Formats `oxidepad.exe.sha256` containing one or more `(filename, sha256_hex)` entries.
pub fn format_multi_sha256_manifest(version: &str, entries: &[(&str, &str)]) -> Result<String> {
    if entries.is_empty() {
        bail!("checksum manifest must include at least one file entry");
    }
    let normalized_version = normalize_display_version(version);
    let mut out = format!("# OxidePad SHA-256 Checksum\n# Version: {normalized_version}\n");
    for &(filename, sha256_hex) in entries {
        let normalized_hash = normalize_sha256_hex(sha256_hex)?;
        out.push_str(&format!("{normalized_hash}  {filename}\n"));
    }
    Ok(out)
}

/// Byte-safe ASCII case-insensitive prefix stripper (never panics on multi-byte UTF-8 input).
fn strip_ascii_prefix_ignore_case<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    debug_assert!(prefix.is_ascii());
    let head = input.as_bytes().get(..prefix.len())?;
    if head.eq_ignore_ascii_case(prefix.as_bytes()) {
        // Safe to slice because `prefix` is pure ASCII and matched byte-for-byte.
        Some(input[prefix.len()..].trim())
    } else {
        None
    }
}

fn constant_time_ascii_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff: u8 = 0;
    for (&x, &y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}
