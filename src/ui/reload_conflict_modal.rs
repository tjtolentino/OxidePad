use std::collections::VecDeque;
use std::path::PathBuf;

use gpui::{
    Context, InteractiveElement, IntoElement, MouseButton, ParentElement, SharedString, Styled,
    div, prelude::FluentBuilder, px, rgba,
};

use crate::storage::FileFingerprint;
use crate::theme::ThemePalette;
use crate::ui::workspace::OxideWorkspace;

pub const RELOAD_CONFLICT_TITLE: &str = "File Changed on Disk";
pub const RELOAD_CONFLICT_SUBTITLE: &str = "Reload the file to overwrite your unsaved session, save your current session to overwrite the file on disk, or keep your current session. Choosing not to reload will disable Auto-Reload Changed Files.";

/// Represents an open dirty tab whose backing file changed externally while auto-reload is enabled.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalReloadConflict {
    pub doc_id: String,
    pub path: PathBuf,
    pub fingerprint: FileFingerprint,
    pub error_message: Option<String>,
}

/// FIFO queue of pending external reload conflicts, deduplicated by document ID.
#[derive(Debug, Default, Clone)]
pub struct ReloadConflictQueue {
    items: VecDeque<ExternalReloadConflict>,
}

impl ReloadConflictQueue {
    /// Queues a conflict for `doc_id`, or updates the existing entry in-place if already queued.
    /// Returns `true` when a new document was added to the queue.
    pub fn enqueue(&mut self, conflict: ExternalReloadConflict) -> bool {
        if let Some(existing) = self.items.iter_mut().find(|c| c.doc_id == conflict.doc_id) {
            if existing.fingerprint != conflict.fingerprint {
                existing.error_message = None;
            }
            existing.path = conflict.path;
            existing.fingerprint = conflict.fingerprint;
            return false;
        }
        self.items.push_back(conflict);
        true
    }

    pub fn front(&self) -> Option<&ExternalReloadConflict> {
        self.items.front()
    }

    pub fn front_mut(&mut self) -> Option<&mut ExternalReloadConflict> {
        self.items.front_mut()
    }

    /// Removes any queued conflict matching `doc_id`. Returns `true` if one was removed.
    pub fn remove_doc(&mut self, doc_id: &str) -> bool {
        let before = self.items.len();
        self.items.retain(|c| c.doc_id != doc_id);
        self.items.len() != before
    }

    /// Retains only conflicts for which `predicate` returns `true`, returning removed doc IDs.
    pub fn retain_and_collect_removed<F>(&mut self, mut predicate: F) -> Vec<String>
    where
        F: FnMut(&ExternalReloadConflict) -> bool,
    {
        let mut removed = Vec::new();
        self.items.retain(|conflict| {
            if predicate(conflict) {
                true
            } else {
                removed.push(conflict.doc_id.clone());
                false
            }
        });
        removed
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }
}

pub fn format_reload_conflict_message(tab_title: &str) -> String {
    let trimmed = tab_title.trim();
    let display = if trimmed.is_empty() {
        "Untitled".to_owned()
    } else if trimmed.chars().count() > 48 {
        let prefix: String = trimmed.chars().take(47).collect();
        format!("{}…", prefix)
    } else {
        trimmed.to_owned()
    };
    format!(
        "Changes were detected in \"{}\" on disk, but your current session hasn't been saved.",
        display
    )
}

