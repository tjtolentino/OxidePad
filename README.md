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

## Building & Running

Requires the latest stable Rust toolchain (`stable-x86_64-pc-windows-gnu` or `stable-x86_64-pc-windows-msvc` on Windows):

```powershell
cargo run --release
```

Open one or more files directly from the command line:

```powershell
cargo run --release -- README.md plugins/syntaxes/go.toml
```

## Running Tests & Lints

```powershell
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

