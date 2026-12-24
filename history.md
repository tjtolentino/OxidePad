# OXIDEPAD CHANGE HISTORY

## 2026-12-15 17:28:34 +08:00

- Enforced a single active native file dialog instance via `FileDialogGuard` and parented `rfd::AsyncFileDialog` for Open File.
- Improved Open File dialog startup responsiveness by moving off `background_executor` onto `rfd::AsyncFileDialog` (dedicated STA thread) and pre-warming both `CLSID_FileOpenDialog` and `CLSID_FileSaveDialog` along with System32 shell dialog DLLs (`comdlg32.dll`, `ExplorerFrame.dll`, `propsys.dll`).
- Added unit tests for single-instance dialog locking and Windows COM file dialog pre-warming.

## 2026-12-15 17:50:44 +08:00

- Added `package.ps1` to sync the `Cargo.toml` version to the current date (`yy.M.d` / `YY.MM.DD`), compile the release binary (halting with an error notification on build failure), and package `target\release\oxidepad.exe` and `target\release\plugins` into `release\oxidepad_<version>.zip` with automatic `a`–`z` conflict suffixes.

## 2026-12-15 17:57:41 +08:00

- Updated `package.ps1` archive naming to always use `oxidepad_YYMMDD<a-z>.zip` (without dots in the date and always appending an `a`–`z` suffix, e.g., `oxidepad_261215a.zip`, `oxidepad_261215b.zip`).

## 2026-12-15 19:19:10 +08:00

- Added a standalone, interactive `codemap.html` visual diagram of the OxidePad codebase with clickable module details, guided workflow traces, live search, light/dark themes, and a searchable file directory to make the project easy for newcomers to explore.

## 2026-12-15 22:56:51 +08:00

- Added a Batch / CMD syntax plugin to highlight Windows `.bat` and `.cmd` scripts (including comments, labels, strings, variables, commands, and operators) and automatically list them in Save dialogs, along with tests and updated documentation.

## 2026-12-20 21:58:00 +08:00

- Added per-tab indentation settings (defaulting to Tabs) so each tab can independently use Tabs or Spaces—with quick presets (2, 4, 8) or a custom number of spaces (1–16)—accessible from the status bar and the View menu and remembered across restarts.

## 2026-12-21 21:58:00 +08:00

- Added a startup self-update feature that checks GitHub once when OxidePad opens, asks for confirmation if a newer version is available, saves open tabs, closes running OxidePad windows from the same folder, extracts the update strictly into that same folder, and relaunches automatically; also added a `Check for Updates on Startup` toggle in the Help menu so it can be turned off and remembered across restarts.

## 2026-12-23 18:51:00 +08:00

- Created a SQLite3 project memory database at `assets/memory.db` to store OxidePad's structure, key design decisions, conventions, and work history so future development sessions can quickly look up and update project knowledge.

## 2026-12-23 23:12:04 +08:00

- Improved untitled tab numbering so new scratch tabs start at `Untitled 1` and automatically reuse the lowest available number when earlier untitled tabs are closed.
- Added clickable web links in the editor: valid web URLs containing a domain and top-level domain (with optional scheme and subdomain) are highlighted and underlined, show a `"Ctrl+left click to open"` tooltip on hover (with a hand cursor while holding `Ctrl`), and open in your default browser on `Ctrl+Click`.
- Added automatic bracket closing for `()`, `[]`, and `{}` with cursor placement inside the pair, selection wrapping, smart skip-over on closing brackets, single-step empty-pair `Backspace`, and indented `Enter` expansion.
- Strengthened crash and incident recovery so open tabs and their contents are saved to private recovery storage within ~500ms of edits (and on tab switches, window focus loss, and app exit), protected by a backup session manifest, clean file-backed fallback snapshots for missing/offline files, and automatic orphan buffer recovery on startup.

## 2026-12-24 00:05:00 +08:00

- Aligned tabs to shared column tab stops across all lines (in both Tabs and Spaces modes, and across monospace and proportional fonts), with matching status-bar column numbers and straight vertical arrow-key navigation across tabbed lines.

## 2026-12-24 02:05:00 +08:00

- Fixed Windows self-updates silently exiting without installing when clicking **Update Now**, tightened updater temp-folder cleanup and error logging, retained descriptive startup update status messages and flexible version detection for `latest`-tagged GitHub releases, and opened GitHub release notes in a new `"New Updates"` tab once an update finishes and relaunches.

## 2026-12-24 12:59:00 +08:00

- Expanded clickable editor links so local development and network URLs—such as `http://localhost:5173`, `localhost:5173`, local server names (`http://intranet/docs`), and IPv4/IPv6 addresses (`http://127.0.0.1:8080`, `http://[::1]:3000`)—highlight and open in your default browser on `Ctrl+Click`.

## 2026-12-24 13:20:00 +08:00

- Logged the latest 100 status bar messages with timestamps to `oxidepad.log` in the same folder as the OxidePad executable (while keeping the status bar itself clean without timestamps), and made the green status message clickable to open `oxidepad.log` directly in OxidePad.
- Added external file change detection and auto-reload for already-open files (enabled by default, with an **Auto-Reload Changed Files** toggle under **File** right below **Open...**): OxidePad notifies you when an open file changes or is removed on disk, automatically reloads unchanged tabs when enabled, and preserves your unsaved edits if you have local changes.
