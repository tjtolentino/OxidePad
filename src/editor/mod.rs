mod document;
mod history;

pub use document::{Document, LineEnding, split_line_for_wrap};
pub use history::{EditHistory, HistoryEntry};
