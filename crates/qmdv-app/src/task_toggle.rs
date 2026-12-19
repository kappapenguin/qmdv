//! Safe, atomic write-back for GFM task-list checkboxes.

use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use qmdv_core::doc::{Block, BlockKind};
use qmdv_core::tabs::TabId;

use crate::window_state::WindowState;

/// Ignore watcher echoes caused by our own checkbox write for this long.
pub(crate) const OWN_WRITE_ECHO_MS: u64 = 400;

/// Tooltip shown when hovering a task-list checkbox.
pub(crate) fn task_checkbox_tooltip(checked: bool) -> &'static str {
    if checked {
        "未完了にする"
    } else {
        "完了にする"
    }
}

/// Outcome of a task-checkbox write-back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum TaskToggleOutcome {
    /// The checkbox was toggled and written back; `text` is the decoded new
    /// document content for the in-memory tab.
    Updated { text: String },
    /// The offset no longer matched `[ ]` / `[x]` / `[X]` (external edit):
    /// nothing was written; `text` is the latest decoded file content.
    Reloaded { text: String },
}

/// Apply a checkbox toggle to `path` and write it back atomically.
///
/// The file is re-read from disk first so an external edit is never
/// overwritten using a stale AST offset. A missing/read-only file or a failed
/// atomic replace returns an error without touching the original file.
pub(crate) fn toggle_task_checkbox_file(
    path: &Path,
    byte_offset: usize,
    target_checked: bool,
) -> Result<TaskToggleOutcome, String> {
    let raw = std::fs::read(path).map_err(|error| format!("ファイルを読み込めません: {error}"))?;
    let Some(updated) = qmdv_core::toggle_task_checkbox_bytes(&raw, byte_offset, target_checked)
    else {
        let text = qmdv_core::lines::decode_utf8(raw);
        return Ok(TaskToggleOutcome::Reloaded { text });
    };
    write_file_atomic(path, &updated).map_err(|error| {
        if error.kind() == std::io::ErrorKind::PermissionDenied {
            "読み取り専用または書き込み権限がありません".to_owned()
        } else {
            format!("ファイルに書き込めません: {error}")
        }
    })?;
    let text = qmdv_core::lines::decode_utf8(updated);
    Ok(TaskToggleOutcome::Updated { text })
}

/// Atomically replace `path` with `bytes` using a unique temp file in the same
/// directory followed by a rename. The temp file is always cleaned up on
/// failure; the destination's permissions are preserved best-effort.
pub(crate) fn write_file_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let metadata = std::fs::metadata(path)?;
    if metadata.permissions().readonly() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "読み取り専用ファイルです",
        ));
    }
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("document");
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp_path = parent.join(format!(
        ".{file_name}.qmdv-{}-{seq}.tmp",
        std::process::id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        let _ = std::fs::set_permissions(&temp_path, metadata.permissions());
        std::fs::rename(&temp_path, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result
}

/// Update the in-memory Markdown tab after a checkbox write-back while keeping
/// the current scroll position (`scroll_y`) and document horizontal scroll
/// (`doc_h_scroll` lives on the renderer and is not reset by `clear_layout`).
pub(crate) fn apply_task_toggle_to_tab(state: &mut WindowState, tab_id: TabId, text: &str) {
    if !state.tabs.reload(tab_id, text) {
        return;
    }
    if let Some(renderer) = state.renderers.get_mut(&tab_id) {
        renderer.clear_layout();
        renderer.clear_code_block_styles();
    }
    state.code_highlights.remove(&tab_id);
    state.chunk_views.remove(&tab_id);
    if state.tabs.active_id() == Some(tab_id) {
        state.scroll_motion = None;
        state.clear_selection();
        state.search.invalidate();
        if state.search.open {
            state.refresh_search();
        }
        state.clamp_scroll();
    }
}

/// Add a chunk section's source byte start to every known task offset.
pub(crate) fn offset_task_checkboxes(blocks: &mut [Block], base: usize) {
    if base == 0 {
        return;
    }
    for block in blocks {
        match &mut block.kind {
            BlockKind::List { items, .. } => {
                for item in items {
                    if let Some(offset) = item.task_offset.as_mut() {
                        *offset = offset.saturating_add(base);
                    }
                    offset_task_checkboxes(&mut item.blocks, base);
                }
            }
            BlockKind::Quote { blocks, .. } | BlockKind::Details { blocks, .. } => {
                offset_task_checkboxes(blocks, base);
            }
            _ => {}
        }
    }
}
