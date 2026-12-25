use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use anyhow::{Context, Result, bail};

use crate::updater::version::{ParsedHttpsUrl, validate_https_github_url};

pub const MAX_RELEASE_JSON_BYTES: u64 = 1024 * 1024;
pub const MAX_CHECKSUM_BYTES: u64 = 64 * 1024;
pub const MAX_UPDATE_ZIP_BYTES: u64 = 100 * 1024 * 1024;
pub const MAX_HTTPS_REDIRECTS: usize = 5;

/// Resolves a redirect `Location` header relative to `current` and strictly validates
/// that the resulting target URL uses HTTPS on port 443 and a trusted GitHub host.
pub fn resolve_redirect_url(current: &ParsedHttpsUrl, location: &str) -> Result<String> {
    let trimmed = location.trim();
    if trimmed.is_empty() {
        bail!("redirect response contained an empty Location header");
    }

    let resolved = if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        trimmed.to_owned()
    } else if let Some(rest) = trimmed.strip_prefix("//") {
        format!("https://{rest}")
    } else if trimmed.starts_with('/') {
        format!("https://{}{trimmed}", current.host)
    } else {
        let base_path = current
            .path_and_query
            .split('?')
            .next()
            .unwrap_or("/");
        let dir = match base_path.rfind('/') {
            Some(idx) => &base_path[..=idx],
            None => "/",
        };
        format!("https://{}{dir}{trimmed}", current.host)
    };

    // Validate the final redirect target before any network request is made.
    let _ = validate_https_github_url(&resolved)?;
    Ok(resolved)
}

/// Fetches a GitHub HTTPS endpoint into memory, enforcing a strict byte limit.
pub fn fetch_github_json(url: &str, user_agent: &str) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    https_get_to_writer(
        url,
        user_agent,
        &[
            ("Accept", "application/vnd.github+json"),
            ("X-GitHub-Api-Version", "2022-11-28"),
        ],
        MAX_RELEASE_JSON_BYTES,
        15_000,
        &mut buf,
    )?;
    Ok(buf)
}

/// Fetches a small UTF-8 text file (such as `oxidepad.exe.sha256`) from a trusted GitHub HTTPS URL.
pub fn fetch_github_text(url: &str, user_agent: &str) -> Result<String> {
    let mut buf = Vec::new();
    https_get_to_writer(
        url,
        user_agent,
        &[("Accept", "text/plain")],
        MAX_CHECKSUM_BYTES,
        15_000,
        &mut buf,
    )?;
    String::from_utf8(buf).context("downloaded GitHub text file is not valid UTF-8")
}

/// Streams a GitHub release asset directly to `dest_path`, enforcing a strict byte limit.
pub fn download_github_asset(url: &str, user_agent: &str, dest_path: &Path) -> Result<u64> {
    let file = File::create(dest_path)
        .with_context(|| format!("failed to create download file '{}'", dest_path.display()))?;
    let mut writer = BufWriter::with_capacity(128 * 1024, file);
    let bytes_written = https_get_to_writer(
        url,
        user_agent,
        &[("Accept", "application/octet-stream")],
        MAX_UPDATE_ZIP_BYTES,
        120_000,
        &mut writer,
    )?;
    writer
        .flush()
        .context("failed to flush downloaded update archive")?;
    if bytes_written == 0 {
        bail!("downloaded update archive is empty");
    }
    Ok(bytes_written)
}

#[cfg(target_os = "windows")]
fn https_get_to_writer<W: Write>(
    url: &str,
    user_agent: &str,
    headers: &[(&str, &str)],
    max_bytes: u64,
    timeout_ms: i32,
    writer: &mut W,
) -> Result<u64> {
    winhttp_client::get_to_writer(url, user_agent, headers, max_bytes, timeout_ms, writer)
}

