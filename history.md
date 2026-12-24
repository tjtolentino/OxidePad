# OXIDEPAD CHANGE HISTORY

## 2026-12-15

- Enforced a single active native file dialog instance via `FileDialogGuard` and parented `rfd::AsyncFileDialog` for Open File.
- Improved Open File dialog startup responsiveness by moving off `background_executor` onto `rfd::AsyncFileDialog` (dedicated STA thread) and pre-warming both `CLSID_FileOpenDialog` and `CLSID_FileSaveDialog` along with System32 shell dialog DLLs (`comdlg32.dll`, `ExplorerFrame.dll`, `propsys.dll`).
- Added unit tests for single-instance dialog locking and Windows COM file dialog pre-warming.
- Added `package.ps1` to sync the `Cargo.toml` version to the current date (`yy.M.d` / `YY.MM.DD`), compile the release binary (halting with an error notification on build failure), and package `target\release\oxidepad.exe` and `target\release\plugins` into `release\oxidepad_YYMMDD<a-z>.zip` with automatic `a`–`z` suffixes.
- Added a standalone, interactive `codemap.html` visual diagram of the OxidePad codebase with clickable module details, guided workflow traces, live search, light/dark themes, and a searchable file directory to make the project easy for newcomers to explore.
- Added a Batch / CMD syntax plugin to highlight Windows `.bat` and `.cmd` scripts (including comments, labels, strings, variables, commands, and operators) and automatically list them in Save dialogs, along with tests and updated documentation.

## 2026-12-20

- Added per-tab indentation settings (defaulting to Tabs) so each tab can independently use Tabs or Spaces—with quick presets (2, 4, 8) or a custom number of spaces (1–16)—accessible from the status bar and the View menu and remembered across restarts.

## 2026-12-21

- Added a startup self-update feature that checks GitHub once when OxidePad opens, asks for confirmation if a newer version is available, saves open tabs, closes running OxidePad windows from the same folder, extracts the update strictly into that same folder, and relaunches automatically; also added a `Check for Updates on Startup` toggle in the Help menu so it can be turned off and remembered across restarts.

## 2026-12-23

- Created a SQLite3 project memory database at `assets/memory.db` to store OxidePad's structure, key design decisions, conventions, and work history so future development sessions can quickly look up and update project knowledge.
- Improved untitled tab numbering so new scratch tabs start at `Untitled 1` and automatically reuse the lowest available number when earlier untitled tabs are closed.
- Added clickable web links in the editor: valid web URLs containing a domain and top-level domain (with optional scheme and subdomain) are highlighted and underlined, show a `"Ctrl+left click to open"` tooltip on hover (with a hand cursor while holding `Ctrl`), and open in your default browser on `Ctrl+Click`.
- Added automatic bracket closing for `()`, `[]`, and `{}` with cursor placement inside the pair, selection wrapping, smart skip-over on closing brackets, single-step empty-pair `Backspace`, and indented `Enter` expansion.
- Strengthened crash and incident recovery so open tabs and their contents are saved to private recovery storage within ~500ms of edits (and on tab switches, window focus loss, and app exit), protected by a backup session manifest, clean file-backed fallback snapshots for missing/offline files, and automatic orphan buffer recovery on startup.

## 2026-12-24

- Aligned tabs to shared column tab stops across all lines (in both Tabs and Spaces modes, and across monospace and proportional fonts), with matching status-bar column numbers and straight vertical arrow-key navigation across tabbed lines.
- Fixed Windows self-updates silently exiting without installing when clicking **Update Now**, tightened updater temp-folder cleanup and error logging, retained descriptive startup update status messages and flexible version detection for `latest`-tagged GitHub releases, and opened GitHub release notes in a new `"New Updates"` tab once an update finishes and relaunches.
- Expanded clickable editor links so local development and network URLs—such as `http://localhost:5173`, `localhost:5173`, local server names (`http://intranet/docs`), and IPv4/IPv6 addresses (`http://127.0.0.1:8080`, `http://[::1]:3000`)—highlight and open in your default browser on `Ctrl+Click`.
- Logged the latest 100 status bar messages with timestamps to `oxidepad.log` in the same folder as the OxidePad executable (while keeping the status bar itself clean without timestamps), made the green status message clickable to open `oxidepad.log` directly in OxidePad, and automatically closed any open `oxidepad.log` tab when opening or closing the app.
- Added external file change detection and auto-reload for already-open files (enabled by default, with an **Auto-Reload Changed Files** toggle under **File** right below **Open...**): unchanged tabs reload automatically, and if an open file changes on disk while you have unsaved edits, OxidePad prompts you to **Reload File** (overwriting your unsaved session), **Save & Overwrite** (overwriting the file on disk), or **Keep Session**—automatically disabling **Auto-Reload Changed Files** whenever you choose not to reload.
- Added a **Set as Default File Handler...** option under **Help** (on Windows) to register OxidePad as a per-user Windows file handler for all supported file types and open Windows Default Apps directly to OxidePad, using multi-resolution `.ico` icons from `plugins/icons/` (matching each syntax plugin filename such as `html.toml` → `html.ico`, with `plain.ico` for Plain Text, `default.ico` as the fallback, and optional user overrides in `%LOCALAPPDATA%\OxidePad\plugins\icons\`).
- Added a Windows SmartScreen warning with safe launch and checksum verification instructions to `README.md`, and updated `build-package.ps1` to bundle `UpdateOxidePad.exe` alongside `oxidepad.exe` and `plugins/` and automatically record the latest `oxidepad.exe` version and SHA-256 hash in both `README.md` and `oxidepad.exe.sha256`.
- Replaced the PowerShell-based self-updater with a dedicated standalone `UpdateOxidePad.exe` utility invoked by OxidePad when a newer release is found: it verifies the release version, fetches `oxidepad.exe.sha256` from GitHub, downloads and extracts the latest release zip, closes running OxidePad instances in the same folder, backs up and replaces `oxidepad.exe`, verifies the new binary's SHA-256 hash (automatically restoring the previous binary if the hash does not match), logs every step to `UpdateOxidePad.log`, cleans up temporary/backup files, and relaunches OxidePad.
