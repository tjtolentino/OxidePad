use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, bail};
use crc32fast::Hasher as Crc32Hasher;
use flate2::read::DeflateDecoder;

use crate::updater::installer::is_safe_archive_entry_path;
use crate::updater::runner::UPDATER_EXE_NAME;

const ZIP_LOCAL_FILE_HEADER_SIG: [u8; 4] = [0x50, 0x4b, 0x03, 0x04];
const ZIP_CENTRAL_DIR_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const ZIP_EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];

const COMPRESSION_STORED: u16 = 0;
const COMPRESSION_DEFLATE: u16 = 8;

pub const MAX_ZIP_ENTRIES: usize = 2_000;
pub const MAX_ZIP_UNCOMPRESSED_BYTES: u64 = 512 * 1024 * 1024;
const MAX_CENTRAL_DIR_BYTES: u64 = 4 * 1024 * 1024;
const MAX_EOCD_SEARCH_WINDOW: usize = 65_557;
const WIN_FILE_ATTR_REPARSE_POINT: u32 = 0x0400;

/// Strict allowlist for release archive payload files (relative to payload root, forward-slash
/// normalized). Prevents untrusted or side-loaded binaries/DLLs/scripts from being extracted.
pub fn is_allowed_release_entry_path(rel_path: &str, expected_exe_name: &str) -> bool {
    let normalized = rel_path.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }

    let segments: Vec<&str> = trimmed.split('/').collect();
    match segments.as_slice() {
        [file] => {
            file.eq_ignore_ascii_case(expected_exe_name)
                || file.eq_ignore_ascii_case(UPDATER_EXE_NAME)
        }
        [dir, sub, file] if dir.eq_ignore_ascii_case("plugins") => {
            let lower_file = file.to_ascii_lowercase();
            if sub.eq_ignore_ascii_case("syntax") || sub.eq_ignore_ascii_case("themes") {
                lower_file.ends_with(".toml") && lower_file.len() > 5
            } else if sub.eq_ignore_ascii_case("icons") {
                lower_file.ends_with(".ico") && lower_file.len() > 4
            } else {
                false
            }
        }
        _ => false,
    }
}

fn is_allowed_release_dir_path(rel_path: &str) -> bool {
    let normalized = rel_path.replace('\\', "/");
    let trimmed = normalized.trim_end_matches('/');
    let segments: Vec<&str> = trimmed.split('/').collect();
    match segments.as_slice() {
        [dir] => dir.eq_ignore_ascii_case("plugins"),
        [dir, sub] if dir.eq_ignore_ascii_case("plugins") => {
            sub.eq_ignore_ascii_case("syntax")
                || sub.eq_ignore_ascii_case("themes")
                || sub.eq_ignore_ascii_case("icons")
        }
        _ => false,
    }
}

/// Result of safely extracting a validated release ZIP archive into a staging directory.
#[derive(Debug, Clone)]
pub struct ExtractedArchive {
    /// Root directory containing `oxidepad.exe` (automatically unwraps a single wrapper folder).
    pub payload_root: PathBuf,
    /// Relative paths of all extracted files under `payload_root`.
    pub relative_files: Vec<PathBuf>,
}

#[derive(Debug)]
struct CentralDirEntry {
    name: String,
    is_dir: bool,
    compression_method: u16,
    expected_crc32: u32,
    compressed_size: u64,
    uncompressed_size: u64,
    local_header_offset: u64,
}

/// Validates a ZIP archive's Central Directory and confirms it contains `expected_exe_name`
/// safely without Zip Slip or zip-bomb payloads.
pub fn validate_zip_archive(zip_path: &Path, expected_exe_name: &str) -> Result<()> {
    let mut file = File::open(zip_path)
        .with_context(|| format!("failed to open archive '{}'", zip_path.display()))?;
    let _ = parse_central_directory(&mut file, expected_exe_name)?;
    Ok(())
}