pub fn render_reload_conflict_modal(
    tab_title: &str,
    queued_count: usize,
    error_message: Option<&str>,
    palette: ThemePalette,
    cx: &mut Context<OxideWorkspace>,
) -> impl IntoElement {
    let prompt_message = SharedString::from(format_reload_conflict_message(tab_title));
    let queue_badge = (queued_count > 1).then(|| SharedString::from(format!("1 of {queued_count}")));
    let error_banner = error_message.map(|msg| SharedString::from(msg.to_owned()));

    div()
        .id("reload-conflict-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .flex()
        .items_center()
        .justify_center()
        .bg(rgba(0x00000078))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|ws, _, window, cx| {
                cx.stop_propagation();
                ws.keep_session_for_reload_conflict(window, cx);
            }),
        )
        .child(
            div()
                .id("reload-conflict-card")
                .w(px(476.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(palette.border)
                .bg(palette.elevated_bg)
                .p(px(22.0))
                .flex()
                .flex_col()
                .gap(px(12.0))
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    cx.stop_propagation();
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(10.0))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(10.0))
                                .child(
                                    div()
                                        .w(px(28.0))
                                        .h(px(28.0))
                                        .rounded(px(14.0))
                                        .border_1()
                                        .border_color(palette.dirty_dot)
                                        .bg(palette.tab_bar_bg)
                                        .flex()
                                        .flex_shrink_0()
                                        .items_center()
                                        .justify_center()
                                        .text_size(px(14.0))
                                        .text_color(palette.dirty_dot)
                                        .child("!"),
                                )
                                .child(
                                    div()
                                        .text_size(px(16.0))
                                        .text_color(palette.text_primary)
                                        .child(RELOAD_CONFLICT_TITLE),
                                ),
                        )
                        .when_some(queue_badge, |header, badge| {
                            header.child(
                                div()
                                    .px(px(10.0))
                                    .py(px(2.0))
                                    .rounded(px(10.0))
                                    .bg(palette.tab_bar_bg)
                                    .border_1()
                                    .border_color(palette.border_subtle)
                                    .text_size(px(11.5))
                                    .text_color(palette.text_secondary)
                                    .child(badge),
                            )
                        }),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .child(
                            div()
                                .text_size(px(13.0))
                                .text_color(palette.text_primary)
                                .child(prompt_message),
                        )
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .child(RELOAD_CONFLICT_SUBTITLE),
                        ),
                )
                .when_some(error_banner, |card, msg| {
                    card.child(
                        div()
                            .px(px(10.0))
                            .py(px(8.0))
                            .rounded(px(6.0))
                            .border_1()
                            .border_color(palette.dirty_dot)
                            .bg(palette.tab_bar_bg)
                            .text_size(px(12.0))
                            .text_color(palette.dirty_dot)
                            .child(msg),
                    )
                })
                .child(
                    div()
                        .w_full()
                        .h(px(1.0))
                        .my(px(2.0))
                        .bg(palette.border_subtle),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .gap(px(8.0))
                        .child(
                            div()
                                .id("reload-conflict-keep-button")
                                .px(px(12.0))
                                .py(px(6.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(palette.border)
                                .bg(palette.tab_bar_bg)
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .cursor_pointer()
                                .hover(move |s| {
                                    s.bg(palette.tab_hover_bg)
                                        .text_color(palette.text_primary)
                                })
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|ws, _, window, cx| {
                                        ws.keep_session_for_reload_conflict(window, cx);
                                    }),
                                )
                                .child("Keep Session"),
                        )
                        .child(
                            div()
                                .id("reload-conflict-save-button")
                                .px(px(14.0))
                                .py(px(6.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(palette.border)
                                .bg(palette.tab_active_bg)
                                .text_size(px(12.0))
                                .text_color(palette.text_primary)
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.tab_hover_bg))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|ws, _, window, cx| {
                                        ws.save_session_for_reload_conflict(window, cx);
                                    }),
                                )
                                .child("Save & Overwrite"),
                        )
                        .child(
                            div()
                                .id("reload-conflict-reload-button")
                                .px(px(14.0))
                                .py(px(6.0))
                                .rounded(px(5.0))
                                .border_1()
                                .border_color(palette.accent)
                                .bg(palette.accent_soft)
                                .text_size(px(12.0))
                                .text_color(palette.accent)
                                .cursor_pointer()
                                .hover(move |s| s.bg(palette.selection_bg))
                                .on_mouse_up(
                                    MouseButton::Left,
                                    cx.listener(|ws, _, window, cx| {
                                        ws.reload_file_for_reload_conflict(window, cx);
                                    }),
                                )
                                .child("Reload File"),
                        ),
                ),
        )
}

#[cfg(test)]
mod tests {
    use super::{ExternalReloadConflict, ReloadConflictQueue, format_reload_conflict_message};
    use std::path::PathBuf;

    #[test]
    fn reload_conflict_message_formats_and_truncates_long_titles() {
        assert_eq!(
            format_reload_conflict_message("notes.txt"),
            "Changes were detected in \"notes.txt\" on disk, but your current session hasn't been saved."
        );
        assert_eq!(
            format_reload_conflict_message("   "),
            "Changes were detected in \"Untitled\" on disk, but your current session hasn't been saved."
        );
        let long = "x".repeat(80);
        let msg = format_reload_conflict_message(&long);
        assert!(msg.contains('…'));
        assert!(msg.len() < 160);
    }

    #[test]
    fn reload_conflict_queue_deduplicates_updates_fingerprint_and_clears() {
        let mut queue = ReloadConflictQueue::default();
        assert!(queue.is_empty());

        let first = ExternalReloadConflict {
            doc_id: "tab-1".to_owned(),
            path: PathBuf::from("a.txt"),
            fingerprint: (10, None),
            error_message: None,
        };
        assert!(queue.enqueue(first));
        assert_eq!(queue.len(), 1);

        // Simulate a failed reload error attached to the active entry.
        queue.front_mut().unwrap().error_message = Some("Read failed".to_owned());

        // Re-enqueuing the same doc with a newer fingerprint updates in place and clears stale errors.
        let updated = ExternalReloadConflict {
            doc_id: "tab-1".to_owned(),
            path: PathBuf::from("a.txt"),
            fingerprint: (25, None),
            error_message: None,
        };
        assert!(!queue.enqueue(updated));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.front().unwrap().fingerprint, (25, None));
        assert_eq!(queue.front().unwrap().error_message, None);

        // Enqueuing a second document preserves FIFO ordering.
        assert!(queue.enqueue(ExternalReloadConflict {
            doc_id: "tab-2".to_owned(),
            path: PathBuf::from("b.txt"),
            fingerprint: (5, None),
            error_message: None,
        }));
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.front().unwrap().doc_id, "tab-1");

        // Removing a closed/saved doc removes only that entry.
        assert!(queue.remove_doc("tab-1"));
        assert!(!queue.remove_doc("tab-1"));
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.front().unwrap().doc_id, "tab-2");

        // Retaining filters stale entries across the entire queue and reports removed IDs.
        assert!(queue.enqueue(ExternalReloadConflict {
            doc_id: "tab-3".to_owned(),
            path: PathBuf::from("c.txt"),
            fingerprint: (9, None),
            error_message: None,
        }));
        let removed = queue.retain_and_collect_removed(|c| c.doc_id == "tab-2");
        assert_eq!(removed, vec!["tab-3".to_owned()]);
        assert_eq!(queue.len(), 1);
        assert_eq!(queue.front().unwrap().doc_id, "tab-2");

        queue.clear();
        assert!(queue.is_empty());
    }
}
