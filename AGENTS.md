## AGENTS.md

- When running `cargo` commands (`cargo check`, `cargo test`, `cargo clippy`, `cargo build`) on Windows, always prefix them with `cmd /c` (for example: `cmd /c cargo check`) so the subshell exits cleanly upon completion.
- Always log changes made to history.md with the timestamp as the header. Keep it simple and concise and easy to understand even for none technical people. Combine multiple items into one if they are related to each other.