/// Safely extracts a release ZIP archive into `dest_dir`, verifying CRC-32 checksums,
/// enforcing strict size limits, rejecting symlinks and path traversal, and resolving an
/// optional single top-level wrapper folder.
pub fn extract_update_zip(
    zip_path: &Path,
    dest_dir: &Path,
    expected_exe_name: &str,
) -> Result<ExtractedArchive> {
    let mut file = File::open(zip_path)
        .with_context(|| format!("failed to open archive '{}'", zip_path.display()))?;
    let (entries, wrapper_dir) = parse_central_directory(&mut file, expected_exe_name)?;

    fs::create_dir_all(dest_dir).with_context(|| {
        format!(
            "failed to create extraction staging directory '{}'",
            dest_dir.display()
        )
    })?;
    let canonical_dest = fs::canonicalize(dest_dir).unwrap_or_else(|_| dest_dir.to_path_buf());

    let mut total_written: u64 = 0;

    for entry in &entries {
        let normalized_name = entry.name.replace('\\', "/");
        let trimmed = normalized_name.trim_end_matches('/');
        if trimmed.is_empty() {
            continue;
        }

        let target_path = build_safe_child_path(&canonical_dest, trimmed)?;

        if entry.is_dir {
            fs::create_dir_all(&target_path)?;
            continue;
        }

        if let Some(parent) = target_path.parent() {
            fs::create_dir_all(parent)?;
        }

        let bytes_written = extract_single_entry(&mut file, entry, &target_path)?;
        total_written = total_written.saturating_add(bytes_written);
        if total_written > MAX_ZIP_UNCOMPRESSED_BYTES {
            bail!("extracted ZIP contents exceeded maximum safety limit");
        }
    }

    let payload_root = match wrapper_dir {
        Some(folder) => canonical_dest.join(folder),
        None => canonical_dest,
    };

    let mut relative_files = Vec::new();
    collect_relative_files(&payload_root, &payload_root, &mut relative_files)?;
    relative_files.sort();

    if !payload_root.join(expected_exe_name).is_file() {
        bail!(
            "extracted archive is missing expected executable '{}'",
            expected_exe_name
        );
    }

    Ok(ExtractedArchive {
        payload_root,
        relative_files,
    })
}

