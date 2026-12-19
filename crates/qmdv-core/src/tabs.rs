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
use std::sync::Arc;

use crate::chunks::{ChunkedMarkdown, FULL_PARSE_BYTES, MAX_MARKDOWN_BYTES};
use crate::doc::Document;
use crate::lines::LineSource;

/// Stable identifier of a tab within a [`TabSet`].
pub type TabId = u64;

/// How a tab's content is displayed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TabKind {
    /// Rendered Markdown (GFM).
    Markdown,
    /// Read-only source-code / plain-text view with a line-number gutter.
    Code,
    /// Standalone image viewer (PNG / JPEG / WebP / GIF / SVG). The raw file
    /// bytes are never read or UTF-8 decoded by the tab model.
    Image,
    /// The file could not be read, or is binary (contains NUL bytes).
    Error,
}

/// One open tab: file identity, parsed document (or code lines) and view state.
#[derive(Debug, Clone)]
pub struct Tab {
    pub id: TabId,
    /// Absolute (canonical when possible) file path, `None` for an untitled tab.
    pub path: Option<PathBuf>,
    /// Base title (normally the file name).
    pub title: String,
    pub kind: TabKind,
    pub document: Document,
    /// Chunked source for Markdown files above [`FULL_PARSE_BYTES`].
    ///
    /// When set, [`Tab::document`] is empty and sections are parsed lazily by
    /// the app as they scroll into view.
    pub chunked: Option<Arc<ChunkedMarkdown>>,
    /// Line-indexed source text for [`TabKind::Code`] tabs.
    ///
    /// `Arc` so background highlight jobs can borrow the text without copying
    /// the whole file; the tab and the job both only keep a reference.
    pub code: Option<Arc<LineSource>>,
    /// Code view soft-wrap toggle (Alt+Z). New tabs inherit
    /// `Settings::wrap_lines` (default `false`, horizontal scroll).
    pub wrap: bool,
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
    /// True while the file contents are being read/parsed on a worker thread.
    ///
    /// A loading tab shows a small placeholder document; the real content is
    /// installed later by [`TabSet::finish_loading`]. Opening a huge file must
    /// not block the first frame, so the app creates the tab with
    /// [`TabSet::open_loading`] and reads the file in the background.
    pub loading: bool,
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

    /// Whether this tab uses the code (line-based) viewer.
    pub fn is_code(&self) -> bool {
        self.kind == TabKind::Code
    }

    /// Whether this tab displays a standalone image.
    pub fn is_image(&self) -> bool {
        self.kind == TabKind::Image
    }

    /// Whether rendering this tab can benefit from the syntax highlighter.
    ///
    /// Code tabs always do (subject to the caller's size limit); full Markdown
    /// tabs only when they contain a fenced code block. Chunked Markdown tabs
    /// deliberately report `false`: keeping the syntect dumps resident while
    /// an 8 MiB document is open would eat into the 50 MB budget.
    pub fn wants_highlighting(&self) -> bool {
        match self.kind {
            TabKind::Code => self.code.is_some(),
            TabKind::Markdown => self.chunked.is_none() && self.document.has_code,
            TabKind::Image | TabKind::Error => false,
        }
    }

    /// Whether the document body is rendered through the chunked path.
    pub fn is_chunked(&self) -> bool {
        self.chunked.is_some()
    }
}

/// Classify a loaded file into the viewer mode for it.
///
/// Markdown extensions render as Markdown. Every other file that decoded as
/// text (no NUL bytes, valid UTF-8) opens in the read-only code viewer, even
/// when the extension is unknown or missing — unknown text is shown with the
/// generic token colouring instead of being rejected. Only binary content
/// (NUL bytes) produces an error tab.
pub fn classify(path: Option<&Path>, text: &str) -> TabKind {
    if let Some(path) = path {
        if crate::tree::is_image_extension(path) {
            return TabKind::Image;
        }
    }
    if text.as_bytes().contains(&0) {
        return TabKind::Error;
    }
    let Some(path) = path else {
        // Untitled tabs are Markdown editors/placeholders.
        return TabKind::Markdown;
    };
    if crate::tree::is_markdown(path) {
        return TabKind::Markdown;
    }
    // Known source / plain-text extensions, well-known extension-less files
    // and any unknown-but-textual content all use the code viewer.
    TabKind::Code
}

