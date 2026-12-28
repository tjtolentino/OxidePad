# OxidePad

I liked notepad's simplicity but it's missing some features. Notepad++ is feature packed but looks dated. Love Notepad2 but they've been adamant in adding tabs. So here is OxidePad.

OxidePad is a fast, minimal, GPU-accelerated tabbed notepad replacement built in **Rust** with **GPUI 0.3.0**.

## Features

- **GPU-Accelerated, Minimal UI**: Powered by Zed's GPUI framework for responsive rendering in a clean, distraction-free workspace.
- **Flexible Tabbed Workspace**: Position tabs on the **Top**, **Left**, or **Right**, reorder tabs by drag-and-drop, right-click menu, or `Ctrl+Shift+PageUp`/`PageDown`, scroll overflowing tab bars via mouse wheel or arrow controls with a pinned `+` button and auto-scroll to the active tab, double-click empty tab-bar space to open a new tab, rename untitled scratch tabs inline (double-click, right-click, or `F2`), with recent-file history (including starred favorites that survive Clear Recent Files) and closed-tab restoration.
- **Smart Editing, Zoom & Hidden Characters**: Auto-closes `()`, `[]`, and `{}` pairs (with selection wrapping, smart skip-over, paired `Backspace`, and indented `Enter` expansion), highlights clickable web URLs (`Ctrl+Click`), supports independent editor zoom levels (`50%–300%` via `View → Zoom`, `Ctrl+Mouse Scroll`, or `Ctrl+`/`Ctrl-`/`Ctrl+0`), and includes a **Show Hidden Characters** toggle (`View → Show Hidden Characters` / `Ctrl+Shift+8`) for spaces, tabs, line endings (`CRLF`/`LF`), and invisible characters.
- **Plugin-Driven Syntax Highlighting**: All language definitions live externally in `plugins\syntax\*.toml` (15 languages included), populate the Save / Save As file-type list and default extension automatically, and can be extended or hot-reloaded without recompiling.
- **Plugin-Driven Color Themes**: Dark and light schemes load from `plugins\themes\*.toml` (includes Oxide Dark, Oxide Light, Nord, Paper Light, Terminal Green, Terminal Blue, and Terminal Orange).
- **Autosave & Crash-Safe Session Restore**: Flushes private recovery snapshots within ~500ms of edits (plus tab switches, focus loss, and exit), keeps a backup session manifest (`session.json.bak`), recovers missing/offline file-backed tabs and orphan buffers after crashes or power loss, and remembers per-tab indentation and workspace preferences across restarts.
- **Per-Tab Indentation**: Defaults to **Tabs**, with the option to switch any tab to **Spaces** (presets or custom `1–16` spaces) from the status bar or `View → Indentation`, remembered independently per tab.
- **Startup Self-Update**: Checks GitHub Releases once at startup (can be toggled under `Help → Check for Updates on Startup`) with status-bar feedback, prompts before updating, safely downloads and extracts the latest release into the same folder as the running app after closing running instances and autosaving open tabs, and opens the GitHub release notes in a new `"New Updates"` tab after relaunching.

## Screenshots

### Oxide Dark

![OxidePad in Oxide Dark theme with Shell syntax highlighting](assets/screenshots/screenshot-dark-oxidepad.jpg)

### Oxide Light

![OxidePad in Oxide Light theme with plain text editing](assets/screenshots/screenshot-light-oxidepad.jpg)

### Paper Light

![OxidePad in Paper Light theme with Shell syntax highlighting](assets/screenshots/screenshot-paper-oxidepad.jpg)

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/F8U82CAG6F)

## Windows SmartScreen Warning

> [!WARNING]
> OxidePad releases are currently **unsigned**. When launching `oxidepad.exe` for the first time, Windows Defender SmartScreen may show a **"Windows protected your PC"** warning with *"Unknown publisher"*. This is expected for unsigned open-source binaries and does not mean the file is malicious.

### How to Safely Proceed

1. **Verify the SHA-256 checksum (recommended)** — After extracting the release archive, open PowerShell in the extracted folder and compare the hash against the official value listed below:
   ```powershell
   Get-FileHash .\oxidepad.exe -Algorithm SHA256
   ```
2. **Option A: Unblock the archive before extracting (prevents the prompt)**
   - Right-click the downloaded `oxidepad_*.zip` file and select **Properties**.
   - At the bottom of the **General** tab, check **Unblock** and click **OK**.
   - Extract the archive and run `oxidepad.exe`.
3. **Option B: Run from the SmartScreen prompt**
   - Double-click `oxidepad.exe`.
   - When the **"Windows protected your PC"** dialog appears, click **More info**.
   - Confirm the SHA-256 hash matches below, then click **Run anyway**.

### Latest Release Checksum

<!-- LATEST_SHA256_START -->
- **Version:** `26.12.28`
- **File:** `oxidepad.exe`
- **SHA-256:** `EEDAE03A9135D05341CF55F844431F30B8F5FD08617C17C4C2CDE872040C3787`
<!-- LATEST_SHA256_END -->
