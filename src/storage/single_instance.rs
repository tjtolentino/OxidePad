use std::collections::VecDeque;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, Waker};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};

/// Wire protocol version for single-instance document forwarding.
const IPC_PROTOCOL_VERSION: u32 = 1;
/// Hard byte cap for a single IPC message body (256 KiB) to prevent memory exhaustion.
pub const MAX_IPC_PAYLOAD_BYTES: usize = 256 * 1024;
/// Maximum document paths accepted in one IPC open request (aligned with `MAX_OPEN_TABS`).
pub const MAX_IPC_PATHS_PER_REQUEST: usize = 200;
/// Maximum time a launching process spends retrying to hand off files during startup races.
const STARTUP_FORWARD_DEADLINE: Duration = Duration::from_millis(2_500);
/// Per-operation I/O timeout so a stalled client or hung server can never block indefinitely.
const IPC_IO_TIMEOUT: Duration = Duration::from_millis(1_500);

/// Outcome of [`coordinate_startup`] before initializing the GPUI application.
pub enum StartupAction {
    /// Files were handed off to an already-running OxidePad window; caller should exit cleanly.
    ForwardedToExisting,
    /// Caller should launch an OxidePad window and keep the handle alive for the window lifetime.
    RunApp(SingleInstanceHandle),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpenFilesRequest {
    version: u32,
    paths: Vec<PathBuf>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct OpenFilesResponse {
    version: u32,
    accepted: bool,
    pid: u32,
}

#[derive(Default)]
struct QueueState {
    items: VecDeque<Vec<PathBuf>>,
    waker: Option<Waker>,
    closed: bool,
}

/// Thread-safe, zero-polling queue bridging the OS IPC listener thread and GPUI's async runtime.
#[derive(Clone, Default)]
struct AsyncOpenQueue {
    inner: Arc<Mutex<QueueState>>,
}

impl AsyncOpenQueue {
    fn push(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        let waker = {
            let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if state.closed {
                return;
            }
            state.items.push_back(paths);
            state.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn try_pop(&self) -> Option<Vec<PathBuf>> {
        let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        state.items.pop_front()
    }

    fn close(&self) {
        let waker = {
            let mut state = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            state.closed = true;
            state.waker.take()
        };
        if let Some(w) = waker {
            w.wake();
        }
    }
}

/// Async receiver drained by `OxideWorkspace` to open documents forwarded from other launches.
pub struct OpenRequestReceiver {
    queue: AsyncOpenQueue,
}

impl OpenRequestReceiver {
    /// Suspends with zero polling until another OxidePad launch forwards paths or the channel closes.
    pub fn recv(&self) -> RecvFuture<'_> {
        RecvFuture { queue: &self.queue }
    }
}

pub struct RecvFuture<'a> {
    queue: &'a AsyncOpenQueue,
}

impl Future for RecvFuture<'_> {
    type Output = Option<Vec<PathBuf>>;

    fn poll(self: Pin<&mut Self>, cx: &mut TaskContext<'_>) -> Poll<Self::Output> {
        let mut state = self.queue.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(paths) = state.items.pop_front() {
            return Poll::Ready(Some(paths));
        }
        if state.closed {
            return Poll::Ready(None);
        }
        state.waker = Some(cx.waker().clone());
        Poll::Pending
    }
}

/// Owns the active IPC server (or zero-CPU standby failover worker) for a running OxidePad window.
pub struct SingleInstanceHandle {
    queue: AsyncOpenQueue,
    receiver_taken: bool,
    worker: Option<PlatformWorker>,
}

impl SingleInstanceHandle {
    fn inactive() -> Self {
        Self {
            queue: AsyncOpenQueue::default(),
            receiver_taken: false,
            worker: None,
        }
    }

    /// Takes the async receiver once to attach it to the GPUI workspace task.
    pub fn take_receiver(&mut self) -> Option<OpenRequestReceiver> {
        if self.receiver_taken {
            return None;
        }
        self.receiver_taken = true;
        Some(OpenRequestReceiver {
            queue: self.queue.clone(),
        })
    }

    /// Non-blocking pop of queued document batches (useful in tests and synchronous drains).
    pub fn try_recv(&self) -> Option<Vec<PathBuf>> {
        self.queue.try_pop()
    }

