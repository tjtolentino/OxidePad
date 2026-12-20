mod document;
mod history;

pub use document::{
    DEFAULT_INDENT_SPACES, Document, IndentStyle, LineEnding, MAX_INDENT_SPACES,
    MIN_INDENT_SPACES, is_default_untitled_title, split_line_for_wrap,
};
pub use history::{EditHistory, HistoryEntry};