#[cfg(not(target_os = "windows"))]
fn https_get_to_writer<W: Write>(
    url: &str,
    user_agent: &str,
    headers: &[(&str, &str)],
    max_bytes: u64,
    timeout_ms: i32,
    writer: &mut W,
) -> Result<u64> {
    use std::process::Command;

    let mut current_url = url.to_owned();
    let timeout_secs = (timeout_ms / 1000).max(1).to_string();

    for _hop in 0..=MAX_HTTPS_REDIRECTS {
        let parsed = validate_https_github_url(&current_url)?;
        let mut cmd = Command::new("curl");
        cmd.args([
            "--silent",
            "--show-error",
            "--include",
            "--proto",
            "=https",
            "--max-redirs",
            "0",
            "--max-time",
            &timeout_secs,
            "--max-filesize",
            &max_bytes.to_string(),
            "--user-agent",
            user_agent,
        ]);
        for (name, value) in headers {
            cmd.arg("--header").arg(format!("{name}: {value}"));
        }
        cmd.arg(&current_url);

        let output = cmd.output().context("failed to invoke curl for HTTPS request")?;
        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            bail!("HTTPS request failed: {}", stderr.trim());
        }

        let (header_block, body) = split_http_headers_and_body(&output.stdout)?;
        let status_code = parse_http_status_code(header_block)?;

        if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
            let location = extract_location_header(header_block)
                .context("redirect response missing Location header")?;
            current_url = resolve_redirect_url(&parsed, location)?;
            continue;
        }
        if status_code != 200 {
            bail!("GitHub returned HTTP status {status_code}");
        }
        if body.len() as u64 > max_bytes {
            bail!("response exceeded maximum allowed size of {max_bytes} bytes");
        }
        writer.write_all(body)?;
        return Ok(body.len() as u64);
    }

    bail!("exceeded maximum allowed HTTPS redirects ({MAX_HTTPS_REDIRECTS})")
}

#[cfg(not(target_os = "windows"))]
fn split_http_headers_and_body(raw: &[u8]) -> Result<(&str, &[u8])> {
    if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
        let headers = std::str::from_utf8(&raw[..pos]).context("invalid UTF-8 HTTP headers")?;
        return Ok((headers, &raw[pos + 4..]));
    }
    if let Some(pos) = raw.windows(2).position(|w| w == b"\n\n") {
        let headers = std::str::from_utf8(&raw[..pos]).context("invalid UTF-8 HTTP headers")?;
        return Ok((headers, &raw[pos + 2..]));
    }
    bail!("malformed HTTP response missing header separator")
}

#[cfg(not(target_os = "windows"))]
fn parse_http_status_code(headers: &str) -> Result<u32> {
    let status_line = headers.lines().next().context("missing HTTP status line")?;
    let code_str = status_line
        .split_whitespace()
        .nth(1)
        .context("malformed HTTP status line")?;
    code_str.parse::<u32>().context("invalid HTTP status code")
}

#[cfg(not(target_os = "windows"))]
fn extract_location_header(headers: &str) -> Option<&str> {
    for line in headers.lines().skip(1) {
        if let Some((name, value)) = line.split_once(':')
            && name.trim().eq_ignore_ascii_case("location")
        {
            return Some(value.trim());
        }
    }
    None
}

#[cfg(target_os = "windows")]
mod winhttp_client {
    use std::ffi::c_void;
    use std::io::Write;
    use std::ptr;

    use anyhow::{Result, bail};

    use crate::updater::version::validate_https_github_url;

    type HInternet = *mut c_void;

    const WINHTTP_ACCESS_TYPE_DEFAULT_PROXY: u32 = 0;
    const WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY: u32 = 4;
    const WINHTTP_FLAG_SECURE: u32 = 0x0080_0000;
    const WINHTTP_ADDREQ_FLAG_ADD: u32 = 0x2000_0000;
    const WINHTTP_ADDREQ_FLAG_REPLACE: u32 = 0x8000_0000;
    const WINHTTP_OPTION_ENABLE_FEATURE: u32 = 79;
    const WINHTTP_ENABLE_SSL_REVOCATION: u32 = 0x0000_0001;
    const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
    const WINHTTP_OPTION_REDIRECT_POLICY_NEVER: u32 = 0;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
    const WINHTTP_QUERY_LOCATION: u32 = 33;
    const WINHTTP_QUERY_FLAG_NUMBER: u32 = 0x2000_0000;

