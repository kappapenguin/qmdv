//! Window-independent tab state.
//!
//! A [`TabSet`] owns the logical state of one viewer window: the ordered list
//! of open tabs, the active tab, per-tab scroll offsets and the
//! normal/updated/error status flags. It deliberately contains no rendering or
//! platform code, so it can be unit-tested headlessly.
//!
//! Rendering resources (layout caches) live in `qmdv-render` / `qmdv-app` and
//! are keyed by [`TabId`], which stays stable for the lifetime of a tab.

use std::path::{Path, PathBuf};

use crate::doc::Document;
use crate::lines::LineSource;

/// Stable identifier of a tab within a [`TabSet`].
pub type TabId = u64;

/// One open tab: file identity, parsed document and view state.
#[derive(Debug, Clone)]
pub struct Tab {
    pub id: TabId,
    /// Absolute (canonical when possible) file path, `None` for an untitled tab.
    pub path: Option<PathBuf>,
    /// Base title (normally the file name).
    pub title: String,
    pub document: Document,
    /// Vertical scroll offset in logical pixels.
    pub scroll_y: f32,
    /// The file changed on disk while this tab was inactive.
    pub updated: bool,
    /// Original load error, if the file could not be read.
    pub error: Option<String>,
    /// Hash of the source text used to detect no-op reloads.
    pub content_hash: u64,
    /// True for an empty "Ctrl+T" tab that has no file yet.
    pub placeholder: bool,
}

impl Tab {
    /// Title with the "updated" marker appended when applicable.
    pub fn display_title(&self) -> String {
        if self.updated {
            format!("{} \u{25cf}", self.title)
        } else {
            self.title.clone()
        }
    }
}

/// Result of [`TabSet::close`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseResult {
    /// The tab existed and was removed.
    pub closed: bool,
    /// The set no longer contains any tab (the window should close).
    pub empty: bool,
}

/// Ordered collection of tabs for a single window.
#[derive(Debug, Default)]
pub struct TabSet {
    tabs: Vec<Tab>,
    active: Option<TabId>,
    next_id: TabId,
}

