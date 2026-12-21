# OxidePad

I liked notepad's simplicity but it's missing some features. Notepad++ is feature packed but looks dated. Love Notepad2 but they've been adamant in adding tabs. So here is OxidePad.

OxidePad is a fast, minimal, GPU-accelerated tabbed notepad replacement built in **Rust** with **GPUI 0.3.0**.

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/F8U82CAG6F)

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

## Rust Setup

OxidePad targets **Rust Edition 2024** (`gpui 0.3.0`) and tracks the latest stable Rust compiler.

### 1. Install `rustup` (Rust Toolchain Manager)

On Windows (PowerShell):

```powershell
winget install --id Rustlang.Rustup -e
```

Or download and run `rustup-init.exe` directly:

```powershell
Invoke-WebRequest -Uri "https://win.rustup.rs/x86_64" -OutFile "$env:TEMP\rustup-init.exe"
& "$env:TEMP\rustup-init.exe" -y
```

After installation, **restart your terminal** (or add `$env:USERPROFILE\.cargo\bin` to `$env:PATH`) and ensure the latest stable compiler is active:

```powershell
rustup update stable
rustc --version
cargo --version
```

### 2. Configure a Windows C/C++ Linker & Resource Compiler

`build.rs` embeds the native Windows `.ico` resource (`assets/oxidepad.rc`), and GPUI links against Windows DirectX 11 system libraries. Choose **either** toolchain below:

#### Option A: MinGW-w64 (`gnu` target)

Requires MinGW-w64 (`gcc.exe`, `ld.exe`, and `windres.exe`) on your `PATH`:

```powershell
rustup toolchain install stable-x86_64-pc-windows-gnu
rustup default stable-x86_64-pc-windows-gnu
```

#### Option B: Visual Studio Build Tools (`msvc` target)

Requires Visual Studio (or Build Tools for Visual Studio) with the **Desktop development with C++** workload (MSVC x64 C/C++ libraries + Windows 10/11 SDK with `rc.exe`):

```powershell
rustup toolchain install stable-x86_64-pc-windows-msvc
rustup default stable-x86_64-pc-windows-msvc
```

_(Note: If GNU Coreutils is installed on Windows, ensure `C:\Program Files\coreutils\bin\link.exe` does not shadow MSVC's `link.exe` on `PATH`.)_

## Compiling & Running

### Development Build

```powershell
# Compile debug binary (target\debug\oxidepad.exe)
cargo build

# Compile and launch immediately
cargo run
```

### Optimized Production Release Build

Recommended for production use (enables LTO & symbol stripping into 1 standalone `oxidepad.exe` binary with zero non-system DLLs, embeds the Windows notepad icon, hides the background console window, and automatically mirrors `plugins\syntax\*` and `plugins\themes\*` into `target\release\plugins\` via `build.rs`):

```powershell
cargo build --release
```

The self-contained production folder is `target\release\`, containing:

- `target\release\oxidepad.exe` (single standalone executable)
- `target\release\plugins\syntax\*.toml` (15 external syntax definitions)
- `target\release\plugins\themes\*.toml` (4 external theme definitions)

When distributing OxidePad, ship `oxidepad.exe` together with its adjacent `plugins\` folder (custom user `.toml` plugins in `%LOCALAPPDATA%\OxidePad\plugins\{syntax,themes}\` are also loaded automatically).

### Automated Releases (GitHub Actions)

The workflow in `.github/workflows/release.yml` runs on every push to `main` (and via manual `workflow_dispatch`):

1. Runs `cargo check --all-targets --locked`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked`, and `cargo build --release --locked` on `windows-latest`.
2. Packages `oxidepad-v<version>-windows-x86_64.zip` containing only `oxidepad.exe` and the full `plugins\` directory, verifying its exact contents.
3. Creates or updates a **draft** GitHub Release tagged `v<version>` (from `Cargo.toml`) for manual review before publishing. If a published release already exists for that version, the workflow skips overwriting it until `version` in `Cargo.toml` is bumped.

### Opening Files from the Command Line

```powershell
cargo run --release -- README.md plugins/syntax/go.toml
# Or directly via the compiled binary:
.\target\release\oxidepad.exe README.md
```

## Type-Checking, Tests & Lints

```powershell
cargo check --all-targets
cargo test
cargo clippy --all-targets -- -D warnings
```

## Creating a Custom Syntax Plugin (`plugins\syntax\`)

Create a `.toml` file in `plugins/syntax/` (or `%LOCALAPPDATA%\OxidePad\plugins\syntax\`):

```toml
id = "lua"
name = "Lua"
extensions = ["lua"]
line_comments = ["--"]
block_comment_start = "--[["
block_comment_end = "]]"

[[rules]]
pattern = '"(?:\\.|[^"\\])*"'
token = "string"

[[rules]]
pattern = '(?:and|break|do|else|elseif|end|for|function|if|in|local|not|or|repeat|return|then|until|while)\b'
token = "keyword"

[[rules]]
pattern = '(?:true|false|nil)\b'
token = "constant"

[[rules]]
pattern = '\d+(?:\.\d+)?\b'
token = "number"
```

Supported semantic `token` values: `plain`, `keyword`, `type_name`, `function`, `string`, `number`, `comment`, `operator`, `attribute`, `heading`, `constant`.

## Creating a Custom Theme Plugin (`plugins\themes\`)

Create a `.toml` file in `plugins/themes/` (or `%LOCALAPPDATA%\OxidePad\plugins\themes\`) using `#RRGGBB` or `#RRGGBBAA` hex colors:

```toml
id = "midnight"
name = "Midnight"
appearance = "dark" # or "light"

[ui]
app_bg = "#0f1115"
toolbar_bg = "#13161c"
tab_bar_bg = "#101318"
tab_active_bg = "#181c24"
tab_hover_bg = "#151920"
editor_bg = "#141820"
gutter_bg = "#141820"
active_line_bg = "#ffffff08"
status_bar_bg = "#101318"
elevated_bg = "#1b202a"
border = "#252b37"
border_subtle = "#1d222c"
text_primary = "#e6eaf2"
text_secondary = "#9da7b8"
text_muted = "#5f697a"
accent = "#63a4ff"
accent_soft = "#63a4ff26"
selection_bg = "#4c8dff3d"
find_match_bg = "#f2b84b42"
cursor = "#63a4ff"
dirty_dot = "#f0b45b"
saved_badge = "#63c888"

[syntax]
plain = "#dfe4ed"
keyword = "#c792ea"
type_name = "#64d2c3"
function = "#72b0ff"
string = "#9ece6a"
number = "#f5a97f"
comment = "#667085"
operator = "#7dcfff"
attribute = "#e0af68"
heading = "#7aa2f7"
constant = "#f7768e"
```

[![ko-fi](https://ko-fi.com/img/githubbutton_sm.svg)](https://ko-fi.com/F8U82CAG6F)