/// Whether a path would be displayed by qmdv (Markdown, the code viewer or
/// the standalone image viewer).
///
/// This is a path-only check used by the sidebar to hide binary files without
/// reading them. Supported image extensions open in the image viewer, known
/// binary extensions are rejected up front, and every other path is
/// displayable because the code viewer accepts arbitrary text. Directories
/// are not covered here; callers decide how to display them.
pub fn is_viewable_path(path: &Path) -> bool {
    crate::tree::is_image_extension(path)
        || (!crate::tree::is_binary_extension(path)
            && matches!(classify(Some(path), ""), TabKind::Markdown | TabKind::Code))
}

/// Result of [`TabSet::close`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CloseResult {
    /// The tab existed and was removed.
    pub closed: bool,
    /// The set no longer contains any tab (the window should close).
    pub empty: bool,
}

/// Clamp a classified tab to the code viewer above the absolute Markdown cap.
///
/// Up to [`MAX_MARKDOWN_BYTES`] Markdown is rendered as Markdown (fully or
/// chunked); beyond that the virtualised code viewer keeps the tab responsive.
fn bounded_kind(kind: TabKind, text: &str) -> TabKind {
    if kind == TabKind::Markdown && text.len() > MAX_MARKDOWN_BYTES {
        TabKind::Code
    } else {
        kind
    }
}

/// Ordered collection of tabs for a single window.
#[derive(Debug, Default)]
pub struct TabSet {
    tabs: Vec<Tab>,
    active: Option<TabId>,
    next_id: TabId,
    /// Soft-wrap default for code tabs opened from now on
    /// (`Settings::wrap_lines`; `false` = horizontal scroll).
    wrap_default: bool,
}

impl TabSet {
    pub fn new() -> Self {
        Self::default()
    }

    /// Set the soft-wrap value inherited by newly opened tabs.
    pub fn set_wrap_default(&mut self, wrap: bool) {
        self.wrap_default = wrap;
    }