impl TabSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn len(&self) -> usize {
        self.tabs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.tabs.is_empty()
    }

    pub fn tabs(&self) -> &[Tab] {
        &self.tabs
    }

    pub fn active_id(&self) -> Option<TabId> {
        self.active
    }

    pub fn active(&self) -> Option<&Tab> {
        self.active.and_then(|id| self.tab(id))
    }

    /// Mutable access to the active tab (e.g. to update its scroll offset).
    pub fn active_mut(&mut self) -> Option<&mut Tab> {
        let id = self.active?;
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    pub fn tab(&self, id: TabId) -> Option<&Tab> {
        self.tabs.iter().find(|t| t.id == id)
    }

    pub fn tab_mut(&mut self, id: TabId) -> Option<&mut Tab> {
        self.tabs.iter_mut().find(|t| t.id == id)
    }

    /// Ordered tab ids (parallel to [`TabSet::tabs`]).
    pub fn ids(&self) -> Vec<TabId> {
        self.tabs.iter().map(|t| t.id).collect()
    }

    /// 0-based position of `id` in the tab list.
    pub fn position(&self, id: TabId) -> Option<usize> {
        self.tabs.iter().position(|t| t.id == id)
    }

    /// Open a tab from already-loaded text. The new tab becomes active.
    pub fn open_text(&mut self, path: Option<PathBuf>, text: &str) -> TabId {
        let id = self.alloc_id();
        let title = title_for(path.as_deref());
        let tab = Tab {
            id,
            path,
            title,
            document: Document::parse(text),
            scroll_y: 0.0,
            updated: false,
            error: None,
            content_hash: content_hash(text),
            placeholder: false,
        };
        self.push_active(tab);
        id
    }

    /// Open an error tab showing `message` in the document body.
    pub fn open_error(&mut self, path: Option<PathBuf>, message: impl Into<String>) -> TabId {
        let id = self.alloc_id();
        let message = message.into();
        let title = title_for(path.as_deref());
        let body = error_document(path.as_deref(), &message);
        let tab = Tab {
            id,
            path,
            title,
            document: Document::parse(&body),
            scroll_y: 0.0,
            updated: false,
            error: Some(message),
            content_hash: content_hash(&body),
            placeholder: false,
        };
        self.push_active(tab);
        id
    }

    /// Open an empty, file-less tab (Ctrl+T).
    pub fn open_placeholder(&mut self) -> TabId {
        let id = self.alloc_id();
        let tab = Tab {
            id,
            path: None,
            title: UNTITLED.to_owned(),
            document: Document::default(),
            scroll_y: 0.0,
            updated: false,
            error: None,
            content_hash: content_hash(""),
            placeholder: true,
        };
        self.push_active(tab);
        id
    }

    /// Read `path` from disk and open it. On I/O failure an error tab is
    /// opened instead of failing the whole window.
    pub fn open_path(&mut self, path: &Path) -> TabId {
        match std::fs::read(path) {
            Ok(bytes) => {
                let text = LineSource::from_bytes_owned(bytes).into_text();
                self.open_text(Some(path.to_path_buf()), &text)
            }
            Err(e) => self.open_error(Some(path.to_path_buf()), e.to_string()),
        }
    }

    /// Make `id` the active tab (clearing its "updated" marker).
    pub fn activate(&mut self, id: TabId) -> bool {
        if let Some(tab) = self.tab_mut(id) {
            tab.updated = false;
            self.active = Some(id);
            true
        } else {
            false
        }
    }

    /// Activate the tab at 0-based `index` (used by Ctrl+1..9).
    pub fn select_index(&mut self, index: usize) -> bool {
        match self.tabs.get(index).map(|t| t.id) {
            Some(id) => self.activate(id),
            None => false,
        }
    }

    /// Activate the next tab, wrapping around. Returns the new active id.
    pub fn select_next(&mut self) -> Option<TabId> {
        let current = self.active?;
        let position = self.position(current)?;
        let next = (position + 1) % self.tabs.len();
        let id = self.tabs[next].id;
        self.activate(id);
        Some(id)
    }

    /// Activate the previous tab, wrapping around. Returns the new active id.
    pub fn select_prev(&mut self) -> Option<TabId> {
        let current = self.active?;
        let position = self.position(current)?;
        let prev = (position + self.tabs.len() - 1) % self.tabs.len();
        let id = self.tabs[prev].id;
        self.activate(id);
        Some(id)
    }

    /// Close `id`. When it was active, the neighbour to the right (or left at
    /// the end) becomes active.
    pub fn close(&mut self, id: TabId) -> CloseResult {
        let Some(position) = self.position(id) else {
            return CloseResult {
                closed: false,
                empty: self.tabs.is_empty(),
            };
        };
        self.tabs.remove(position);
        if self.active == Some(id) {
            self.active = if self.tabs.is_empty() {
                None
            } else {
                let next = position.min(self.tabs.len() - 1);
                Some(self.tabs[next].id)
            };
        }
        CloseResult {
            closed: true,
            empty: self.tabs.is_empty(),
        }
    }

    /// Replace a tab's content after an on-disk change.
    ///
    /// Returns `true` when the content actually changed. Active tabs update in
    /// place; inactive tabs additionally receive the "updated" marker.
    pub fn reload(&mut self, id: TabId, text: &str) -> bool {
        let hash = content_hash(text);
        let active = self.active;
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        if tab.content_hash == hash {
            return false;
        }
        tab.document = Document::parse(text);
        tab.content_hash = hash;
        tab.error = None;
        tab.updated = active != Some(id);
        true
    }

    /// Update a tab's title (e.g. after a file is associated with it).
    pub fn set_title(&mut self, id: TabId, title: impl Into<String>) {
        if let Some(tab) = self.tab_mut(id) {
            tab.title = title.into();
        }
    }

    fn alloc_id(&mut self) -> TabId {
        let id = self.next_id;
        self.next_id += 1;
        id
    }

    fn push_active(&mut self, tab: Tab) {
        self.active = Some(tab.id);
        self.tabs.push(tab);
    }
}

/// Title shown for a tab without a file.
pub const UNTITLED: &str = "Untitled";

/// Derive the tab title from a path's file name, falling back to [`UNTITLED`].
pub fn title_for(path: Option<&Path>) -> String {
    path.and_then(|p| p.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| UNTITLED.to_owned())
}

fn error_document(path: Option<&Path>, message: &str) -> String {
    let name = path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| UNTITLED.to_owned());
    format!("# ファイルを開けませんでした\n\n`{name}`\n\n> {message}\n")
}

