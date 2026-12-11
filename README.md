# OxidePad

OxidePad is a fast, minimal, GPU-accelerated tabbed notepad replacement built in **Rust** with **GPUI 0.3.0**.

## Features

- **Clean, Consolidated Menu UI**: Minimal top menu bar (`File`, `Edit`, `View`, `Help`) with custom vector notepad branding (`assets/oxidepad.svg` and `assets/oxidepad.ico` embedded as the native Windows executable, titlebar, and taskbar icon), crisp monospace canvas, and compact status bar.
  - **File Menu**: `New Tab`, `Open...`, **`Recent Files ▸`** submenu (with one-click reopen and `Clear Recent Files`), `Save`, `Save As...`, `Autosave`, `Close Tab`, `Reopen Closed Tab`, `Exit`.
  - **Edit Menu**: `Undo`, `Redo`, `Cut`, `Copy`, `Paste`, `Select All`, `Duplicate Line`, `Delete Line` (`Ctrl+Shift+K`), `Find...`, `Replace...`, `Go to Line...`.
  - **View Menu**: `Word Wrap`, `Line Numbers`, **`Tab Position ▸`** submenu (`Top`, `Left`, `Right`), **`Themes ▸`** submenu (dynamically loaded from `plugins\themes\`), **`Font Family ▸`** submenu (auto-discovers installed system & coding fonts), **`Font Size ▸`** submenu (`10`–`32` pt presets + Zoom In/Out/Reset), and `Reload Plugins`.
  - **Help Menu**: **`About OxidePad`** (`F1` — displays app name, version, `"Created by Ozom + AI"`, and a clickable link to `https://github.com/tjtolentino/OxidePad`).
- **Right-Click Editor Context Menu**: Right-click anywhere in the editor (preserving active text selections) for quick access to `Cut`, `Copy`, `Paste`, `Delete`, `Delete Line`, `Duplicate Line`, `UPPERCASE`, `lowercase`, `Sort Lines`, `Trim Trailing Whitespace`, `Undo`, `Redo`, and `Select All`.
- **Top, Left, or Right Tabs**: Move the tab bar between **Top** (horizontal strip), **Left** (vertical sidebar), or **Right** (vertical sidebar) from `View` or cycle with `Ctrl+Shift+T`.
- **100% Plugin-Driven Themes (`plugins\themes\`)**:
  - Themes are loaded dynamically from `.toml` files in `./plugins/themes/` (and `%LOCALAPPDATA%\OxidePad\plugins\themes\`).
  - Ships with **Oxide Dark**, **Oxide Light**, **Nord**, and **Paper Light**; switch anytime via `View` or cycle with `Ctrl+Shift+L`.
- **100% Plugin-Driven Syntax Highlighting (`plugins\syntax\`)**:
  - All code languages live as external `.toml` plugin definitions in `./plugins/syntax/` (and `%LOCALAPPDATA%\OxidePad\plugins\syntax\`) rather than being hardcoded into the binary.
  - Ships with 14 language plugins: **Rust**, **Python**, **JavaScript / TypeScript**, **JSON**, **TOML / INI**, **YAML**, **Markdown**, **HTML / XML**, **CSS**, **C / C++**, **SQL**, **Shell / PowerShell**, **Go**, and **Dockerfile**.
  - Hot-reload both syntax and theme plugins at runtime via `View -> Reload Plugins`.
- **Crash-Safe Autosave & Session Restore**:
  - Periodically autosaves open tabs and session state every 3 seconds using atomic file replacement.
  - Scratch (`Untitled`) tabs persist automatically across restarts without prompting.
- **Essential Notepad Productivity**:
  - Undo / Redo (`Ctrl+Z` / `Ctrl+Y`), Auto-indent, Block Indent / Unindent (`Tab` / `Shift+Tab`), Duplicate Line (`Ctrl+D`).
  - Inline Find (`Ctrl+F`), Find & Replace (`Ctrl+H`) with case-sensitivity toggle and live match highlights, and Go to Line (`Ctrl+G`).
  - Word Wrap (`Alt+Z`), Line Numbers toggle, `CRLF` / `LF` line-ending preservation & toggle, Font Zoom (`Ctrl+=`, `Ctrl+-`, `Ctrl+0`), and Reopen Closed Tab (`Ctrl+Shift+W`).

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

*(Note: If GNU Coreutils is installed on Windows, ensure `C:\Program Files\coreutils\bin\link.exe` does not shadow MSVC's `link.exe` on `PATH`.)*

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
- `target\release\plugins\syntax\*.toml` (14 external syntax definitions)
- `target\release\plugins\themes\*.toml` (4 external theme definitions)

When distributing OxidePad, ship `oxidepad.exe` together with its adjacent `plugins\` folder (custom user `.toml` plugins in `%LOCALAPPDATA%\OxidePad\plugins\{syntax,themes}\` are also loaded automatically).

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