    #[link(name = "winhttp")]
    unsafe extern "system" {
        fn WinHttpOpen(
            agent: *const u16,
            access_type: u32,
            proxy_name: *const u16,
            proxy_bypass: *const u16,
            flags: u32,
        ) -> HInternet;
        fn WinHttpSetTimeouts(
            internet: HInternet,
            resolve_timeout: i32,
            connect_timeout: i32,
            send_timeout: i32,
            receive_timeout: i32,
        ) -> i32;
        fn WinHttpConnect(
            session: HInternet,
            server_name: *const u16,
            server_port: u16,
            reserved: u32,
        ) -> HInternet;
        fn WinHttpOpenRequest(
            connect: HInternet,
            verb: *const u16,
            object_name: *const u16,
            version: *const u16,
            referrer: *const u16,
            accept_types: *const *const u16,
            flags: u32,
        ) -> HInternet;
        fn WinHttpSetOption(
            internet: HInternet,
            option: u32,
            buffer: *const c_void,
            buffer_length: u32,
        ) -> i32;
        fn WinHttpAddRequestHeaders(
            request: HInternet,
            headers: *const u16,
            headers_length: u32,
            modifiers: u32,
        ) -> i32;
        fn WinHttpSendRequest(
            request: HInternet,
            headers: *const u16,
            headers_length: u32,
            optional: *mut c_void,
            optional_length: u32,
            total_length: u32,
            context: usize,
        ) -> i32;
        fn WinHttpReceiveResponse(request: HInternet, reserved: *mut c_void) -> i32;
        fn WinHttpQueryHeaders(
            request: HInternet,
            info_level: u32,
            name: *const u16,
            buffer: *mut c_void,
            buffer_length: *mut u32,
            index: *mut u32,
        ) -> i32;
        fn WinHttpReadData(
            request: HInternet,
            buffer: *mut c_void,
            number_of_bytes_to_read: u32,
            number_of_bytes_read: *mut u32,
        ) -> i32;
        fn WinHttpCloseHandle(internet: HInternet) -> i32;
    }

    /// RAII wrapper ensuring WinHTTP handles are always closed on scope exit.
    struct WinHttpHandle(HInternet);

    impl WinHttpHandle {
        fn new(raw: HInternet) -> Option<Self> {
            if raw.is_null() { None } else { Some(Self(raw)) }
        }

        fn as_raw(&self) -> HInternet {
            self.0
        }
    }

