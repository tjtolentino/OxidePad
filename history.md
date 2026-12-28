# OXIDEPAD CHANGE HISTORY

## 2026-12-15

- Prevented multiple Open/Save file dialogs from opening at once.
- Made the Open File dialog launch faster on Windows.
- Added automated tests for file dialog locking and fast startup.
- Added a release packaging script to build, version, and zip OxidePad.
- Added an interactive visual codebase map (`codemap.html`).
- Added Batch / CMD (`.bat`, `.cmd`) syntax highlighting and Save dialog support.

## 2026-12-20

- Added per-tab Tabs/Spaces indentation settings (1–16 spaces), remembered across restarts.

## 2026-12-21

- Added optional startup self-updates from GitHub with confirmation, tab saving, and relaunch.

## 2026-12-23

- Added a local project memory database (`assets/memory.db`) for development continuity.
- Improved untitled tab numbering to start at `Untitled 1` and reuse closed numbers.
- Added clickable web links in the editor (`Ctrl+Click` to open in browser).
- Added automatic bracket closing for `()`, `[]`, and `{}` with smart editing support.
- Strengthened crash recovery with rapid autosave snapshots, backup sessions, and orphan tab recovery.

## 2026-12-24

- Aligned tab stops evenly across lines and fonts for clean vertical navigation.
- Fixed Windows self-update failures and opened release notes in a `"New Updates"` tab after updating.
- Extended clickable links to support `localhost`, local network names, and IP addresses.
- Logged the latest 100 status messages to clickable `oxidepad.log` (auto-closed on launch/exit).
- Added auto-reload for files changed on disk, with a conflict prompt when you have unsaved edits.
- Added a Windows **Set as Default File Handler...** option with custom file-type icons.
- Added SmartScreen verification guidance to `README.md` and automated SHA-256 checksum updates in release builds.
- Replaced the PowerShell updater with a standalone `UpdateOxidePad.exe` featuring hash checks and rollback.

## 2026-12-25

- Hardened self-updater security (renamed to `updateoxidepad.exe`) with pre-install checksum checks, strict file rules, and full rollback.
- Fixed editor data-safety bugs in undo tracking, international text input (IME), and special line breaks.
- Added multi-window session isolation so concurrent windows do not overwrite each other and crashed windows still recover.
- Hardened Windows file safety, private folder permissions, symlink protection, and executable version metadata.
- Improved large-file editing, scrolling, search, and UI responsiveness with background saving and modal focus protection.
- Polished plugins, link detection, Windows file associations, packaging safety, tab limits (200), and minor editor/UI bugs.

## 2026-12-27

- Opening files from Explorer now reuses an existing open OxidePad window instead of launching a new one.
- Added tab reordering via drag-and-drop, right-click menu, and keyboard shortcuts in both horizontal and vertical layouts.
- Added starring/favoriting for items in the Recent Files menu so starred files stay pinned and survive Clear Recent Files.
- Added editor zoom levels (`View → Zoom` and `Ctrl+Mouse Scroll`) and a `Show Hidden Characters` option for spaces, tabs, line endings, and invisible characters.
- Added horizontal scrolling (shown only when text extends offscreen with Word Wrap off) and fixed off-screen typing/cursor visibility when Word Wrap is disabled.
- Added a real-time **View Update Logs** viewer and a **Force Replace** recovery option (with a SHA-256 hash bypass warning confirmation) inside the Update Available dialog whenever an update fails.
- Updated `oxidepad.exe.sha256` and `oxidepadupdater.exe.sha256` to store bare SHA-256 hashes, renamed the standalone updater to `oxidepadupdater.exe` (logging to `update.log`), and switched update detection to compare installed binary hashes against the manifests instead of version numbers.
- Removed the `(OxidePad)` suffix from Windows default file-type labels and renamed `Plain Text File` to `Text File`.
- Added a **Help → Verify Hashes...** dialog to compare installed `oxidepad.exe` and `oxidepadupdater.exe` SHA-256 digests against the official GitHub manifests.

## 2026-12-28

- Limited automatic startup update checks to once per day, while opening **Help → About OxidePad** always triggers a manual update check with live status and a **Check Again** button.
- Added language-specific indentation defaults (tabs or spaces and indent width) to all syntax plugin files, automatically applied when opening files or switching syntax while defaulting to Tabs if omitted.
- Highlighted matching occurrences across the editor when selecting text, and highlighted matching `()`, `[]`, and `{}` bracket pairs when the cursor is at or right after a bracket.
- Widened and increased the height and row spacing of the Recent Files menu so entries are easier to read and click.
- Added three Matrix-inspired terminal themes (**Terminal Green**, **Terminal Blue**, and **Terminal Orange**) and darkened the **Oxide Dark** theme.