    /// Immediately stops accepting new IPC requests, releases the IPC leader lock so any other
    /// open OxidePad window can take over, and joins the background listener thread.
    pub fn shutdown(&mut self) {
        self.queue.close();
        if let Some(worker) = self.worker.take() {
            worker.shutdown();
        }
    }
}

impl Drop for SingleInstanceHandle {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Filters empty arguments and resolves relative CLI paths against the caller's working directory
/// so forwarded paths open the exact file intended even if the existing instance has a different CWD.
pub fn resolve_cli_paths(raw_args: Vec<PathBuf>) -> Vec<PathBuf> {
    let cwd = std::env::current_dir().ok();
    raw_args
        .into_iter()
        .filter(|p| !p.as_os_str().is_empty())
        .map(|path| {
            if path.is_absolute() {
                path
            } else if let Some(base) = cwd.as_ref() {
                base.join(path)
            } else {
                path
            }
        })
        .collect()
}

/// Encodes an open-files IPC request into a 4-byte little-endian length-prefixed JSON frame.
fn encode_request_frame(paths: &[PathBuf]) -> Result<Vec<u8>> {
    if paths.is_empty() {
        bail!("cannot encode empty path list");
    }
    if paths.len() > MAX_IPC_PATHS_PER_REQUEST {
        bail!(
            "request exceeds maximum path count ({MAX_IPC_PATHS_PER_REQUEST})"
        );
    }
    for path in paths {
        if path.as_os_str().is_empty() || path.to_string_lossy().contains('\0') {
            bail!("path contains invalid characters");
        }
    }
    let payload = serde_json::to_vec(&OpenFilesRequest {
        version: IPC_PROTOCOL_VERSION,
        paths: paths.to_vec(),
    })
    .context("failed serializing IPC open request")?;
    frame_payload(&payload)
}

fn encode_response_frame(accepted: bool, pid: u32) -> Result<Vec<u8>> {
    let payload = serde_json::to_vec(&OpenFilesResponse {
        version: IPC_PROTOCOL_VERSION,
        accepted,
        pid,
    })
    .context("failed serializing IPC response")?;
    frame_payload(&payload)
}

fn frame_payload(payload: &[u8]) -> Result<Vec<u8>> {
    if payload.is_empty() || payload.len() > MAX_IPC_PAYLOAD_BYTES {
        bail!(
            "IPC payload size {} exceeds bounds (1..={MAX_IPC_PAYLOAD_BYTES})",
            payload.len()
        );
    }
    let len = u32::try_from(payload.len()).context("IPC payload length overflow")?;
    let mut framed = Vec::with_capacity(4 + payload.len());
    framed.extend_from_slice(&len.to_le_bytes());
    framed.extend_from_slice(payload);
    Ok(framed)
}

/// Validates and decodes an untrusted JSON request payload received over IPC.
pub fn validate_and_decode_request(payload: &[u8]) -> Result<Vec<PathBuf>> {
    if payload.is_empty() || payload.len() > MAX_IPC_PAYLOAD_BYTES {
        bail!(
            "IPC request payload size {} is out of bounds",
            payload.len()
        );
    }
    let req: OpenFilesRequest =
        serde_json::from_slice(payload).context("malformed IPC open request JSON")?;
    if req.version != IPC_PROTOCOL_VERSION {
        bail!("unsupported IPC protocol version {}", req.version);
    }
    if req.paths.is_empty() || req.paths.len() > MAX_IPC_PATHS_PER_REQUEST {
        bail!(
            "IPC request path count {} is out of bounds (1..={MAX_IPC_PATHS_PER_REQUEST})",
            req.paths.len()
        );
    }
    for path in &req.paths {
        if path.as_os_str().is_empty() || path.to_string_lossy().contains('\0') {
            bail!("IPC request contains an empty or NUL-containing path");
        }
    }
    Ok(req.paths)
}

fn decode_response(payload: &[u8]) -> Result<OpenFilesResponse> {
    if payload.is_empty() || payload.len() > MAX_IPC_PAYLOAD_BYTES {
        bail!("IPC response payload size is out of bounds");
    }
    let resp: OpenFilesResponse =
        serde_json::from_slice(payload).context("malformed IPC response JSON")?;
    if resp.version != IPC_PROTOCOL_VERSION {
        bail!("unsupported IPC response version {}", resp.version);
    }
    Ok(resp)
}

/// Computes a stable 64-bit FNV-1a hash of the normalized `app_root_dir` so each user/test
/// directory maps to an isolated OS pipe and mutex name.
fn endpoint_hash_hex(app_root_dir: &Path) -> String {
    let raw = app_root_dir.to_string_lossy();
    let normalized = if cfg!(windows) {
        let stripped = raw
            .strip_prefix(r"\\?\UNC\")
            .map(|rest| format!(r"\\{rest}"))
            .or_else(|| raw.strip_prefix(r"\\?\").map(str::to_owned))
            .unwrap_or_else(|| raw.into_owned());
        stripped
            .replace('/', "\\")
            .trim_end_matches('\\')
            .to_ascii_lowercase()
    } else {
        raw.trim_end_matches('/').to_owned()
    };

    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in normalized.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ForwardOutcome {
    Forwarded,
    NotFound,
    AccessDenied,
    TransientFailure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkerInitStatus {
    LeaderReady,
    Standby,
    Busy,
    Failed,
}

/// Coordinates startup before GPUI initializes:
/// - When `cli_files` is non-empty (e.g. opening files from Explorer), tries to forward them to
///   an already-running OxidePad instance and returns [`StartupAction::ForwardedToExisting`].
///   Simultaneous multi-file Explorer launches atomically elect one leader while the others hand
///   off their paths and exit.
/// - When `cli_files` is empty (explicitly launching OxidePad with no documents), opens a new
///   window and either becomes the IPC leader or waits in zero-CPU standby to take over if the
///   current leader exits or crashes.
pub fn coordinate_startup(app_root_dir: &Path, cli_files: &[PathBuf]) -> StartupAction {
    if cli_files.is_empty() {
        return StartupAction::RunApp(start_worker_with_standby(app_root_dir));
    }

    // Clamp forwarded batch size cleanly; if more than MAX_IPC_PATHS_PER_REQUEST were passed,
    // send the first MAX_IPC_PATHS_PER_REQUEST (matching MAX_OPEN_TABS).
    let files_to_forward = if cli_files.len() > MAX_IPC_PATHS_PER_REQUEST {
        &cli_files[..MAX_IPC_PATHS_PER_REQUEST]
    } else {
        cli_files
    };

    let deadline = Instant::now() + STARTUP_FORWARD_DEADLINE;
    loop {
        match platform_try_forward(app_root_dir, files_to_forward, deadline) {
            ForwardOutcome::Forwarded => return StartupAction::ForwardedToExisting,
            ForwardOutcome::AccessDenied => {
                // Running leader is unreachable due to ACL/elevation boundary (e.g. elevated
                // admin instance vs non-elevated Explorer). Fall back immediately to a new window.
                return StartupAction::RunApp(start_worker_with_standby(app_root_dir));
            }
            ForwardOutcome::NotFound | ForwardOutcome::TransientFailure => {}
        }

        // No responsive pipe yet: try to win IPC leadership atomically before launching GPUI.
        match platform_start_worker(app_root_dir, false) {
            Ok((handle, WorkerInitStatus::LeaderReady)) => return StartupAction::RunApp(handle),
            Ok((mut handle, WorkerInitStatus::Busy)) => {
                handle.shutdown();
            }
            Ok((mut handle, WorkerInitStatus::Standby | WorkerInitStatus::Failed)) => {
                handle.shutdown();
                return StartupAction::RunApp(SingleInstanceHandle::inactive());
            }
            Err(_) => {
                return StartupAction::RunApp(SingleInstanceHandle::inactive());
            }
        }

        if Instant::now() >= deadline {
            // Leader appears hung/unresponsive; never block the user from opening their file.
            return StartupAction::RunApp(start_worker_with_standby(app_root_dir));
        }
        std::thread::sleep(Duration::from_millis(25));
    }
}

fn start_worker_with_standby(app_root_dir: &Path) -> SingleInstanceHandle {
    match platform_start_worker(app_root_dir, true) {
        Ok((handle, WorkerInitStatus::LeaderReady | WorkerInitStatus::Standby)) => handle,
        Ok((mut handle, _)) => {
            handle.shutdown();
            SingleInstanceHandle::inactive()
        }
        Err(_) => SingleInstanceHandle::inactive(),
    }
}

/// Restores the current process's visible top-level window if minimized and brings it to the
/// foreground on Windows (pairing with the forwarding client's `AllowSetForegroundWindow`).
pub fn bring_current_process_window_to_foreground() {
    #[cfg(windows)]
    {
        win32_ipc::bring_current_process_window_to_foreground_win();
    }
}

/// Toggles whether the current process's top-level window stays above non-topmost windows.
/// Returns `true` when the OS window z-order was updated successfully.
pub fn set_current_process_window_always_on_top(always_on_top: bool) -> bool {
    #[cfg(windows)]
    {
        win32_ipc::set_current_process_window_always_on_top_win(always_on_top)
    }
    #[cfg(not(windows))]
    {
        let _ = always_on_top;
        false
    }
}

#[cfg(windows)]
use win32_ipc::{PlatformWorker, platform_start_worker, platform_try_forward};

#[cfg(unix)]
use unix_ipc::{PlatformWorker, platform_start_worker, platform_try_forward};

#[cfg(not(any(windows, unix)))]
struct PlatformWorker;

#[cfg(not(any(windows, unix)))]
impl PlatformWorker {
    fn shutdown(self) {}
}

#[cfg(not(any(windows, unix)))]
fn platform_try_forward(
    _app_root_dir: &Path,
    _paths: &[PathBuf],
    _deadline: Instant,
) -> ForwardOutcome {
    ForwardOutcome::NotFound
}

#[cfg(not(any(windows, unix)))]
fn platform_start_worker(
    _app_root_dir: &Path,
    _allow_standby: bool,
) -> Result<(SingleInstanceHandle, WorkerInitStatus)> {
    Ok((SingleInstanceHandle::inactive(), WorkerInitStatus::Failed))
}

#[cfg(windows)]
mod win32_ipc {
    use std::ffi::c_void;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::ptr;
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result, bail};

    use super::{
        AsyncOpenQueue, ForwardOutcome, IPC_IO_TIMEOUT, MAX_IPC_PAYLOAD_BYTES,
        SingleInstanceHandle, WorkerInitStatus, decode_response, encode_request_frame,
        encode_response_frame, endpoint_hash_hex, validate_and_decode_request,
    };
    use crate::storage::os_fs::{
        current_user_sid_string, is_process_token_restricted_or_appcontainer,
    };

    const INVALID_HANDLE_VALUE: *mut c_void = (-1isize) as *mut c_void;
    const PIPE_ACCESS_DUPLEX: u32 = 0x0000_0003;
    const FILE_FLAG_FIRST_PIPE_INSTANCE: u32 = 0x0008_0000;
    const FILE_FLAG_OVERLAPPED: u32 = 0x4000_0000;
    const PIPE_TYPE_BYTE: u32 = 0x0000_0000;
    const PIPE_READMODE_BYTE: u32 = 0x0000_0000;
    const PIPE_WAIT: u32 = 0x0000_0000;
    const PIPE_REJECT_REMOTE_CLIENTS: u32 = 0x0000_0008;
    const GENERIC_READ: u32 = 0x8000_0000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const OPEN_EXISTING: u32 = 3;
    const SECURITY_SQOS_PRESENT: u32 = 0x0010_0000;
    const SECURITY_ANONYMOUS: u32 = 0x0000_0000;
    const SDDL_REVISION_1: u32 = 1;

    const WAIT_OBJECT_0: u32 = 0x0000_0000;
    const WAIT_ABANDONED_0: u32 = 0x0000_0080;
    const WAIT_TIMEOUT: u32 = 0x0000_0102;
    const INFINITE: u32 = 0xFFFF_FFFF;

    const ERROR_FILE_NOT_FOUND: i32 = 2;
    const ERROR_ACCESS_DENIED: i32 = 5;
    const ERROR_PIPE_BUSY: i32 = 231;
    const ERROR_PIPE_CONNECTED: i32 = 535;
    const ERROR_IO_PENDING: i32 = 997;

    const GW_OWNER: u32 = 4;
    const SW_RESTORE: i32 = 9;
    const HWND_TOPMOST: *mut c_void = (-1isize) as *mut c_void;
    const HWND_NOTOPMOST: *mut c_void = (-2isize) as *mut c_void;
    const SWP_NOSIZE: u32 = 0x0001;
    const SWP_NOMOVE: u32 = 0x0002;
    const SWP_NOACTIVATE: u32 = 0x0010;
    const PIPE_BUFFER_SIZE: u32 = 64 * 1024;

    #[repr(C)]
    struct SecurityAttributes {
        n_length: u32,
        lp_security_descriptor: *mut c_void,
        b_inherit_handle: i32,
    }

    #[repr(C)]
    struct Overlapped {
        internal: usize,
        internal_high: usize,
        offset: u32,
        offset_high: u32,
        h_event: *mut c_void,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateMutexW(
            lp_mutex_attributes: *const SecurityAttributes,
            b_initial_owner: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn ReleaseMutex(h_mutex: *mut c_void) -> i32;
        fn CreateEventW(
            lp_event_attributes: *const c_void,
            b_manual_reset: i32,
            b_initial_state: i32,
            lp_name: *const u16,
        ) -> *mut c_void;
        fn SetEvent(h_event: *mut c_void) -> i32;
        fn ResetEvent(h_event: *mut c_void) -> i32;
        fn WaitForSingleObject(h_handle: *mut c_void, dw_milliseconds: u32) -> u32;
        fn WaitForMultipleObjects(
            n_count: u32,
            lp_handles: *const *mut c_void,
            b_wait_all: i32,
            dw_milliseconds: u32,
        ) -> u32;
        fn CreateNamedPipeW(
            lp_name: *const u16,
            dw_open_mode: u32,
            dw_pipe_mode: u32,
            n_max_instances: u32,
            n_out_buffer_size: u32,
            n_in_buffer_size: u32,
            n_default_time_out: u32,
            lp_security_attributes: *const SecurityAttributes,
        ) -> *mut c_void;
        fn ConnectNamedPipe(h_named_pipe: *mut c_void, lp_overlapped: *mut Overlapped) -> i32;
        fn DisconnectNamedPipe(h_named_pipe: *mut c_void) -> i32;
        fn FlushFileBuffers(h_file: *mut c_void) -> i32;
        fn WaitNamedPipeW(lp_named_pipe_name: *const u16, n_time_out: u32) -> i32;
        fn CreateFileW(
            lp_file_name: *const u16,
            dw_desired_access: u32,
            dw_share_mode: u32,
            lp_security_attributes: *const c_void,
            dw_creation_disposition: u32,
            dw_flags_and_attributes: u32,
            h_template_file: *mut c_void,
        ) -> *mut c_void;
        fn ReadFile(
            h_file: *mut c_void,
            lp_buffer: *mut u8,
            n_number_of_bytes_to_read: u32,
            lp_number_of_bytes_read: *mut u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn WriteFile(
            h_file: *mut c_void,
            lp_buffer: *const u8,
            n_number_of_bytes_to_write: u32,
            lp_number_of_bytes_written: *mut u32,
            lp_overlapped: *mut Overlapped,
        ) -> i32;
        fn GetOverlappedResult(
            h_file: *mut c_void,
            lp_overlapped: *mut Overlapped,
            lp_number_of_bytes_transferred: *mut u32,
            b_wait: i32,
        ) -> i32;
        fn CancelIoEx(h_file: *mut c_void, lp_overlapped: *mut Overlapped) -> i32;
        fn GetNamedPipeServerProcessId(pipe: *mut c_void, server_process_id: *mut u32) -> i32;
        fn GetCurrentProcessId() -> u32;
        fn CloseHandle(h_object: *mut c_void) -> i32;
        fn LocalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    #[link(name = "advapi32")]
    unsafe extern "system" {
        fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
            string_security_descriptor: *const u16,
            string_sd_revision: u32,
            security_descriptor: *mut *mut c_void,
            security_descriptor_size: *mut u32,
        ) -> i32;
    }

    #[link(name = "user32")]
    unsafe extern "system" {
        fn AllowSetForegroundWindow(dw_process_id: u32) -> i32;
        fn EnumWindows(
            lp_enum_func: unsafe extern "system" fn(*mut c_void, isize) -> i32,
            l_param: isize,
        ) -> i32;
        fn GetWindowThreadProcessId(h_wnd: *mut c_void, lpdw_process_id: *mut u32) -> u32;
        fn IsWindowVisible(h_wnd: *mut c_void) -> i32;
        fn GetWindow(h_wnd: *mut c_void, u_cmd: u32) -> *mut c_void;
        fn IsIconic(h_wnd: *mut c_void) -> i32;
        fn ShowWindow(h_wnd: *mut c_void, n_cmd_show: i32) -> i32;
        fn BringWindowToTop(h_wnd: *mut c_void) -> i32;
        fn SetForegroundWindow(h_wnd: *mut c_void) -> i32;
        fn GetActiveWindow() -> *mut c_void;
        fn SetWindowPos(
            h_wnd: *mut c_void,
            h_wnd_insert_after: *mut c_void,
            x: i32,
            y: i32,
            cx: i32,
            cy: i32,
            u_flags: u32,
        ) -> i32;
    }

    struct WinHandle(*mut c_void);

    impl WinHandle {
        fn new(raw: *mut c_void) -> Option<Self> {
            if raw.is_null() || raw == INVALID_HANDLE_VALUE {
                None
            } else {
                Some(Self(raw))
            }
        }

        fn as_raw(&self) -> *mut c_void {
            self.0
        }
    }

    impl Drop for WinHandle {
        fn drop(&mut self) {
            if !self.0.is_null() && self.0 != INVALID_HANDLE_VALUE {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    /// Wrapper so an owned manual-reset Windows event handle can be shared between the handle
    /// owner (`shutdown()`) and the dedicated IPC worker thread.
    struct SharedEvent(usize);

    impl SharedEvent {
        fn create_manual_reset() -> Result<Self> {
            let raw = unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) };
            if raw.is_null() {
                return Err(io::Error::last_os_error()).context("CreateEventW failed");
            }
            Ok(Self(raw as usize))
        }

        fn as_raw(&self) -> *mut c_void {
            self.0 as *mut c_void
        }

        fn signal(&self) {
            unsafe {
                let _ = SetEvent(self.as_raw());
            }
        }
    }

    impl Drop for SharedEvent {
        fn drop(&mut self) {
            if self.0 != 0 {
                unsafe {
                    let _ = CloseHandle(self.0 as *mut c_void);
                }
            }
        }
    }

    /// Holds a `LocalAlloc`-allocated Windows Security Descriptor restricting access strictly to
    /// the current user SID and SYSTEM (`D:P(A;;GA;;;<USER_SID>)(A;;GA;;;SY)`). Inside an
    /// AppContainer or Restricted Token sandbox, falls back to the token's own isolated default
    /// DACL (`NULL`) so the process can connect to its own named pipe.
    struct UserOnlySecurityDescriptor {
        sd_raw: *mut c_void,
    }

    impl UserOnlySecurityDescriptor {
        fn build() -> Result<Self> {
            if is_process_token_restricted_or_appcontainer() {
                return Ok(Self {
                    sd_raw: ptr::null_mut(),
                });
            }
            let sid = current_user_sid_string()?;
            let sddl = format!("D:P(A;;GA;;;{sid})(A;;GA;;;SY)");
            let wide = str_to_wide_nul(&sddl);
            let mut sd_raw: *mut c_void = ptr::null_mut();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd_raw,
                    ptr::null_mut(),
                )
            };
            if ok == 0 || sd_raw.is_null() {
                return Err(io::Error::last_os_error())
                    .context("ConvertStringSecurityDescriptorToSecurityDescriptorW failed");
            }
            Ok(Self { sd_raw })
        }

        fn as_attributes(&self) -> SecurityAttributes {
            SecurityAttributes {
                n_length: std::mem::size_of::<SecurityAttributes>() as u32,
                lp_security_descriptor: self.sd_raw,
                b_inherit_handle: 0,
            }
        }
    }

    impl Drop for UserOnlySecurityDescriptor {
        fn drop(&mut self) {
            if !self.sd_raw.is_null() {
                unsafe {
                    let _ = LocalFree(self.sd_raw);
                }
            }
        }
    }

    /// Releases a held Windows named mutex automatically on the thread that acquired it.
    struct OwnedMutexGuard<'a>(&'a WinHandle);

    impl Drop for OwnedMutexGuard<'_> {
        fn drop(&mut self) {
            unsafe {
                let _ = ReleaseMutex(self.0.as_raw());
            }
        }
    }

    pub(super) struct PlatformWorker {
        shutdown_event: std::sync::Arc<SharedEvent>,
        join_handle: Option<JoinHandle<()>>,
    }

    impl PlatformWorker {
        pub(super) fn shutdown(mut self) {
            self.shutdown_event.signal();
            if let Some(handle) = self.join_handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn str_to_wide_nul(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn pipe_name(app_root_dir: &Path) -> String {
        format!(r"\\.\pipe\OxidePad.OpenDocs.{}", endpoint_hash_hex(app_root_dir))
    }

    fn leader_mutex_name(app_root_dir: &Path) -> String {
        format!(r"Local\OxidePad.IpcLeader.{}", endpoint_hash_hex(app_root_dir))
    }

    fn new_overlapped(io_event: &WinHandle) -> Overlapped {
        unsafe {
            let _ = ResetEvent(io_event.as_raw());
        }
        Overlapped {
            internal: 0,
            internal_high: 0,
            offset: 0,
            offset_high: 0,
            h_event: io_event.as_raw(),
        }
    }

    /// Waits for an in-flight overlapped I/O operation with timeout + optional shutdown wakeup.
    /// If cancelled due to timeout or shutdown, waits for `GetOverlappedResult(..., TRUE)` after
    /// `CancelIoEx` so the kernel releases our stack `OVERLAPPED` and data buffer safely.
    fn finish_overlapped_io(
        handle: *mut c_void,
        overlapped: &mut Overlapped,
        io_event: *mut c_void,
        shutdown_event: Option<*mut c_void>,
        timeout: Duration,
    ) -> Result<usize> {
        let timeout_ms = u32::try_from(timeout.as_millis()).unwrap_or(u32::MAX - 1);
        let wait_result = if let Some(stop_ev) = shutdown_event {
            let handles = [stop_ev, io_event];
            unsafe { WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout_ms) }
        } else {
            unsafe { WaitForSingleObject(io_event, timeout_ms) }
        };

        let completed = if shutdown_event.is_some() {
            wait_result == WAIT_OBJECT_0 + 1
        } else {
            wait_result == WAIT_OBJECT_0
        };

        if !completed {
            unsafe {
                let _ = CancelIoEx(handle, overlapped);
                let mut ignored: u32 = 0;
                let _ = GetOverlappedResult(handle, overlapped, &mut ignored, 1);
            }
            if wait_result == WAIT_TIMEOUT {
                bail!("IPC overlapped I/O timed out");
            }
            bail!("IPC overlapped I/O cancelled");
        }

        let mut transferred: u32 = 0;
        let ok = unsafe { GetOverlappedResult(handle, overlapped, &mut transferred, 1) };
        if ok == 0 {
            return Err(io::Error::last_os_error()).context("GetOverlappedResult failed");
        }
        Ok(transferred as usize)
    }

    fn write_all_overlapped(
        handle: *mut c_void,
        data: &[u8],
        io_event: &WinHandle,
        shutdown_event: Option<*mut c_void>,
        deadline: Instant,
    ) -> Result<()> {
        let mut written = 0usize;
        while written < data.len() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                bail!("IPC write timed out");
            }
            let chunk = &data[written..];
            let to_write = u32::try_from(chunk.len()).unwrap_or(u32::MAX);
            let mut overlapped = new_overlapped(io_event);
            let mut immediate: u32 = 0;
            let ok = unsafe {
                WriteFile(
                    handle,
                    chunk.as_ptr(),
                    to_write,
                    &mut immediate,
                    &mut overlapped,
                )
            };
            let n = if ok != 0 {
                immediate as usize
            } else {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(ERROR_IO_PENDING) {
                    return Err(err).context("WriteFile failed");
                }
                finish_overlapped_io(
                    handle,
                    &mut overlapped,
                    io_event.as_raw(),
                    shutdown_event,
                    remaining,
                )?
            };
            if n == 0 {
                bail!("IPC peer closed pipe during write");
            }
            written += n;
        }
        Ok(())
    }

    fn read_exact_overlapped(
        handle: *mut c_void,
        buf: &mut [u8],
        io_event: &WinHandle,
        shutdown_event: Option<*mut c_void>,
        deadline: Instant,
    ) -> Result<()> {
        let mut read_total = 0usize;
        while read_total < buf.len() {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                bail!("IPC read timed out");
            }
            let slice = &mut buf[read_total..];
            let to_read = u32::try_from(slice.len()).unwrap_or(u32::MAX);
            let mut overlapped = new_overlapped(io_event);
            let mut immediate: u32 = 0;
            let ok = unsafe {
                ReadFile(
                    handle,
                    slice.as_mut_ptr(),
                    to_read,
                    &mut immediate,
                    &mut overlapped,
                )
            };
            let n = if ok != 0 {
                immediate as usize
            } else {
                let err = io::Error::last_os_error();
                if err.raw_os_error() != Some(ERROR_IO_PENDING) {
                    return Err(err).context("ReadFile failed");
                }
                finish_overlapped_io(
                    handle,
                    &mut overlapped,
                    io_event.as_raw(),
                    shutdown_event,
                    remaining,
                )?
            };
            if n == 0 {
                bail!("IPC peer closed pipe before completing frame");
            }
            read_total += n;
        }
        Ok(())
    }

    fn read_frame_overlapped(
        handle: *mut c_void,
        io_event: &WinHandle,
        shutdown_event: Option<*mut c_void>,
        deadline: Instant,
    ) -> Result<Vec<u8>> {
        let mut len_buf = [0u8; 4];
        read_exact_overlapped(handle, &mut len_buf, io_event, shutdown_event, deadline)?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len == 0 || len > MAX_IPC_PAYLOAD_BYTES {
            bail!("IPC frame length {len} exceeds bounds");
        }
        let mut payload = vec![0u8; len];
        read_exact_overlapped(handle, &mut payload, io_event, shutdown_event, deadline)?;
        Ok(payload)
    }

    pub(super) fn platform_try_forward(
        app_root_dir: &Path,
        paths: &[PathBuf],
        deadline: Instant,
    ) -> ForwardOutcome {
        let Ok(request_frame) = encode_request_frame(paths) else {
            return ForwardOutcome::TransientFailure;
        };

        let pipe_wide = str_to_wide_nul(&pipe_name(app_root_dir));
        let client_handle = loop {
            let raw = unsafe {
                CreateFileW(
                    pipe_wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED | SECURITY_SQOS_PRESENT | SECURITY_ANONYMOUS,
                    ptr::null_mut(),
                )
            };
            if let Some(handle) = WinHandle::new(raw) {
                break handle;
            }
            let err_code = io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err_code == ERROR_FILE_NOT_FOUND {
                return ForwardOutcome::NotFound;
            }
            if err_code == ERROR_ACCESS_DENIED {
                return ForwardOutcome::AccessDenied;
            }
            if err_code == ERROR_PIPE_BUSY {
                let remaining = deadline.saturating_duration_since(Instant::now());
                if remaining.is_zero() {
                    return ForwardOutcome::TransientFailure;
                }
                let wait_ms = u32::try_from(remaining.as_millis().min(250)).unwrap_or(250);
                let _ = unsafe { WaitNamedPipeW(pipe_wide.as_ptr(), wait_ms) };
                continue;
            }
            return ForwardOutcome::TransientFailure;
        };

        let Some(io_event) = WinHandle::new(unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) })
        else {
            return ForwardOutcome::TransientFailure;
        };

        let io_deadline = Instant::now() + IPC_IO_TIMEOUT;
        if write_all_overlapped(
            client_handle.as_raw(),
            &request_frame,
            &io_event,
            None,
            io_deadline,
        )
        .is_err()
        {
            return ForwardOutcome::TransientFailure;
        }

        let Ok(resp_bytes) =
            read_frame_overlapped(client_handle.as_raw(), &io_event, None, io_deadline)
        else {
            return ForwardOutcome::TransientFailure;
        };
        let Ok(resp) = decode_response(&resp_bytes) else {
            return ForwardOutcome::TransientFailure;
        };
        if !resp.accepted {
            return ForwardOutcome::TransientFailure;
        }

        // Verify the OS-reported pipe server PID matches the response before granting foreground
        // activation permission to the existing OxidePad window.
        let mut kernel_server_pid: u32 = 0;
        let pid_ok =
            unsafe { GetNamedPipeServerProcessId(client_handle.as_raw(), &mut kernel_server_pid) };
        let current_pid = unsafe { GetCurrentProcessId() };
        if pid_ok != 0
            && kernel_server_pid != 0
            && kernel_server_pid == resp.pid
            && kernel_server_pid != current_pid
        {
            unsafe {
                let _ = AllowSetForegroundWindow(kernel_server_pid);
            }
        }

        ForwardOutcome::Forwarded
    }

    pub(super) fn platform_start_worker(
        app_root_dir: &Path,
        allow_standby: bool,
    ) -> Result<(SingleInstanceHandle, WorkerInitStatus)> {
        let queue = AsyncOpenQueue::default();
        let shutdown_event = std::sync::Arc::new(SharedEvent::create_manual_reset()?);
        let (status_tx, status_rx) = mpsc::sync_channel::<WorkerInitStatus>(1);

        let pipe = pipe_name(app_root_dir);
        let mutex_name = leader_mutex_name(app_root_dir);
        let queue_for_thread = queue.clone();
        let shutdown_for_thread = shutdown_event.clone();

        let join_handle = thread::Builder::new()
            .name("oxidepad-single-instance".to_owned())
            .spawn(move || {
                run_worker_thread(
                    &pipe,
                    &mutex_name,
                    allow_standby,
                    queue_for_thread,
                    shutdown_for_thread,
                    status_tx,
                );
            })
            .context("failed spawning single-instance IPC worker thread")?;

        let status = status_rx.recv().unwrap_or(WorkerInitStatus::Failed);
        let handle = SingleInstanceHandle {
            queue,
            receiver_taken: false,
            worker: Some(PlatformWorker {
                shutdown_event,
                join_handle: Some(join_handle),
            }),
        };
        Ok((handle, status))
    }

    fn create_pipe_with_retry(
        pipe_wide: &[u16],
        sec_desc: &UserOnlySecurityDescriptor,
        shutdown_event: *mut c_void,
    ) -> Option<WinHandle> {
        let retry_deadline = Instant::now() + Duration::from_secs(1);
        loop {
            let sa = sec_desc.as_attributes();
            let raw = unsafe {
                CreateNamedPipeW(
                    pipe_wide.as_ptr(),
                    PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | FILE_FLAG_OVERLAPPED,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    PIPE_BUFFER_SIZE,
                    PIPE_BUFFER_SIZE,
                    IPC_IO_TIMEOUT.as_millis() as u32,
                    &sa,
                )
            };
            if let Some(handle) = WinHandle::new(raw) {
                return Some(handle);
            }
            // During leader handoff, a departing client handle can keep the pipe name alive for
            // a few milliseconds after the previous leader closed its handle.
            let err_code = io::Error::last_os_error().raw_os_error().unwrap_or(0);
            if err_code != ERROR_ACCESS_DENIED || Instant::now() >= retry_deadline {
                return None;
            }
            let wait = unsafe { WaitForSingleObject(shutdown_event, 15) };
            if wait == WAIT_OBJECT_0 {
                return None;
            }
        }
    }

    fn run_worker_thread(
        pipe_name_str: &str,
        mutex_name_str: &str,
        allow_standby: bool,
        queue: AsyncOpenQueue,
        shutdown_event: std::sync::Arc<SharedEvent>,
        status_tx: mpsc::SyncSender<WorkerInitStatus>,
    ) {
        let Ok(sec_desc) = UserOnlySecurityDescriptor::build() else {
            let _ = status_tx.send(WorkerInitStatus::Failed);
            return;
        };

        let mutex_wide = str_to_wide_nul(mutex_name_str);
        let mutex_sa = sec_desc.as_attributes();
        let Some(leader_mutex) =
            WinHandle::new(unsafe { CreateMutexW(&mutex_sa, 0, mutex_wide.as_ptr()) })
        else {
            let _ = status_tx.send(WorkerInitStatus::Failed);
            return;
        };

        // Fast non-blocking check: can we become the IPC leader right now?
        let initial_wait = unsafe { WaitForSingleObject(leader_mutex.as_raw(), 0) };
        let mut acquired_immediately =
            initial_wait == WAIT_OBJECT_0 || initial_wait == WAIT_ABANDONED_0;

        if !acquired_immediately {
            if !allow_standby {
                let _ = status_tx.send(WorkerInitStatus::Busy);
                return;
            }

            // Secondary window mode: report Standby immediately and sleep on the OS kernel mutex
            // at 0% CPU until either this window shuts down or the primary leader exits/crashes.
            let _ = status_tx.send(WorkerInitStatus::Standby);
            let wait_handles = [shutdown_event.as_raw(), leader_mutex.as_raw()];
            let wait_res =
                unsafe { WaitForMultipleObjects(2, wait_handles.as_ptr(), 0, INFINITE) };
            if wait_res != WAIT_OBJECT_0 + 1 && wait_res != WAIT_ABANDONED_0 + 1 {
                return;
            }
            acquired_immediately = false;
        }

        // Hold the leader mutex for the entire lifetime of the pipe server on this exact thread.
        let _mutex_guard = OwnedMutexGuard(&leader_mutex);

        let pipe_wide = str_to_wide_nul(pipe_name_str);
        let Some(pipe_handle) =
            create_pipe_with_retry(&pipe_wide, &sec_desc, shutdown_event.as_raw())
        else {
            if acquired_immediately {
                let _ = status_tx.send(WorkerInitStatus::Failed);
            }
            return;
        };

        let Some(io_event) = WinHandle::new(unsafe { CreateEventW(ptr::null(), 1, 0, ptr::null()) })
        else {
            if acquired_immediately {
                let _ = status_tx.send(WorkerInitStatus::Failed);
            }
            return;
        };

        if acquired_immediately {
            let _ = status_tx.send(WorkerInitStatus::LeaderReady);
        }

        let current_pid = unsafe { GetCurrentProcessId() };
        serve_pipe_loop(
            pipe_handle.as_raw(),
            &io_event,
            shutdown_event.as_raw(),
            current_pid,
            &queue,
        );
        // Drop order matters: `pipe_handle` closes BEFORE `_mutex_guard` releases the leader
        // mutex so a waiting standby window sees the pipe name already free.
        drop(pipe_handle);
    }

    fn serve_pipe_loop(
        pipe: *mut c_void,
        io_event: &WinHandle,
        shutdown_event: *mut c_void,
        current_pid: u32,
        queue: &AsyncOpenQueue,
    ) {
        loop {
            // Check shutdown before starting a new accept.
            if unsafe { WaitForSingleObject(shutdown_event, 0) } == WAIT_OBJECT_0 {
                break;
            }

            let mut overlapped = new_overlapped(io_event);
            let connected = unsafe { ConnectNamedPipe(pipe, &mut overlapped) };
            if connected == 0 {
                let err_code = io::Error::last_os_error().raw_os_error().unwrap_or(0);
                if err_code == ERROR_IO_PENDING {
                    let wait_handles = [shutdown_event, io_event.as_raw()];
                    let wait_res =
                        unsafe { WaitForMultipleObjects(2, wait_handles.as_ptr(), 0, INFINITE) };
                    if wait_res != WAIT_OBJECT_0 + 1 {
                        unsafe {
                            let _ = CancelIoEx(pipe, &mut overlapped);
                            let mut ignored: u32 = 0;
                            let _ = GetOverlappedResult(pipe, &mut overlapped, &mut ignored, 1);
                        }
                        break;
                    }
                    let mut ignored: u32 = 0;
                    if unsafe { GetOverlappedResult(pipe, &mut overlapped, &mut ignored, 1) } == 0 {
                        let _ = unsafe { DisconnectNamedPipe(pipe) };
                        continue;
                    }
                } else if err_code != ERROR_PIPE_CONNECTED {
                    let _ = unsafe { DisconnectNamedPipe(pipe) };
                    continue;
                }
            }

            handle_connected_client(pipe, io_event, shutdown_event, current_pid, queue);

            unsafe {
                let _ = FlushFileBuffers(pipe);
                let _ = DisconnectNamedPipe(pipe);
            }
        }
    }

    fn handle_connected_client(
        pipe: *mut c_void,
        io_event: &WinHandle,
        shutdown_event: *mut c_void,
        current_pid: u32,
        queue: &AsyncOpenQueue,
    ) {
        let deadline = Instant::now() + IPC_IO_TIMEOUT;
        let payload = match read_frame_overlapped(pipe, io_event, Some(shutdown_event), deadline) {
            Ok(bytes) => bytes,
            Err(_) => return,
        };

        let accepted = match validate_and_decode_request(&payload) {
            Ok(paths) => {
                queue.push(paths);
                true
            }
            Err(_) => false,
        };

        if let Ok(resp) = encode_response_frame(accepted, current_pid) {
            let _ = write_all_overlapped(pipe, &resp, io_event, Some(shutdown_event), deadline);
        }
    }

    struct EnumForegroundCtx {
        target_pid: u32,
        found_hwnd: *mut c_void,
    }

    unsafe extern "system" fn enum_process_main_window_cb(
        hwnd: *mut c_void,
        l_param: isize,
    ) -> i32 {
        let ctx = unsafe { &mut *(l_param as *mut EnumForegroundCtx) };
        let mut window_pid: u32 = 0;
        unsafe {
            let _ = GetWindowThreadProcessId(hwnd, &mut window_pid);
        }
        if window_pid == ctx.target_pid
            && unsafe { IsWindowVisible(hwnd) } != 0
            && unsafe { GetWindow(hwnd, GW_OWNER) }.is_null()
        {
            ctx.found_hwnd = hwnd;
            return 0;
        }
        1
    }

    fn find_current_process_main_window_hwnd() -> *mut c_void {
        let current_pid = unsafe { GetCurrentProcessId() };
        // Prefer the active window on the UI thread when it is a top-level window of this process.
        let active_hwnd = unsafe { GetActiveWindow() };
        if !active_hwnd.is_null() {
            let mut active_pid: u32 = 0;
            unsafe {
                let _ = GetWindowThreadProcessId(active_hwnd, &mut active_pid);
            }
            if active_pid == current_pid && unsafe { GetWindow(active_hwnd, GW_OWNER) }.is_null() {
                return active_hwnd;
            }
        }

        let mut ctx = EnumForegroundCtx {
            target_pid: current_pid,
            found_hwnd: ptr::null_mut(),
        };
        unsafe {
            let _ = EnumWindows(
                enum_process_main_window_cb,
                (&mut ctx as *mut EnumForegroundCtx) as isize,
            );
        }
        ctx.found_hwnd
    }

    pub(super) fn bring_current_process_window_to_foreground_win() {
        let hwnd = find_current_process_main_window_hwnd();
        if !hwnd.is_null() {
            unsafe {
                if IsIconic(hwnd) != 0 {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = BringWindowToTop(hwnd);
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }

    pub(super) fn set_current_process_window_always_on_top_win(always_on_top: bool) -> bool {
        let hwnd = find_current_process_main_window_hwnd();
        if hwnd.is_null() {
            return false;
        }
        let insert_after = if always_on_top {
            HWND_TOPMOST
        } else {
            HWND_NOTOPMOST
        };
        let ok = unsafe {
            SetWindowPos(
                hwnd,
                insert_after,
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
            )
        };
        ok != 0
    }
}

#[cfg(unix)]
mod unix_ipc {
    use std::fs;
    use std::io::{ErrorKind, Read, Write};
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::net::{UnixListener, UnixStream};
    use std::path::{Path, PathBuf};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc;
    use std::thread::{self, JoinHandle};
    use std::time::{Duration, Instant};

    use anyhow::{Context, Result};

    use super::{
        AsyncOpenQueue, ForwardOutcome, IPC_IO_TIMEOUT, MAX_IPC_PAYLOAD_BYTES,
        SingleInstanceHandle, WorkerInitStatus, decode_response, encode_request_frame,
        encode_response_frame, endpoint_hash_hex, validate_and_decode_request,
    };
    use crate::storage::os_fs::{InstanceLock, restrict_dir_permissions};

    pub(super) struct PlatformWorker {
        stop_flag: Arc<AtomicBool>,
        socket_path: PathBuf,
        join_handle: Option<JoinHandle<()>>,
    }

    impl PlatformWorker {
        pub(super) fn shutdown(mut self) {
            self.stop_flag.store(true, Ordering::SeqCst);
            // Wake accept() promptly if listening.
            let _ = UnixStream::connect(&self.socket_path);
            if let Some(handle) = self.join_handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn socket_path_for(app_root_dir: &Path) -> PathBuf {
        let hash = endpoint_hash_hex(app_root_dir);
        app_root_dir.join(format!("ipc-{}.sock", &hash[..12]))
    }

    fn lock_path_for(app_root_dir: &Path) -> PathBuf {
        let hash = endpoint_hash_hex(app_root_dir);
        app_root_dir.join(format!("ipc-{}.lock", &hash[..12]))
    }

    fn read_frame(stream: &mut UnixStream) -> Result<Vec<u8>> {
        let mut len_buf = [0u8; 4];
        stream.read_exact(&mut len_buf)?;
        let len = u32::from_le_bytes(len_buf) as usize;
        if len == 0 || len > MAX_IPC_PAYLOAD_BYTES {
            anyhow::bail!("IPC frame length {len} exceeds bounds");
        }
        let mut payload = vec![0u8; len];
        stream.read_exact(&mut payload)?;
        Ok(payload)
    }

    pub(super) fn platform_try_forward(
        app_root_dir: &Path,
        paths: &[PathBuf],
        _deadline: Instant,
    ) -> ForwardOutcome {
        let Ok(request_frame) = encode_request_frame(paths) else {
            return ForwardOutcome::TransientFailure;
        };
        let sock_path = socket_path_for(app_root_dir);
        let mut stream = match UnixStream::connect(&sock_path) {
            Ok(s) => s,
            Err(err) if err.kind() == ErrorKind::NotFound => return ForwardOutcome::NotFound,
            Err(err) if err.kind() == ErrorKind::PermissionDenied => {
                return ForwardOutcome::AccessDenied;
            }
            Err(_) => return ForwardOutcome::TransientFailure,
        };
        let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
        let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));
        if stream.write_all(&request_frame).is_err() {
            return ForwardOutcome::TransientFailure;
        }
        let Ok(resp_bytes) = read_frame(&mut stream) else {
            return ForwardOutcome::TransientFailure;
        };
        match decode_response(&resp_bytes) {
            Ok(resp) if resp.accepted => ForwardOutcome::Forwarded,
            _ => ForwardOutcome::TransientFailure,
        }
    }

    pub(super) fn platform_start_worker(
        app_root_dir: &Path,
        allow_standby: bool,
    ) -> Result<(SingleInstanceHandle, WorkerInitStatus)> {
        fs::create_dir_all(app_root_dir)?;
        restrict_dir_permissions(app_root_dir);

        let queue = AsyncOpenQueue::default();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let (status_tx, status_rx) = mpsc::sync_channel::<WorkerInitStatus>(1);

        let sock_path = socket_path_for(app_root_dir);
        let lock_path = lock_path_for(app_root_dir);
        let queue_for_thread = queue.clone();
        let stop_for_thread = stop_flag.clone();
        let sock_for_thread = sock_path.clone();

        let join_handle = thread::Builder::new()
            .name("oxidepad-single-instance".to_owned())
            .spawn(move || {
                run_unix_worker(
                    &sock_for_thread,
                    &lock_path,
                    allow_standby,
                    queue_for_thread,
                    stop_for_thread,
                    status_tx,
                );
            })
            .context("failed spawning Unix IPC worker thread")?;

        let status = status_rx.recv().unwrap_or(WorkerInitStatus::Failed);
        let handle = SingleInstanceHandle {
            queue,
            receiver_taken: false,
            worker: Some(PlatformWorker {
                stop_flag,
                socket_path: sock_path,
                join_handle: Some(join_handle),
            }),
        };
        Ok((handle, status))
    }

    fn run_unix_worker(
        sock_path: &Path,
        lock_path: &Path,
        allow_standby: bool,
        queue: AsyncOpenQueue,
        stop_flag: Arc<AtomicBool>,
        status_tx: mpsc::SyncSender<WorkerInitStatus>,
    ) {
        let mut acquired_immediately = true;
        let lock = match InstanceLock::try_acquire(lock_path) {
            Ok(Some(l)) => l,
            Ok(None) => {
                if !allow_standby {
                    let _ = status_tx.send(WorkerInitStatus::Busy);
                    return;
                }
                acquired_immediately = false;
                let _ = status_tx.send(WorkerInitStatus::Standby);
                loop {
                    if stop_flag.load(Ordering::SeqCst) {
                        return;
                    }
                    if let Ok(Some(l)) = InstanceLock::try_acquire(lock_path) {
                        break l;
                    }
                    thread::sleep(Duration::from_millis(100));
                }
            }
            Err(_) => {
                let _ = status_tx.send(WorkerInitStatus::Failed);
                return;
            }
        };

        let _ = fs::remove_file(sock_path);
        let listener = match UnixListener::bind(sock_path) {
            Ok(l) => l,
            Err(_) => {
                if acquired_immediately {
                    let _ = status_tx.send(WorkerInitStatus::Failed);
                }
                return;
            }
        };
        let _ = fs::set_permissions(sock_path, fs::Permissions::from_mode(0o600));

        if acquired_immediately {
            let _ = status_tx.send(WorkerInitStatus::LeaderReady);
        }

        let current_pid = std::process::id();
        for stream_res in listener.incoming() {
            if stop_flag.load(Ordering::SeqCst) {
                break;
            }
            let Ok(mut stream) = stream_res else {
                continue;
            };
            let _ = stream.set_read_timeout(Some(IPC_IO_TIMEOUT));
            let _ = stream.set_write_timeout(Some(IPC_IO_TIMEOUT));
            if let Ok(payload) = read_frame(&mut stream) {
                let accepted = match validate_and_decode_request(&payload) {
                    Ok(paths) => {
                        queue.push(paths);
                        true
                    }
                    Err(_) => false,
                };
                if let Ok(resp) = encode_response_frame(accepted, current_pid) {
                    let _ = stream.write_all(&resp);
                }
            }
        }

        drop(listener);
        let _ = fs::remove_file(sock_path);
        drop(lock);
    }
}