/// Stable 64-bit FNV-1a hash of the source text.
pub fn content_hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_text_sets_title_and_active() {
        let mut set = TabSet::new();
        let id = set.open_text(Some(PathBuf::from("docs/readme.md")), "# hi\n");
        assert_eq!(set.len(), 1);
        assert_eq!(set.active_id(), Some(id));
        assert_eq!(set.active().unwrap().title, "readme.md");
        assert!(!set.active().unwrap().document.blocks.is_empty());
    }

    #[test]
    fn new_tab_becomes_active_and_previous_keeps_state() {
        let mut set = TabSet::new();
        let a = set.open_text(Some(PathBuf::from("a.md")), "# a\n");
        set.active_mut().unwrap().scroll_y = 42.0;
        let b = set.open_text(Some(PathBuf::from("b.md")), "# b\n");
        assert_eq!(set.active_id(), Some(b));
        assert_eq!(set.tab(a).unwrap().scroll_y, 42.0);
    }

    #[test]
    fn placeholder_has_no_path() {
        let mut set = TabSet::new();
        let id = set.open_placeholder();
        let tab = set.tab(id).unwrap();
        assert!(tab.placeholder);
        assert!(tab.path.is_none());
        assert_eq!(tab.title, UNTITLED);
        assert!(tab.document.blocks.is_empty());
    }

    #[test]
    fn close_active_selects_right_neighbour() {
        let mut set = TabSet::new();
        let a = set.open_text(Some(PathBuf::from("a.md")), "a");
        let b = set.open_text(Some(PathBuf::from("b.md")), "b");
        let c = set.open_text(Some(PathBuf::from("c.md")), "c");
        assert_eq!(set.active_id(), Some(c));

        let result = set.close(b);
        assert!(result.closed);
        assert!(!result.empty);
        // `b` was not active, so `c` stays active.
        assert_eq!(set.active_id(), Some(c));

        let result = set.close(c);
        assert!(result.closed);
        assert_eq!(set.active_id(), Some(a));

        let result = set.close(a);
        assert!(result.closed);
        assert!(result.empty);
        assert_eq!(set.active_id(), None);
    }

    #[test]
    fn close_last_active_falls_back_to_left() {
        let mut set = TabSet::new();
        let a = set.open_text(Some(PathBuf::from("a.md")), "a");
        let b = set.open_text(Some(PathBuf::from("b.md")), "b");
        assert_eq!(set.active_id(), Some(b));
        set.close(b);
        assert_eq!(set.active_id(), Some(a));
    }

    #[test]
    fn select_next_and_prev_wrap() {
        let mut set = TabSet::new();
        let a = set.open_text(Some(PathBuf::from("a.md")), "a");
        let b = set.open_text(Some(PathBuf::from("b.md")), "b");
        assert_eq!(set.active_id(), Some(b));
        assert_eq!(set.select_next(), Some(a));
        assert_eq!(set.select_next(), Some(b));
        assert_eq!(set.select_prev(), Some(a));
    }

    #[test]
    fn select_index_is_bounds_checked() {
        let mut set = TabSet::new();
        let a = set.open_text(Some(PathBuf::from("a.md")), "a");
        let _b = set.open_text(Some(PathBuf::from("b.md")), "b");
        assert!(set.select_index(0));
        assert_eq!(set.active_id(), Some(a));
        assert!(!set.select_index(9));
        assert_eq!(set.active_id(), Some(a));
    }

    #[test]
    fn reload_active_does_not_mark_updated() {
        let mut set = TabSet::new();
        let id = set.open_text(Some(PathBuf::from("a.md")), "old");
        assert!(set.reload(id, "new"));
        let tab = set.tab(id).unwrap();
        assert!(!tab.updated);
        assert_eq!(tab.display_title(), "a.md");
    }

    #[test]
    fn reload_inactive_sets_updated_marker_and_activate_clears_it() {
        let mut set = TabSet::new();
        let a = set.open_text(Some(PathBuf::from("a.md")), "old");
        let b = set.open_text(Some(PathBuf::from("b.md")), "b");
        assert_eq!(set.active_id(), Some(b));
        assert!(set.reload(a, "new"));
        assert!(set.tab(a).unwrap().updated);
        assert_eq!(set.tab(a).unwrap().display_title(), "a.md \u{25cf}");

        set.activate(a);
        assert!(!set.tab(a).unwrap().updated);
        assert_eq!(set.tab(a).unwrap().display_title(), "a.md");
    }

    #[test]
    fn reload_same_content_is_noop() {
        let mut set = TabSet::new();
        let a = set.open_text(Some(PathBuf::from("a.md")), "same");
        let _b = set.open_text(Some(PathBuf::from("b.md")), "b");
        assert!(!set.reload(a, "same"));
        assert!(!set.tab(a).unwrap().updated);
    }

    #[test]
    fn reload_error_tab_clears_error() {
        let mut set = TabSet::new();
        let id = set.open_error(Some(PathBuf::from("missing.md")), "not found");
        assert!(set.tab(id).unwrap().error.is_some());
        assert!(set.reload(id, "# recovered\n"));
        assert!(set.tab(id).unwrap().error.is_none());
        set.activate(id);
        assert!(!set.tab(id).unwrap().updated);
    }

    #[test]
    fn open_missing_path_creates_error_tab() {
        let mut set = TabSet::new();
        let id = set.open_path(Path::new("this-file-does-not-exist-qmdv.md"));
        let tab = set.tab(id).unwrap();
        assert!(tab.error.is_some());
        assert_eq!(tab.title, "this-file-does-not-exist-qmdv.md");
        assert!(!tab.document.blocks.is_empty());
    }

    #[test]
    fn title_for_handles_missing_file_name() {
        assert_eq!(title_for(Some(Path::new("/tmp/x/y.md"))), "y.md");
        assert_eq!(title_for(None), UNTITLED);
        assert_eq!(title_for(Some(Path::new(""))), UNTITLED);
    }

    #[test]
    fn content_hash_changes_with_content() {
        assert_ne!(content_hash("a"), content_hash("b"));
        assert_eq!(content_hash("same"), content_hash("same"));
    }
}
