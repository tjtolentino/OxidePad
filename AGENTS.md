# AGENTS.md

- When running `cargo` commands (`cargo check`, `cargo test`, `cargo clippy`, `cargo build`) on Windows, always prefix them with `cmd /c` (for example: `cmd /c cargo check`) so the subshell exits cleanly upon completion.
- Always log changes made to history.md with the timestamp as the header. Keep it simple and concise and easy to understand even for none technical people. Consolidate similar or related items into one.
- Use sqlite3 database in assets/memory.db as memory for AI efficiency.
- Always update the version in the cargo.toml file to the current date in the format of "YY.MM.DD"
- No need to run testing if changes made does not affect the app. (Example: documentations)
- Terminate and cleanup any running scripts or sessions that seems to be taking to long or is stuck if tasks being worked on are confirmed and verified to be completed.
