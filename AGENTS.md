# AGENTS.md

- When running `cargo` commands (`cargo check`, `cargo test`, `cargo clippy`, `cargo build`) on Windows, always prefix them with `cmd /c` (for example: `cmd /c cargo check`) so the subshell exits cleanly upon completion.
- Always log changes made to history.md with the timestamp as the header. Keep it simple and concise and easy to understand even for none technical people. Consolidate similar or related items into one.
- Use sqlite3 database in assets/memory.db as memory for AI efficiency.
- Always update the version in the cargo.toml file to the current date in the format of "YY.MM.DD"
- No need to run testing if changes made does not affect the app. (Example: documentations)
- After all test are done and verified, confirm if they want to run `build-package.ps1` to compile and build a production release. Capture the SHA-256 hash of the latest executable and update the README.md and related hash checksum files for each binary with the hash value only.
- Scan any running background tasks every minute to verify if it is still running or has completed but is just stuck waiting.
