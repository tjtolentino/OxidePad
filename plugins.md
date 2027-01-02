# OxidePad Plugins

## Creating a Custom Syntax Plugin (`plugins\syntax\`)

Create a `.toml` file in `plugins/syntax/` next to `oxidepad.exe` (or `%LOCALAPPDATA%\OxidePad\plugins\syntax\` if the app folder is read-only):

```toml
id = "lua"
name = "Lua"
extensions = ["lua"]
indent_style = "spaces" # optional: "tabs" (default) or "spaces"
indent_spaces = 2       # optional: 1-16 (default: 4)
auto_close_tags = false # optional: true for HTML/XML-like tag languages (default: false)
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

Create a `.toml` file in `plugins/themes/` next to `oxidepad.exe` (or `%LOCALAPPDATA%\OxidePad\plugins\themes\` if the app folder is read-only) using `#RRGGBB` or `#RRGGBBAA` hex colors:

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

## Custom File Type Icons (`plugins\icons\`)

When you run **Help → Set as Default File Handler...** on Windows, OxidePad assigns each supported file-type group a `.ico` icon from `plugins/icons/` next to `oxidepad.exe` (falling back to `%LOCALAPPDATA%\OxidePad\plugins\icons\` only if the app folder is read-only):

- Each syntax plugin file in `plugins/syntax/<name>.toml` automatically matches `plugins/icons/<name>.ico` (for example, `html.toml` → `html.ico`, `toml.toml` → `toml.ico`, and built-in Plain Text → `plain.ico`).
- If no matching `<name>.ico` exists, OxidePad uses `plugins/icons/default.ico`.
