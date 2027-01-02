mod file_associations;
mod os_fs;
mod session;
mod single_instance;
mod status_log;

pub use file_associations::{
    DEFAULT_FILE_ICON_FILENAME, FileAssociationPlan, RegistryWriteOp, WINDOWS_APP_DESCRIPTION,
    WINDOWS_CAPABILITIES_SUBKEY, WINDOWS_DEFAULT_APPS_FALLBACK_URI, WINDOWS_DEFAULT_APPS_URI,
    WINDOWS_GENERIC_PROG_ID, WINDOWS_REGISTERED_APP_NAME, build_windows_association_plan,
    register_as_windows_default_handler, resolve_icon_location_for_group, sanitize_display_name,
    sanitize_extension, sanitize_icon_stem, sanitize_prog_id_suffix,
};
pub use os_fs::{InstanceLock, open_regular_file_no_follow};
pub use session::{
    AppSettings, AutosaveOutcome, BackgroundIncidentRecovery, BackgroundRecoveryTask,
    DEFAULT_ZOOM_PERCENT, DeferredTabLoad, ExternalFileChange, FileFingerprint, LoadedSession,
    LoadedSessionMetadata, MAX_DOCUMENT_FILE_BYTES, MAX_RECENT_FILES, MAX_SESSION_FILE_BYTES,
    MAX_STARRED_RECENT_FILES, MAX_ZOOM_PERCENT, MIN_ZOOM_PERCENT, RecentFilesRef, RestoredTab,
    RestoredTabContent, SessionManifest, SessionStore, StarToggleOutcome, TabPosition,
    TabSessionEntry, ZOOM_STEP_PERCENT, default_editor_font_family, file_fingerprint,
    inspect_external_file_change, is_recent_file_starred, is_status_log_path, load_file_content,
    migrate_legacy_session_dir_if_needed, normalize_startup_untitled, paths_match,
    read_file_to_string_limited, read_regular_file_with_fingerprint, record_recent_file,
    resolve_app_data_dir, sanitize_recent_file_list, strip_status_log_documents,
    toggle_starred_recent_file, write_file_atomic,
};
pub use single_instance::{
    MAX_IPC_PATHS_PER_REQUEST, MAX_IPC_PAYLOAD_BYTES, OpenRequestReceiver, SingleInstanceHandle,
    StartupAction, bring_current_process_window_to_foreground, coordinate_startup,
    resolve_cli_paths, set_current_process_window_always_on_top, validate_and_decode_request,
};
pub use status_log::{
    MAX_STATUS_LOG_ENTRIES, STATUS_LOG_FILENAME, StatusLog, current_local_date,
    current_local_timestamp, format_unix_timestamp_utc, is_valid_calendar_date,
    should_run_startup_update_check,
};
