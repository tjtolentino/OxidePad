# OxidePad Compiler Setup and Testing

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

When distributing OxidePad, ship `oxidepad.exe` together with its adjacent `plugins\` folder. Settings (`session.json`), crash-recovery buffers (`autosave\`, `sessions\`), logs (`oxidepad.log`, `update.log`), and custom `.toml`/`.ico` plugins are all stored in the same folder as `oxidepad.exe` (falling back to `%LOCALAPPDATA%\OxidePad\` only if the app folder is read-only).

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