    impl Drop for WinHttpHandle {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    let _ = WinHttpCloseHandle(self.0);
                }
            }
        }
    }

    fn to_wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn last_os_error(context: &str) -> anyhow::Error {
        let err = std::io::Error::last_os_error();
        anyhow::anyhow!("{context}: {err}")
    }

    fn query_location_header(request: HInternet) -> Result<String> {
        let mut buf = vec![0u16; 2048];
        let mut byte_len = (buf.len() * std::mem::size_of::<u16>()) as u32;
        let ok = unsafe {
            WinHttpQueryHeaders(
                request,
                WINHTTP_QUERY_LOCATION,
                ptr::null(),
                buf.as_mut_ptr().cast::<c_void>(),
                &mut byte_len,
                ptr::null_mut(),
            )
        };
        if ok == 0 {
            return Err(last_os_error("WinHttpQueryHeaders(Location) failed"));
        }
        let u16_len = (byte_len as usize / 2).min(buf.len());
        let location = String::from_utf16_lossy(&buf[..u16_len]);
        Ok(location.trim_end_matches('\0').to_owned())
    }

    pub(super) fn get_to_writer<W: Write>(
        url: &str,
        user_agent: &str,
        headers: &[(&str, &str)],
        max_bytes: u64,
        timeout_ms: i32,
        writer: &mut W,
    ) -> Result<u64> {
        let ua_wide = to_wide(user_agent);

        let session = unsafe {
            let h = WinHttpOpen(
                ua_wide.as_ptr(),
                WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
                ptr::null(),
                ptr::null(),
                0,
            );
            if h.is_null() {
                WinHttpOpen(
                    ua_wide.as_ptr(),
                    WINHTTP_ACCESS_TYPE_DEFAULT_PROXY,
                    ptr::null(),
                    ptr::null(),
                    0,
                )
            } else {
                h
            }
        };
        let session =
            WinHttpHandle::new(session).ok_or_else(|| last_os_error("WinHttpOpen failed"))?;

        let connect_timeout = timeout_ms.min(15_000);
        unsafe {
            let _ = WinHttpSetTimeouts(
                session.as_raw(),
                connect_timeout,
                connect_timeout,
                connect_timeout,
                timeout_ms,
            );
        }

        let mut current_url = url.to_owned();
        let method_wide = to_wide("GET");

        for _hop in 0..=super::MAX_HTTPS_REDIRECTS {
            let parsed = validate_https_github_url(&current_url)?;
            let host_wide = to_wide(&parsed.host);
            let connect = WinHttpHandle::new(unsafe {
                WinHttpConnect(session.as_raw(), host_wide.as_ptr(), parsed.port, 0)
            })
            .ok_or_else(|| last_os_error("WinHttpConnect failed"))?;

            let path_wide = to_wide(&parsed.path_and_query);
            let request = WinHttpHandle::new(unsafe {
                WinHttpOpenRequest(
                    connect.as_raw(),
                    method_wide.as_ptr(),
                    path_wide.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    WINHTTP_FLAG_SECURE,
                )
            })
            .ok_or_else(|| last_os_error("WinHttpOpenRequest failed"))?;

            // Disable automatic redirects so every redirect hop is explicitly re-validated
            // against the trusted GitHub host allowlist before connecting.
            let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER;
            let set_redirect_ok = unsafe {
                WinHttpSetOption(
                    request.as_raw(),
                    WINHTTP_OPTION_REDIRECT_POLICY,
                    (&redirect_policy as *const u32).cast::<c_void>(),
                    std::mem::size_of::<u32>() as u32,
                )
            };
            if set_redirect_ok == 0 {
                return Err(last_os_error("WinHttpSetOption(REDIRECT_POLICY_NEVER) failed"));
            }

            // Enable SSL certificate revocation checking (best-effort if unsupported by OS/proxy).
            let revocation_feature = WINHTTP_ENABLE_SSL_REVOCATION;
            unsafe {
                let _ = WinHttpSetOption(
                    request.as_raw(),
                    WINHTTP_OPTION_ENABLE_FEATURE,
                    (&revocation_feature as *const u32).cast::<c_void>(),
                    std::mem::size_of::<u32>() as u32,
                );
            }

            for (name, value) in headers {
                let header_line = format!("{name}: {value}\r\n");
                let header_wide = to_wide(&header_line);
                let ok = unsafe {
                    WinHttpAddRequestHeaders(
                        request.as_raw(),
                        header_wide.as_ptr(),
                        u32::MAX,
                        WINHTTP_ADDREQ_FLAG_ADD | WINHTTP_ADDREQ_FLAG_REPLACE,
                    )
                };
                if ok == 0 {
                    return Err(last_os_error("WinHttpAddRequestHeaders failed"));
                }
            }

            let sent = unsafe {
                WinHttpSendRequest(
                    request.as_raw(),
                    ptr::null(),
                    0,
                    ptr::null_mut(),
                    0,
                    0,
                    0,
                )
            };
            if sent == 0 {
                return Err(last_os_error("WinHttpSendRequest failed"));
            }

            let received = unsafe { WinHttpReceiveResponse(request.as_raw(), ptr::null_mut()) };
            if received == 0 {
                return Err(last_os_error("WinHttpReceiveResponse failed"));
            }

            let mut status_code: u32 = 0;
            let mut status_len = std::mem::size_of::<u32>() as u32;
            let queried = unsafe {
                WinHttpQueryHeaders(
                    request.as_raw(),
                    WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
                    ptr::null(),
                    (&mut status_code as *mut u32).cast::<c_void>(),
                    &mut status_len,
                    ptr::null_mut(),
                )
            };
            if queried == 0 {
                return Err(last_os_error("WinHttpQueryHeaders failed"));
            }

            if matches!(status_code, 301 | 302 | 303 | 307 | 308) {
                let location = query_location_header(request.as_raw())?;
                current_url = super::resolve_redirect_url(&parsed, &location)?;
                continue;
            }
            if status_code != 200 {
                bail!("GitHub returned HTTP status {status_code}");
            }

            let mut buf = [0u8; 64 * 1024];
            let mut total_read: u64 = 0;
            loop {
                let mut bytes_read: u32 = 0;
                let ok = unsafe {
                    WinHttpReadData(
                        request.as_raw(),
                        buf.as_mut_ptr().cast::<c_void>(),
                        buf.len() as u32,
                        &mut bytes_read,
                    )
                };
                if ok == 0 {
                    return Err(last_os_error("WinHttpReadData failed"));
                }
                if bytes_read == 0 {
                    break;
                }
                total_read = total_read.saturating_add(bytes_read as u64);
                if total_read > max_bytes {
                    bail!("download exceeded maximum allowed size of {max_bytes} bytes");
                }
                writer.write_all(&buf[..bytes_read as usize])?;
            }

            return Ok(total_read);
        }

        bail!(
            "exceeded maximum allowed HTTPS redirects ({})",
            super::MAX_HTTPS_REDIRECTS
        )
    }
}