    /// Soft-wrap value inherited by newly opened tabs.
    pub fn wrap_default(&self) -> bool {
        self.wrap_default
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

    /// Mutable access to every tab (e.g. to rescale scroll offsets on a DPI
    /// change without losing the inactive tabs' positions).
    pub fn tabs_mut(&mut self) -> &mut [Tab] {
        &mut self.tabs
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

    /// Open a tab from already-loaded text, choosing Markdown or the code
    /// viewer from the path (see [`classify`]). Binary files are opened as an
    /// error tab, exactly like a read failure.
    pub fn open_text(&mut self, path: Option<PathBuf>, text: &str) -> TabId {
        let kind = bounded_kind(classify(path.as_deref(), text), text);
        if kind == TabKind::Error {
            return self.open_error(
                path,
                "バイナリファイルのため表示できません（NUL バイトを検出）",
            );
        }
        let id = self.alloc_id();
        let title = title_for(path.as_deref());
        let (document, code, chunked) = content_for(kind, text);
        let tab = Tab {
            id,
            path,
            title,
            kind,
            document,
            chunked,
            code,
            wrap: self.wrap_default,
            scroll_y: 0.0,
            updated: false,
            error: None,
            content_hash: content_hash(text),
            placeholder: false,
            loading: false,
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
            kind: TabKind::Error,
            document: Document::parse(&body),
            chunked: None,
            code: None,
            wrap: self.wrap_default,
            scroll_y: 0.0,
            updated: false,
            error: Some(message),
            content_hash: content_hash(&body),
            placeholder: false,
            loading: false,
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
            kind: TabKind::Markdown,
            document: Document::default(),
            chunked: None,
            code: None,
            wrap: self.wrap_default,
            scroll_y: 0.0,
            updated: false,
            error: None,
            content_hash: content_hash(""),
            placeholder: true,
            loading: false,
        };
        self.push_active(tab);
        id
    }

    /// Open a standalone image tab. Only the path is stored; no bytes are
    /// read or decoded here (the image viewer probes/decodes asynchronously
    /// into the shared 10 MB LRU cache).
    pub fn open_image(&mut self, path: &Path) -> TabId {
        let id = self.alloc_id();
        let path = path.to_path_buf();
        let title = title_for(Some(&path));
        let hash = content_hash(&path.to_string_lossy());
        let tab = Tab {
            id,
            path: Some(path),
            title,
            kind: TabKind::Image,
            document: Document::default(),
            chunked: None,
            code: None,
            wrap: self.wrap_default,
            scroll_y: 0.0,
            updated: false,
            error: None,
            content_hash: hash,
            placeholder: false,
            loading: false,
        };
        self.push_active(tab);
        id
    }

    /// Read `path` from disk and open it. On I/O failure an error tab is
    /// opened instead of failing the whole window. Image extensions are
    /// detected first so their raw bytes are never read as text.
    pub fn open_path(&mut self, path: &Path) -> TabId {
        if crate::tree::is_image_extension(path) {
            return self.open_image(path);
        }
        match std::fs::read(path) {
            Ok(bytes) => {
                let text = crate::lines::decode_utf8(bytes);
                self.open_owned_text(Some(path.to_path_buf()), text)
            }
            Err(e) => self.open_error(Some(path.to_path_buf()), e.to_string()),
        }
    }

    /// Open a tab from owned text, moving it into the code viewer when needed.
    ///
    /// Unlike [`TabSet::open_text`] this never copies the file contents, which
    /// matters for large source files.
    pub fn open_owned_text(&mut self, path: Option<PathBuf>, text: String) -> TabId {
        let kind = bounded_kind(classify(path.as_deref(), &text), &text);
        if kind == TabKind::Error {
            return self.open_error(
                path,
                "バイナリファイルのため表示できません（NUL バイトを検出）",
            );
        }
        let id = self.alloc_id();
        let title = title_for(path.as_deref());
        let hash = content_hash(&text);
        let (document, code, chunked) = content_for_owned(kind, text);
        let tab = Tab {
            id,
            path,
            title,
            kind,
            document,
            chunked,
            code,
            wrap: self.wrap_default,
            scroll_y: 0.0,
            updated: false,
            error: None,
            content_hash: hash,
            placeholder: false,
            loading: false,
        };
        self.push_active(tab);
        id
    }

    /// Open a Markdown tab whose contents are still being read in the
    /// background (see [`Tab::loading`]).
    ///
    /// The tab is active immediately and shows a small "読み込み中…"
    /// placeholder, so window creation and the first frame never wait for a
    /// huge file. Call [`TabSet::finish_loading`] when the worker has the text.
    pub fn open_loading(&mut self, path: PathBuf) -> TabId {
        let id = self.alloc_id();
        let title = title_for(Some(&path));
        let tab = Tab {
            id,
            path: Some(path),
            title,
            kind: TabKind::Markdown,
            document: Document::parse(LOADING_PLACEHOLDER),
            chunked: None,
            code: None,
            wrap: self.wrap_default,
            scroll_y: 0.0,
            updated: false,
            error: None,
            content_hash: content_hash(LOADING_PLACEHOLDER),
            placeholder: false,
            loading: true,
        };
        self.push_active(tab);
        id
    }

    /// Install the background-loaded text into a tab created by
    /// [`TabSet::open_loading`].
    ///
    /// Returns `false` when the tab was closed (or already finished) before the
    /// worker returned, so stale jobs are harmless. The tab keeps its id, its
    /// position in the tab bar and its scroll offset (normally 0).
    pub fn finish_loading(&mut self, id: TabId, text: String) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        if !tab.loading {
            return false;
        }
        let path = tab.path.clone();
        let kind = bounded_kind(classify(path.as_deref(), &text), &text);
        if kind == TabKind::Error {
            let message = "バイナリファイルのため表示できません（NUL バイトを検出）";
            let body = error_document(path.as_deref(), message);
            tab.kind = TabKind::Error;
            tab.document = Document::parse(&body);
            tab.chunked = None;
            tab.code = None;
            tab.error = Some(message.to_owned());
            tab.content_hash = content_hash(&body);
            tab.loading = false;
            return true;
        }
        let hash = content_hash(&text);
        let (document, code, chunked) = content_for_owned(kind, text);
        tab.kind = kind;
        tab.document = document;
        tab.chunked = chunked;
        tab.code = code;
        tab.content_hash = hash;
        tab.error = None;
        tab.loading = false;
        true
    }

    /// Fail a background load and turn the tab into an error tab in place.
    ///
    /// Returns `false` when the tab was closed before the worker returned.
    pub fn fail_loading(&mut self, id: TabId, message: impl Into<String>) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        if !tab.loading {
            return false;
        }
        let message = message.into();
        let body = error_document(tab.path.as_deref(), &message);
        tab.kind = TabKind::Error;
        tab.document = Document::parse(&body);
        tab.chunked = None;
        tab.code = None;
        tab.error = Some(message);
        tab.content_hash = content_hash(&body);
        tab.loading = false;
        true
    }