fn parse_central_directory(
    file: &mut File,
    expected_exe_name: &str,
) -> Result<(Vec<CentralDirEntry>, Option<String>)> {
    let file_len = file.metadata()?.len();
    if file_len < 22 {
        bail!("downloaded file is too small to be a valid ZIP archive");
    }

    let mut magic = [0u8; 4];
    file.seek(SeekFrom::Start(0))?;
    file.read_exact(&mut magic)?;
    if magic != ZIP_LOCAL_FILE_HEADER_SIG {
        bail!("downloaded file is not a valid ZIP archive");
    }

    let search_len = (file_len as usize).min(MAX_EOCD_SEARCH_WINDOW);
    file.seek(SeekFrom::Start(file_len - search_len as u64))?;
    let mut tail = vec![0u8; search_len];
    file.read_exact(&mut tail)?;

    // Scan backwards for the End of Central Directory (EOCD) record.
    let eocd_pos = (0..=tail.len().saturating_sub(22))
        .rev()
        .find(|&pos| {
            if tail[pos..pos + 4] != ZIP_EOCD_SIG {
                return false;
            }
            let comment_len = u16::from_le_bytes([tail[pos + 20], tail[pos + 21]]) as usize;
            pos + 22 + comment_len == tail.len()
        })
        .context("ZIP archive is missing a valid End of Central Directory record")?;

    let entry_count = u16::from_le_bytes([tail[eocd_pos + 10], tail[eocd_pos + 11]]) as usize;
    let cd_size = u32::from_le_bytes([
        tail[eocd_pos + 12],
        tail[eocd_pos + 13],
        tail[eocd_pos + 14],
        tail[eocd_pos + 15],
    ]) as u64;
    let cd_offset = u32::from_le_bytes([
        tail[eocd_pos + 16],
        tail[eocd_pos + 17],
        tail[eocd_pos + 18],
        tail[eocd_pos + 19],
    ]) as u64;

    if entry_count == 0 {
        bail!("ZIP archive contains no files");
    }
    if entry_count > MAX_ZIP_ENTRIES {
        bail!("ZIP archive exceeds maximum allowed entry count ({MAX_ZIP_ENTRIES})");
    }
    if cd_size > MAX_CENTRAL_DIR_BYTES {
        bail!("ZIP Central Directory exceeds maximum allowed size ({MAX_CENTRAL_DIR_BYTES} bytes)");
    }
    if cd_offset.saturating_add(cd_size) > file_len {
        bail!("ZIP Central Directory points past end of file");
    }

    file.seek(SeekFrom::Start(cd_offset))?;
    let mut cd_bytes = vec![0u8; cd_size as usize];
    file.read_exact(&mut cd_bytes)?;

    let mut cursor = 0usize;
    let mut total_uncompressed: u64 = 0;
    let mut has_root_exe = false;
    let mut has_root_files = false;
    let mut top_level_dirs: HashSet<String> = HashSet::new();
    let mut wrapper_candidate_exact: Option<String> = None;
    let mut nested_exe_parents: HashSet<String> = HashSet::new();
    let mut seen_normalized_entries: HashSet<String> = HashSet::new();
    let mut entries = Vec::with_capacity(entry_count);

    for _ in 0..entry_count {
        if cursor + 46 > cd_bytes.len() {
            bail!("truncated ZIP Central Directory header");
        }
        if cd_bytes[cursor..cursor + 4] != ZIP_CENTRAL_DIR_SIG {
            bail!("corrupted ZIP Central Directory signature");
        }

        let version_made_by = u16::from_le_bytes([cd_bytes[cursor + 4], cd_bytes[cursor + 5]]);
        let flags = u16::from_le_bytes([cd_bytes[cursor + 8], cd_bytes[cursor + 9]]);
        let compression_method = u16::from_le_bytes([cd_bytes[cursor + 10], cd_bytes[cursor + 11]]);
        let expected_crc32 = u32::from_le_bytes([
            cd_bytes[cursor + 16],
            cd_bytes[cursor + 17],
            cd_bytes[cursor + 18],
            cd_bytes[cursor + 19],
        ]);
        let compressed_size = u32::from_le_bytes([
            cd_bytes[cursor + 20],
            cd_bytes[cursor + 21],
            cd_bytes[cursor + 22],
            cd_bytes[cursor + 23],
        ]) as u64;
        let uncompressed_size = u32::from_le_bytes([
            cd_bytes[cursor + 24],
            cd_bytes[cursor + 25],
            cd_bytes[cursor + 26],
            cd_bytes[cursor + 27],
        ]) as u64;
        let name_len = u16::from_le_bytes([cd_bytes[cursor + 28], cd_bytes[cursor + 29]]) as usize;
        let extra_len = u16::from_le_bytes([cd_bytes[cursor + 30], cd_bytes[cursor + 31]]) as usize;
        let comment_len =
            u16::from_le_bytes([cd_bytes[cursor + 32], cd_bytes[cursor + 33]]) as usize;
        let external_attrs = u32::from_le_bytes([
            cd_bytes[cursor + 38],
            cd_bytes[cursor + 39],
            cd_bytes[cursor + 40],
            cd_bytes[cursor + 41],
        ]);
        let local_header_offset = u32::from_le_bytes([
            cd_bytes[cursor + 42],
            cd_bytes[cursor + 43],
            cd_bytes[cursor + 44],
            cd_bytes[cursor + 45],
        ]) as u64;

        let name_start = cursor + 46;
        let name_end = name_start + name_len;
        let next_cursor = name_end + extra_len + comment_len;
        if next_cursor > cd_bytes.len() {
            bail!("truncated ZIP Central Directory entry metadata");
        }

        // Reject encrypted ZIP entries (bit 0 of general purpose bit flag).
        if flags & 0x0001 != 0 {
            bail!("encrypted ZIP entries are not supported");
        }

        // Reject Unix/macOS symlinks (host OS 3 or 19, S_IFLNK == 0o120000) and Windows reparse points.
        let host_os = version_made_by >> 8;
        let unix_mode = (external_attrs >> 16) & 0o170000;
        if matches!(host_os, 3 | 19) && unix_mode == 0o120000 {
            bail!("ZIP archive contains disallowed symbolic link entry");
        }
        if matches!(host_os, 0 | 10 | 14) && (external_attrs & WIN_FILE_ATTR_REPARSE_POINT) != 0 {
            bail!("ZIP archive contains disallowed Windows reparse point entry");
        }

        let name = std::str::from_utf8(&cd_bytes[name_start..name_end])
            .context("ZIP entry filename is not valid UTF-8")?
            .to_owned();

        if !is_safe_archive_entry_path(&name) {
            bail!("ZIP archive contains unsafe entry path '{name}'");
        }

        let normalized_key = name
            .replace('\\', "/")
            .trim_end_matches('/')
            .to_ascii_lowercase();
        if !seen_normalized_entries.insert(normalized_key) {
            bail!("ZIP archive contains duplicate or case-colliding entry '{name}'");
        }

        if compressed_size == u32::MAX as u64
            || uncompressed_size == u32::MAX as u64
            || local_header_offset == u32::MAX as u64
        {
            bail!("ZIP64 archives are not supported for OxidePad release packages");
        }

        total_uncompressed = total_uncompressed.saturating_add(uncompressed_size);
        if total_uncompressed > MAX_ZIP_UNCOMPRESSED_BYTES {
            bail!("ZIP archive uncompressed size exceeds safety limit");
        }

        let normalized = name.replace('\\', "/");
        let is_dir = normalized.ends_with('/');
        let trimmed = normalized.trim_end_matches('/');
        let segments: Vec<&str> = trimmed.split('/').collect();

        if segments.len() == 1 {
            if is_dir {
                top_level_dirs.insert(segments[0].to_ascii_lowercase());
                if wrapper_candidate_exact.is_none() {
                    wrapper_candidate_exact = Some(segments[0].to_owned());
                }
            } else {
                has_root_files = true;
                if segments[0].eq_ignore_ascii_case(expected_exe_name) {
                    has_root_exe = true;
                }
            }
        } else {
            top_level_dirs.insert(segments[0].to_ascii_lowercase());
            if wrapper_candidate_exact.is_none() {
                wrapper_candidate_exact = Some(segments[0].to_owned());
            }
            if !is_dir
                && segments.len() == 2
                && segments[1].eq_ignore_ascii_case(expected_exe_name)
            {
                nested_exe_parents.insert(segments[0].to_ascii_lowercase());
            }
        }

        if !is_dir && !matches!(compression_method, COMPRESSION_STORED | COMPRESSION_DEFLATE) {
            bail!(
                "unsupported ZIP compression method {} for entry '{}'",
                compression_method,
                name
            );
        }

        entries.push(CentralDirEntry {
            name,
            is_dir,
            compression_method,
            expected_crc32,
            compressed_size,
            uncompressed_size,
            local_header_offset,
        });

        cursor = next_cursor;
    }

    let has_single_wrapper_exe =
        !has_root_files && top_level_dirs.len() == 1 && nested_exe_parents.len() == 1;

    if !has_root_exe && !has_single_wrapper_exe {
        bail!("update archive does not contain '{expected_exe_name}'");
    }

    let wrapper_dir = if has_root_exe {
        None
    } else {
        wrapper_candidate_exact
    };

    // Enforce strict payload allowlist on every entry relative to the payload root so
    // untrusted DLLs, scripts, or unexpected executables cannot be dropped into install_dir.
    for entry in &entries {
        let normalized = entry.name.replace('\\', "/");
        let trimmed = normalized.trim_end_matches('/');
        let rel = match wrapper_dir.as_deref() {
            Some(wrapper) => {
                if trimmed.eq_ignore_ascii_case(wrapper) && entry.is_dir {
                    continue;
                }
                let prefix = format!("{wrapper}/");
                if trimmed.len() >= prefix.len()
                    && trimmed.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
                {
                    &trimmed[prefix.len()..]
                } else {
                    bail!(
                        "ZIP archive entry '{}' is outside wrapper folder '{}'",
                        entry.name,
                        wrapper
                    );
                }
            }
            None => trimmed,
        };

        if entry.is_dir {
            if !is_allowed_release_dir_path(rel) {
                bail!("ZIP archive contains disallowed directory '{}'", entry.name);
            }
        } else if !is_allowed_release_entry_path(rel, expected_exe_name) {
            bail!(
                "ZIP archive contains disallowed file '{}' (only {}, {}, and plugins/{{syntax,themes,icons}} assets are permitted)",
                entry.name,
                expected_exe_name,
                UPDATER_EXE_NAME
            );
        }
    }

    Ok((entries, wrapper_dir))
}

