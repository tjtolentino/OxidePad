# OXIDEPAD CHANGE HISTORY

## 2026-12-15

- Prevented multiple Open/Save dialogs from opening at once.
- Made the Windows Open File dialog launch faster.
- Added automated tests for file dialogs and fast startup.
- Added a script to build, version, and zip releases.
- Added an interactive codebase map (`codemap.html`).
- Added Batch/CMD (`.bat`, `.cmd`) syntax highlighting and Save support.

## 2026-12-20

- Added remembered per-tab Tabs/Spaces indentation settings (1–16 spaces).

## 2026-12-21

- Added optional GitHub self-updates with confirmation, tab saving, and relaunch.

## 2026-12-23

- Added a local project memory database (`assets/memory.db`).
- Started untitled tabs at `Untitled 1` and reused closed numbers.
- Added clickable web links (`Ctrl+Click` to open).
- Added smart auto-closing for `()`, `[]`, and `{}` brackets.
- Strengthened crash recovery with rapid autosave and backup sessions.

## 2026-12-24

- Aligned tab stops evenly across lines and fonts.
- Fixed Windows self-updates and opened release notes after updating.
- Expanded clickable links to `localhost`, local network names, and IPs.
- Logged the latest 100 status messages to clickable `oxidepad.log`.
- Added auto-reload for externally changed files, with unsaved-edit prompts.
- Added Windows **Set as Default File Handler...** with custom icons.
- Added SmartScreen verification steps to `README.md` and auto-updated release checksums.
- Replaced the updater with standalone `UpdateOxidePad.exe` (hash checks and rollback).

## 2026-12-25

- Hardened updater security (`updateoxidepad.exe`) with stricter verification and full rollback.
- Fixed data-safety bugs in undo, international text input, and special line breaks.
- Isolated multi-window sessions so open windows don't overwrite each other and still recover.
- Hardened Windows file safety, private folder permissions, and app version metadata.
- Improved large-file editing, scrolling, search, background saving, and UI responsiveness.
- Polished plugins, link detection, file associations, packaging, a 200-tab limit, and minor bugs.

## 2026-12-27

- Opening files from Explorer now reuses an existing OxidePad window.
- Added tab reordering via drag-and-drop, right-click menu, and shortcuts.
- Added starred favorites in Recent Files that stay pinned across clears.
- Added editor zoom (`View → Zoom` / `Ctrl+Scroll`) and a **Show Hidden Characters** toggle.
- Added auto-appearing horizontal scrolling and fixed off-screen cursor visibility with Word Wrap off.
- Added live **View Update Logs** and a **Force Replace** recovery option (with warning) for failed updates.
- Renamed the updater to `oxidepadupdater.exe` (`update.log`) and switched update checks to file-hash comparisons.
- Simplified Windows file-type labels (removed `(OxidePad)` and renamed `Plain Text File` to `Text File`).
- Added **Help → Verify Hashes...** to check installed files against official GitHub hashes.

## 2026-12-28

- Limited startup update checks to once daily, with manual live checks in **Help → About OxidePad**.
- Added per-language indentation defaults to syntax plugins, applied automatically (defaulting to Tabs).
- Added highlighting for matching selected text and matching `()`, `[]`, and `{}` brackets.
- Enlarged the Recent Files menu and row spacing for easier reading and clicking.
- Added **Terminal Green**, **Terminal Blue**, and **Terminal Orange** themes and darkened **Oxide Dark**.

## 2026-12-29

- Changed matching selected-text highlights to show a border only, keeping text and background colors unchanged.
- Fixed double-click word selection and triple-click line selection being cut short by slight mouse movement.

## 2027-01-01

- Made file and session loading asynchronous with priority on the opened file or active tab so large files no longer freeze OxidePad on launch.
- Disabled the editor while a file is loading, re-enabled it automatically once ready, and showed loading progress in the status bar.
- Stored settings, sessions, recovery files, and plugins in the same folder as the app (with automatic one-time migration from `%LOCALAPPDATA%\OxidePad` and read-only folder fallback).

## 2027-01-02

- Added a top-right Pin button with tooltip to toggle keeping the window always on top (per session).
- Added automatic closing for HTML/XML tags (configurable per language via `auto_close_tags` in syntax TOML files).
- Added `Ctrl+Backspace` to delete whole words at a time in the editor and input boxes.
