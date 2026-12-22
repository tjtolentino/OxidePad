# OxidePad

I liked notepad's simplicity but it's missing some features. Notepad++ is feature packed but looks dated. Love Notepad2 but they've been adamant in adding tabs. So here is OxidePad.

OxidePad is a fast, minimal, GPU-accelerated tabbed notepad replacement built in **Rust** with **GPUI 0.3.0**.

## Features

- **GPU-Accelerated, Minimal UI**: Powered by Zed's GPUI framework for responsive rendering in a clean, distraction-free workspace.
- **Flexible Tabbed Workspace**: Position tabs on the **Top**, **Left**, or **Right**, scroll overflowing tab bars via mouse wheel or arrow controls with a pinned `+` button and auto-scroll to the active tab, double-click empty tab-bar space to open a new tab, rename untitled scratch tabs inline (double-click, right-click, or `F2`), with recent-file history and closed-tab restoration.
- **Plugin-Driven Syntax Highlighting**: All language definitions live externally in `plugins\syntax\*.toml` (15 languages included), populate the Save / Save As file-type list and default extension automatically, and can be extended or hot-reloaded without recompiling.
- **Plugin-Driven Color Themes**: Dark and light schemes load from `plugins\themes\*.toml` (includes Oxide Dark, Oxide Light, Nord, and Paper Light).
- **Autosave & Session Restore**: Periodically saves open documents, untitled scratch tabs, per-tab indentation settings, and workspace preferences (font family, font size, layout, and theme) across restarts.
- **Per-Tab Indentation**: Defaults to **Tabs**, with the option to switch any tab to **Spaces** (presets or custom `1–16` spaces) from the status bar or `View → Indentation`, remembered independently per tab.
- **Startup Self-Update**: Checks GitHub Releases once at startup for newer versions (can be disabled anytime under `Help → Check for Updates on Startup`), prompts before updating, and safely downloads and extracts the latest release into the same folder as the running app after closing running instances in that folder and autosaving open tabs.

## Screenshots

### Oxide Dark

![OxidePad in Oxide Dark theme with Shell syntax highlighting](assets/screenshots/screenshot-dark-oxidepad.jpg)

### Oxide Light

![OxidePad in Oxide Light theme with plain text editing](assets/screenshots/screenshot-light-oxidepad.jpg)

### Paper Light

![OxidePad in Paper Light theme with Shell syntax highlighting](assets/screenshots/screenshot-paper-oxidepad.jpg)

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/F8U82CAG6F)