fn extract_single_entry(
    file: &mut File,
    entry: &CentralDirEntry,
    dest_path: &Path,
) -> Result<u64> {
    file.seek(SeekFrom::Start(entry.local_header_offset))
        .with_context(|| format!("failed seeking to ZIP entry '{}'", entry.name))?;

    let mut local_header = [0u8; 30];
    file.read_exact(&mut local_header)
        .with_context(|| format!("truncated local ZIP header for '{}'", entry.name))?;
    if local_header[0..4] != ZIP_LOCAL_FILE_HEADER_SIG {
        bail!("corrupted local ZIP header signature for '{}'", entry.name);
    }

    let local_name_len = u16::from_le_bytes([local_header[26], local_header[27]]) as u64;
    let local_extra_len = u16::from_le_bytes([local_header[28], local_header[29]]) as u64;
    let data_offset = entry
        .local_header_offset
        .checked_add(30)
        .and_then(|v| v.checked_add(local_name_len))
        .and_then(|v| v.checked_add(local_extra_len))
        .context("ZIP local header offset overflow")?;

    file.seek(SeekFrom::Start(data_offset))?;
    let out_file = File::create(dest_path)
        .with_context(|| format!("failed to create extracted file '{}'", dest_path.display()))?;
    let mut out = BufWriter::with_capacity(64 * 1024, out_file);

    let mut crc = Crc32Hasher::new();
    let written = match entry.compression_method {
        COMPRESSION_STORED => {
            if entry.compressed_size != entry.uncompressed_size {
                bail!(
                    "stored ZIP entry '{}' has mismatched compressed and uncompressed sizes",
                    entry.name
                );
            }
            let reader = BufReader::with_capacity(64 * 1024, file.take(entry.compressed_size));
            copy_limited_with_crc(reader, &mut out, &mut crc, entry.uncompressed_size)?
        }
        COMPRESSION_DEFLATE => {
            let compressed_reader =
                BufReader::with_capacity(64 * 1024, file.take(entry.compressed_size));
            let decoder = DeflateDecoder::new(compressed_reader);
            copy_limited_with_crc(decoder, &mut out, &mut crc, entry.uncompressed_size)?
        }
        other => bail!("unsupported ZIP compression method {other}"),
    };

    out.flush()?;

    if written != entry.uncompressed_size {
        bail!(
            "extracted size mismatch for '{}' (expected {} bytes, got {})",
            entry.name,
            entry.uncompressed_size,
            written
        );
    }

    let actual_crc = crc.finalize();
    if actual_crc != entry.expected_crc32 {
        bail!(
            "CRC-32 mismatch for '{}' (expected {:08X}, got {:08X})",
            entry.name,
            entry.expected_crc32,
            actual_crc
        );
    }

    Ok(written)
}