    /// Reset an existing tab to the loading placeholder.
    ///
    /// Used when a previously failed file is reopened: the tab id, position and
    /// scroll offset survive while the file is re-read in the background.
    pub fn begin_loading(&mut self, id: TabId) -> bool {
        let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) else {
            return false;
        };
        tab.kind = TabKind::Markdown;
        tab.document = Document::parse(LOADING_PLACEHOLDER);
        tab.chunked = None;
        tab.code = None;
        tab.error = None;
        tab.content_hash = content_hash(LOADING_PLACEHOLDER);
        tab.loading = true;
        true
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

    /// Close every tab except `active`, which becomes the active tab.
    ///
    /// Returns the number of tabs that were closed. An unknown `active` id
    /// closes nothing (the set is left untouched).
    pub fn close_others(&mut self, active: TabId) -> usize {
        if self.tab(active).is_none() {
            return 0;
        }
        let before = self.tabs.len();
        self.tabs.retain(|tab| tab.id == active);
        self.active = Some(active);
        if let Some(tab) = self.tab_mut(active) {
            tab.updated = false;
        }
        before - self.tabs.len()
    }

    /// Close every tab (used by "すべてのタブを閉じる").
    ///
    /// The window is not closed by this call; the caller decides what to show
    /// afterwards. Returns the number of tabs that were closed.
    pub fn close_all(&mut self) -> usize {
        let count = self.tabs.len();
        self.tabs.clear();
        self.active = None;
        count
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
        let kind = bounded_kind(classify(tab.path.as_deref(), text), text);
        let (mut document, code, chunked) = content_for(kind, text);
        if kind == TabKind::Error {
            let message = "バイナリファイルのため表示できません（NUL バイトを検出）";
            document = Document::parse(&error_document(tab.path.as_deref(), message));
            tab.error = Some(message.to_owned());
        } else {
            tab.error = None;
        }
        tab.kind = kind;
        tab.document = document;
        tab.chunked = chunked;
        tab.code = code;
        tab.content_hash = hash;
        tab.updated = active != Some(id);
        // A pending background load (started before this reload) carries older
        // content; clearing `loading` makes its `finish_loading` a harmless
        // no-op instead of overwriting the fresher text.
        tab.loading = false;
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

/// Build the document / chunked source / code source triple for a tab.
fn content_for(
    kind: TabKind,
    text: &str,
) -> (
    Document,
    Option<Arc<LineSource>>,
    Option<Arc<ChunkedMarkdown>>,
) {
    match kind {
        TabKind::Markdown if text.len() > FULL_PARSE_BYTES => (
            Document::default(),
            None,
            Some(Arc::new(ChunkedMarkdown::build(Arc::from(text)))),
        ),
        TabKind::Markdown => (Document::parse(text), None, None),
        TabKind::Code => (
            Document::default(),
            Some(Arc::new(LineSource::from_text(text))),
            None,
        ),
        // Error and image tabs keep no parsed content.
        TabKind::Error | TabKind::Image => (Document::default(), None, None),
    }
}

/// Owned-text variant of [`content_for`] that never copies for the code viewer
/// or for a chunked Markdown source.
fn content_for_owned(
    kind: TabKind,
    text: String,
) -> (
    Document,
    Option<Arc<LineSource>>,
    Option<Arc<ChunkedMarkdown>>,
) {
    match kind {
        TabKind::Markdown if text.len() > FULL_PARSE_BYTES => (
            Document::default(),
            None,
            Some(Arc::new(ChunkedMarkdown::build(Arc::from(text)))),
        ),
        TabKind::Markdown => (Document::parse(&text), None, None),
        TabKind::Code => (
            Document::default(),
            Some(Arc::new(LineSource::from_owned_string(text))),
            None,
        ),
        TabKind::Error | TabKind::Image => (Document::default(), None, None),
    }
}

/// Title shown for a tab without a file.
pub const UNTITLED: &str = "Untitled";

/// Placeholder body shown while a large file is read in the background.
pub const LOADING_PLACEHOLDER: &str = "読み込み中…";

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

    // --- Phase 3a: code tabs -------------------------------------------

    #[test]
    fn classify_chooses_markdown_code_and_error_modes() {
        assert_eq!(
            classify(Some(Path::new("docs/README.md")), "# hi"),
            TabKind::Markdown
        );
        assert_eq!(
            classify(Some(Path::new("src/main.rs")), "fn main() {}"),
            TabKind::Code
        );
        assert_eq!(
            classify(Some(Path::new("logs/app.log")), "line\n"),
            TabKind::Code
        );
        assert_eq!(
            classify(Some(Path::new("data.bin")), "a\0b"),
            TabKind::Error
        );
        // Unknown extensions that decoded as text open in the code viewer
        // (Phase 6e-1; previously an error tab).
        assert_eq!(
            classify(Some(Path::new("weird.unknown-ext")), "plain text"),
            TabKind::Code
        );
        assert_eq!(
            classify(Some(Path::new("data.dat")), "key=value\n"),
            TabKind::Code
        );
        assert_eq!(
            classify(Some(Path::new("no-extension")), "#!/bin/sh\necho hi\n"),
            TabKind::Code
        );
        assert_eq!(classify(None, "untitled"), TabKind::Markdown);
        assert_eq!(
            classify(Some(Path::new("project/Makefile")), "all:\n"),
            TabKind::Code
        );
        // Supported standalone images classify as image tabs regardless of
        // whether they were handed binary text.
        for path in [
            "photo.png",
            "PIC.JPG",
            "anim.gif",
            "pic.webp",
            "logo.svg",
            "scan.bmp",
            "icon.ico",
            "pointer.cur",
            "scan.tiff",
            "photo.avif",
            "photo.heic",
            "photo.heif",
            "tex.tga",
            "fast.qoi",
            "bitmap.pnm",
            "wide.exr",
            "sky.hdr",
            "tex.dds",
        ] {
            assert_eq!(
                classify(Some(Path::new(path)), ""),
                TabKind::Image,
                "{path}"
            );
        }
    }

    #[test]
    fn opening_a_code_file_stores_lines_instead_of_a_document() {
        let mut set = TabSet::new();
        let id = set.open_text(Some(PathBuf::from("src/lib.rs")), "fn main() {}\n");
        let tab = set.tab(id).unwrap();
        assert_eq!(tab.kind, TabKind::Code);
        assert!(tab.is_code());
        assert!(tab.document.blocks.is_empty());
        let code = tab.code.as_ref().expect("code source");
        assert_eq!(code.text(), "fn main() {}\n");
        assert_eq!(code.line(0), Some("fn main() {}"));
        assert!(
            !tab.wrap,
            "new code tabs inherit wrap_lines (default false: horizontal scroll)"
        );

        let mut wrapped = TabSet::new();
        wrapped.set_wrap_default(true);
        assert!(wrapped.wrap_default());
        let id = wrapped.open_text(Some(PathBuf::from("src/lib.rs")), "fn main() {}\n");
        assert!(wrapped.tab(id).unwrap().wrap, "settings.wrap_lines = true");
    }

    #[test]
    fn open_image_stores_only_the_path_and_never_reads_bytes() {
        let temp = std::env::temp_dir().join(format!(
            "qmdv-tabs-image-{}-{}.png",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        // Raw bytes that are not valid UTF-8 and contain NULs: reading them
        // as text would have produced an error tab.
        std::fs::write(&temp, b"\x89PNG\r\n\x1a\n\0\0\0\xff\xfe").expect("write png fixture");

        let mut set = TabSet::new();
        let id = set.open_path(&temp);
        let tab = set.tab(id).unwrap();
        assert_eq!(tab.kind, TabKind::Image);
        assert!(tab.is_image());
        assert!(tab.error.is_none());
        assert!(tab.code.is_none());
        assert!(tab.chunked.is_none());
        assert!(tab.document.blocks.is_empty());
        assert_eq!(tab.title, temp.file_name().unwrap().to_string_lossy());
        assert_eq!(tab.path.as_deref(), Some(temp.as_path()));
        assert!(!tab.wants_highlighting());

        let direct = set.open_image(Path::new("art/logo.SVG"));
        let tab = set.tab(direct).unwrap();
        assert_eq!(tab.kind, TabKind::Image);
        assert_eq!(tab.title, "logo.SVG");
        let _ = std::fs::remove_file(&temp);
    }

    #[test]
    fn binary_file_opens_as_an_error_tab() {
        let mut set = TabSet::new();
        let id = set.open_text(Some(PathBuf::from("image.rs")), "PNG\0data");
        let tab = set.tab(id).unwrap();
        assert_eq!(tab.kind, TabKind::Error);
        assert!(tab.error.is_some());
        assert!(tab.code.is_none());
        assert!(!tab.document.blocks.is_empty());
    }

    #[test]
    fn reloading_a_code_tab_replaces_its_line_source() {
        let mut set = TabSet::new();
        let id = set.open_text(Some(PathBuf::from("a.rs")), "one\n");
        assert!(set.reload(id, "one\ntwo\n"));
        let tab = set.tab(id).unwrap();
        assert_eq!(tab.kind, TabKind::Code);
        assert_eq!(tab.code.as_ref().unwrap().line_count(), 2);
        assert_eq!(tab.code.as_ref().unwrap().line(1), Some("two"));
        // Same content is a no-op.
        assert!(!set.reload(id, "one\ntwo\n"));
    }

    #[test]
    fn wrap_toggle_is_per_tab() {
        let mut set = TabSet::new();
        let a = set.open_text(Some(PathBuf::from("a.rs")), "fn a() {}\n");
        let b = set.open_text(Some(PathBuf::from("b.rs")), "fn b() {}\n");
        assert!(!set.tab(a).unwrap().wrap);
        set.tab_mut(a).unwrap().wrap = true;
        assert!(set.tab(a).unwrap().wrap);
        assert!(!set.tab(b).unwrap().wrap);
    }

    #[test]
    fn viewable_paths_match_the_displayable_tab_kinds() {
        assert!(is_viewable_path(Path::new("README.md")));
        assert!(is_viewable_path(Path::new("docs/guide.MARKDOWN")));
        assert!(is_viewable_path(Path::new("src/main.rs")));
        assert!(is_viewable_path(Path::new("Cargo.lock")));
        assert!(is_viewable_path(Path::new("notes.txt")));
        assert!(is_viewable_path(Path::new("project/Makefile")));
        // Unknown / missing extensions are viewable (generic colouring).
        assert!(is_viewable_path(Path::new("conf/app.weird")));
        assert!(is_viewable_path(Path::new("data.dat")));
        assert!(is_viewable_path(Path::new("LICENSE")));
        assert!(is_viewable_path(Path::new("no-extension")));
        // Known binary extensions stay hidden from the tree.
        assert!(!is_viewable_path(Path::new("photo.psd")));
        assert!(!is_viewable_path(Path::new("archive.zip")));
        assert!(!is_viewable_path(Path::new("bin/tool.EXE")));
        assert!(!is_viewable_path(Path::new("lib/libqmdv.so")));
        // Supported standalone images are viewable (including the expanded
        // Pure-Rust and WebView fallback formats).
        for path in [
            "photo.png",
            "PIC.JPG",
            "pic.jpeg",
            "pic.jfif",
            "pic.webp",
            "anim.gif",
            "anim.apng",
            "logo.svg",
            "photo.bmp",
            "icon.ico",
            "pointer.cur",
            "scan.tif",
            "scan.tiff",
            "photo.avif",
            "photo.heic",
            "photo.heif",
            "tex.tga",
            "fast.qoi",
            "bitmap.pnm",
            "bitmap.ppm",
            "bitmap.pgm",
            "bitmap.pbm",
            "sky.hdr",
            "wide.exr",
            "tex.dds",
        ] {
            assert!(is_viewable_path(Path::new(path)), "{path}");
        }
    }

    // --- Phase 6b: context-menu bulk close -----------------------------

    #[test]
    fn close_others_keeps_only_the_target_and_activates_it() {
        let mut set = TabSet::new();
        let a = set.open_text(Some(PathBuf::from("a.md")), "a");
        let b = set.open_text(Some(PathBuf::from("b.md")), "b");
        let c = set.open_text(Some(PathBuf::from("c.md")), "c");
        assert_eq!(set.active_id(), Some(c));
        set.tab_mut(c).unwrap().updated = true;

        let closed = set.close_others(b);
        assert_eq!(closed, 2);
        assert_eq!(set.len(), 1);
        assert_eq!(set.ids(), vec![b]);
        assert_eq!(set.active_id(), Some(b));
        // The surviving tab is activated, so its update marker is cleared.
        assert!(!set.tab(b).unwrap().updated);
        assert!(set.tab(a).is_none() && set.tab(c).is_none());
        // Closing the only remaining tab still behaves like `close`.
        assert_eq!(set.close_others(b), 0);
    }

    #[test]
    fn close_others_with_an_unknown_id_changes_nothing() {
        let mut set = TabSet::new();
        let a = set.open_text(Some(PathBuf::from("a.md")), "a");
        let b = set.open_text(Some(PathBuf::from("b.md")), "b");
        assert_eq!(set.close_others(9999), 0);
        assert_eq!(set.len(), 2);
        assert_eq!(set.ids(), vec![a, b]);
        assert_eq!(set.active_id(), Some(b));
    }

    #[test]
    fn close_all_empties_the_set_and_allows_new_tabs() {
        let mut set = TabSet::new();
        let a = set.open_text(Some(PathBuf::from("a.md")), "a");
        let b = set.open_text(Some(PathBuf::from("b.md")), "b");
        assert_eq!(set.close_all(), 2);
        assert!(set.is_empty());
        assert_eq!(set.active_id(), None);
        assert!(set.active().is_none());
        // Reopening a tab allocates a fresh id that does not collide.
        let c = set.open_text(Some(PathBuf::from("c.md")), "c");
        assert_ne!(c, a);
        assert_ne!(c, b);
        assert_eq!(set.active_id(), Some(c));
        assert_eq!(set.close_all(), 1);
        assert!(set.is_empty());
        assert_eq!(set.close_all(), 0);
    }

    // --- P2-1: background loading tabs ---------------------------------

    #[test]
    fn open_loading_shows_placeholder_until_finished() {
        let mut set = TabSet::new();
        let id = set.open_loading(PathBuf::from("docs/huge.md"));
        assert_eq!(set.active_id(), Some(id));
        let tab = set.tab(id).unwrap();
        assert!(tab.loading);
        assert_eq!(tab.title, "huge.md");
        assert_eq!(tab.kind, TabKind::Markdown);
        assert!(tab.error.is_none());
        assert_eq!(tab.path.as_deref(), Some(Path::new("docs/huge.md")));
        assert!(!tab.document.blocks.is_empty(), "placeholder is visible");
        assert!(tab.code.is_none());

        assert!(set.finish_loading(id, "# loaded\n\nbody\n".to_owned()));
        let tab = set.tab(id).unwrap();
        assert!(!tab.loading);
        assert_eq!(tab.kind, TabKind::Markdown);
        assert!(!tab.document.blocks.is_empty());
        assert_eq!(set.active_id(), Some(id), "finishing keeps the tab active");
        // Finishing twice is a no-op (a duplicate job must not overwrite it).
        assert!(!set.finish_loading(id, "other".to_owned()));
    }

    #[test]
    fn finish_loading_classifies_code_files_and_binary_data() {
        let mut set = TabSet::new();
        let code = set.open_loading(PathBuf::from("src/main.rs"));
        assert!(set.finish_loading(code, "fn main() {}\n".to_owned()));
        let tab = set.tab(code).unwrap();
        assert!(!tab.loading);
        assert_eq!(tab.kind, TabKind::Code);
        assert!(tab.document.blocks.is_empty());
        assert_eq!(tab.code.as_ref().unwrap().text(), "fn main() {}\n");

        let binary = set.open_loading(PathBuf::from("image.rs"));
        assert!(set.finish_loading(binary, "PNG\0data".to_owned()));
        let tab = set.tab(binary).unwrap();
        assert!(!tab.loading);
        assert_eq!(tab.kind, TabKind::Error);
        assert!(tab.error.is_some());
        assert!(tab.code.is_none());
        assert!(!tab.document.blocks.is_empty());
    }

    #[test]
    fn finish_loading_after_close_returns_false() {
        let mut set = TabSet::new();
        let id = set.open_loading(PathBuf::from("gone.md"));
        assert!(set.close(id).closed);
        assert!(!set.finish_loading(id, "# late\n".to_owned()));
        assert!(!set.fail_loading(id, "late error"));
        assert!(!set.begin_loading(id));
        assert!(set.is_empty());
    }

    #[test]
    fn fail_loading_turns_the_tab_into_an_error_tab_in_place() {
        let mut set = TabSet::new();
        let id = set.open_loading(PathBuf::from("missing.md"));
        assert!(set.fail_loading(id, "not found"));
        let tab = set.tab(id).unwrap();
        assert!(!tab.loading);
        assert_eq!(tab.kind, TabKind::Error);
        assert_eq!(tab.error.as_deref(), Some("not found"));
        assert_eq!(tab.title, "missing.md");
        assert_eq!(set.active_id(), Some(id));
    }

    #[test]
    fn begin_loading_resets_an_errored_tab() {
        let mut set = TabSet::new();
        let id = set.open_error(Some(PathBuf::from("a.md")), "boom");
        assert!(set.tab(id).unwrap().error.is_some());
        assert!(set.begin_loading(id));
        let tab = set.tab(id).unwrap();
        assert!(tab.loading);
        assert!(tab.error.is_none());
        assert_eq!(tab.kind, TabKind::Markdown);
        assert!(set.finish_loading(id, "# recovered\n".to_owned()));
        assert!(!set.tab(id).unwrap().loading);
        assert!(!set.tab(id).unwrap().document.blocks.is_empty());
    }

    // --- P2-2: chunked Markdown ----------------------------------------

    #[test]
    fn large_markdown_opens_as_a_chunked_markdown_tab() {
        let mut source = String::new();
        for index in 0..20_000 {
            source.push_str(&format!("# heading {index}\n\nparagraph {index}\n\n"));
        }
        assert!(source.len() > crate::chunks::FULL_PARSE_BYTES);
        let mut set = TabSet::new();
        let id = set.open_owned_text(Some(PathBuf::from("huge.md")), source);
        let tab = set.tab(id).unwrap();
        assert_eq!(tab.kind, TabKind::Markdown);
        assert!(tab.is_chunked());
        assert!(tab.document.blocks.is_empty());
        assert!(tab.chunked.is_some());
        assert!(tab.code.is_none());
        let chunked = tab.chunked.as_ref().unwrap();
        assert!(!chunked.sections().is_empty());
        assert!(!chunked.headings().is_empty());
        assert!(!tab.wants_highlighting());
    }

    #[test]
    fn full_parse_threshold_keeps_small_documents_unchunked() {
        let mut source = String::new();
        while source.len() <= crate::chunks::FULL_PARSE_BYTES {
            source.push_str("small paragraph with a few words\n\n");
        }
        let chunked = ChunkedMarkdown::build(Arc::from(source.clone()));
        assert!(chunked.sections().len() > 1, "split still works");

        // Exactly at (not above) the threshold stays on the full AST path.
        let boundary = "a".repeat(crate::chunks::FULL_PARSE_BYTES);
        let mut set = TabSet::new();
        let id = set.open_owned_text(Some(PathBuf::from("boundary.md")), boundary);
        let tab = set.tab(id).unwrap();
        assert!(!tab.is_chunked());
        assert!(tab.chunked.is_none());
        assert!(!tab.document.blocks.is_empty());
    }

    #[test]
    fn two_and_eight_megabyte_markdown_open_as_chunked_markdown_tabs() {
        for target in [2 * 1024 * 1024usize, 8 * 1024 * 1024usize] {
            let mut source = String::with_capacity(target + 128);
            let mut index = 0usize;
            while source.len() < target {
                source.push_str(&format!(
                    "# heading {index}\n\nparagraph {index} with several words\n\n"
                ));
                index += 1;
            }
            let mut set = TabSet::new();
            let id = set.open_owned_text(Some(PathBuf::from("huge.md")), source);
            let tab = set.tab(id).unwrap();
            assert_eq!(tab.kind, TabKind::Markdown);
            assert!(tab.is_chunked(), "{target} bytes must use the chunked path");
            let chunked = tab.chunked.as_ref().unwrap();
            assert!(chunked.len() >= target, "fixture too small");
            assert!(chunked.sections().len() > 1);
            assert!(chunked.headings().len() > 1);
            assert!(tab.code.is_none());
        }
    }

    #[test]
    fn markdown_above_the_absolute_cap_falls_back_to_code() {
        assert_eq!(
            bounded_kind(TabKind::Markdown, &"a".repeat(MAX_MARKDOWN_BYTES + 1)),
            TabKind::Code
        );
        assert_eq!(
            bounded_kind(TabKind::Markdown, &"a".repeat(MAX_MARKDOWN_BYTES)),
            TabKind::Markdown
        );
    }
}
