# OxidePad

OxidePad is a fast, minimal, GPU-accelerated tabbed notepad replacement built in **Rust** with **GPUI 0.3.0**.

## Features

- **Clean, Distraction-Free UI**: Minimal top toolbar with custom vector notepad branding (`assets/oxidepad.svg`, `assets/oxidepad.ico` embedded as the native Windows executable, titlebar, and taskbar icon), crisp monospace canvas, and compact status bar.
- **Horizontal or Vertical Tabs**: Switch instantaneously between a classic top tab strip and a vertical left sidebar (`Ctrl+Shift+T` or `Tabs: Top / Side`).
- **Oxide Dark & Oxide Light Schemes**: Cohesive dark and light UI + syntax color palettes (`Ctrl+Shift+L` or `Theme: Dark / Light`).
- **Modular & Plugin-Extensible Syntax Highlighting**:
  - **12 Built-in Modules**: Plain Text, Rust, Python, JavaScript / TypeScript, JSON, TOML / INI, YAML, Markdown, HTML / XML, CSS, C / C++, SQL, and Shell / PowerShell.
  - **Drop-in `.toml` Syntax Plugins**: Add new languages without recompiling by placing `.toml` files in `./plugins/syntaxes/` or `%LOCALAPPDATA%\OxidePad\plugins\syntaxes\` (includes bundled **Go** and **Dockerfile** plugins). Click the syntax name in the status bar and choose **Reload Syntax Plugins** to hot-reload.
- **Crash-Safe Autosave & Session Restore**:
  - Periodically autosaves open tabs and session state every 3 seconds using atomic file replacement.
  - Scratch (`Untitled`) tabs persist automatically across restarts without prompting.
  - Toggle direct disk autosave on or off anytime from the status bar (`Autosave: On / Off`).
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

### Optimized Release Build

Recommended for daily use (enables full optimizations, embeds the Windows notepad icon, and hides the background console window):

```powershell
cargo build --release
```

The standalone executable is written to `target\release\oxidepad.exe`. If you move `oxidepad.exe` to another folder, copy the `plugins\syntaxes\` directory next to it (or place `.toml` syntax plugins in `%LOCALAPPDATA%\OxidePad\plugins\syntaxes\`).

### Opening Files from the Command Line

```powershell
cargo run --release -- README.md plugins/syntaxes/go.toml
# Or directly via the compiled binary:
.\target\release\oxidepad.exe README.md
```

## Type-Checking, Tests & Lints

```powershell
cargo check --all-targets
cargo test
cargo clippy --all-targets -- -D warnings
```

## Creating a Custom Syntax Plugin

Create a `.toml` file in `plugins/syntaxes/` (or `%LOCALAPPDATA%\OxidePad\plugins\syntaxes\`):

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

