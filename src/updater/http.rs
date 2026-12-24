use std::fs::File;
use std::io::Write;
use std::path::Path;

use anyhow::{Context, Result, bail};

pub const MAX_RELEASE_JSON_BYTES: u64 = 1024 * 1024;
pub const MAX_CHECKSUM_BYTES: u64 = 64 * 1024;
pub const MAX_UPDATE_ZIP_BYTES: u64 = 100 * 1024 * 1024;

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
    let mut file = File::create(dest_path)
        .with_context(|| format!("failed to create download file '{}'", dest_path.display()))?;
    let bytes_written = https_get_to_writer(
        url,
        user_agent,
        &[("Accept", "application/octet-stream")],
        MAX_UPDATE_ZIP_BYTES,
        120_000,
        &mut file,
    )?;
    file.flush()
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

    use crate::updater::version::validate_https_github_url;

    let _ = validate_https_github_url(url)?;
    let timeout_secs = (timeout_ms / 1000).max(1).to_string();
    let mut cmd = Command::new("curl");
    cmd.args([
        "--fail",
        "--silent",
        "--show-error",
        "--location",
        "--proto",
        "=https",
        "--proto-redir",
        "=https",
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
    cmd.arg(url);

    let output = cmd.output().context("failed to invoke curl for HTTPS request")?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        bail!("HTTPS request failed: {}", stderr.trim());
    }
    if output.stdout.len() as u64 > max_bytes {
        bail!("response exceeded maximum allowed size of {max_bytes} bytes");
    }
    writer.write_all(&output.stdout)?;
    Ok(output.stdout.len() as u64)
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
    const WINHTTP_OPTION_REDIRECT_POLICY: u32 = 88;
    const WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP: u32 = 1;
    const WINHTTP_QUERY_STATUS_CODE: u32 = 19;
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

    pub(super) fn get_to_writer<W: Write>(
        url: &str,
        user_agent: &str,
        headers: &[(&str, &str)],
        max_bytes: u64,
        timeout_ms: i32,
        writer: &mut W,
    ) -> Result<u64> {
        let parsed = validate_https_github_url(url)?;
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

        let host_wide = to_wide(&parsed.host);
        let connect = WinHttpHandle::new(unsafe {
            WinHttpConnect(session.as_raw(), host_wide.as_ptr(), parsed.port, 0)
        })
        .ok_or_else(|| last_os_error("WinHttpConnect failed"))?;

        let method_wide = to_wide("GET");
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

        // Follow HTTPS redirects (required for GitHub release assets) but never downgrade to HTTP.
        let redirect_policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP;
        unsafe {
            let _ = WinHttpSetOption(
                request.as_raw(),
                WINHTTP_OPTION_REDIRECT_POLICY,
                (&redirect_policy as *const u32).cast::<c_void>(),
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
        if status_code != 200 {
            bail!("GitHub returned HTTP status {status_code}");
        }

        let mut buf = [0u8; 32 * 1024];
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

        Ok(total_read)
    }
}