fn copy_limited_with_crc<R: Read, W: Write>(
    mut reader: R,
    writer: &mut W,
    crc: &mut Crc32Hasher,
    expected_max_bytes: u64,
) -> Result<u64> {
    let mut buf = [0u8; 64 * 1024];
    let mut total: u64 = 0;

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        total = total.saturating_add(n as u64);
        if total > expected_max_bytes {
            bail!("decompressed ZIP entry exceeded declared uncompressed size");
        }
        crc.update(&buf[..n]);
        writer.write_all(&buf[..n])?;
    }

    Ok(total)
}

fn build_safe_child_path(root: &Path, normalized_rel: &str) -> Result<PathBuf> {
    let mut candidate = root.to_path_buf();
    for segment in normalized_rel.split('/') {
        if segment.is_empty() || segment == "." || segment == ".." {
            bail!("unsafe relative path segment '{segment}'");
        }
        candidate.push(segment);
    }
    if !candidate.starts_with(root) {
        bail!("resolved extraction path escapes staging directory");
    }
    Ok(candidate)
}

fn collect_relative_files(root: &Path, current: &Path, out: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(current)? {
        let entry = entry?;
        let file_type = entry.file_type()?;
        if file_type.is_symlink() {
            bail!(
                "refusing to traverse symlink '{}' inside staging directory",
                entry.path().display()
            );
        }
        let path = entry.path();
        if file_type.is_dir() {
            collect_relative_files(root, &path, out)?;
        } else if file_type.is_file() {
            let rel = path
                .strip_prefix(root)
                .context("extracted file escaped payload root")?;
            out.push(rel.to_path_buf());
        }
    }
    Ok(())
}
