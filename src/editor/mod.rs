mod document;
mod history;

pub use document::{Document, LineEnding, is_default_untitled_title, split_line_for_wrap};
pub use history::{EditHistory, HistoryEntry};
