//! Lazy directory tree state for the sidebar.
//!
//! Only directories that have been expanded are scanned with `read_dir`;
//! unexpanded subtrees cost nothing. The state is window-independent and fully
//! headlessly testable, while drawing lives in `qmdv-render::sidebar`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::tabs::is_viewable_path;

/// One visible row of the flattened tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    pub path: PathBuf,
    pub name: String,
    /// Nesting depth of the visible row (0 = the root row itself, 1 = its
    /// direct children).
    pub depth: usize,
    pub is_dir: bool,
    /// Whether this directory is currently expanded (always false for files).
    pub expanded: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct DirEntryData {
    name: String,
    path: PathBuf,
    is_dir: bool,
}

/// Expanded/selected state and lazily-loaded children of one sidebar tree.
#[derive(Debug)]
pub struct TreeState {
    root: PathBuf,
    children: HashMap<PathBuf, Vec<DirEntryData>>,
    expanded: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    rows: Vec<TreeRow>,
    show_hidden: bool,
}

impl Default for TreeState {
    fn default() -> Self {
        Self {
            root: PathBuf::new(),
            children: HashMap::new(),
            expanded: HashSet::new(),
            selected: None,
            rows: Vec::new(),
            show_hidden: true,
        }
    }
}

impl TreeState {
    /// Create a tree rooted at `root` (normally the parent directory of the
    /// open file). The root itself is expanded and its children are listed.
    /// Hidden files are shown by default.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self::new_with_options(root, true)
    }

    /// Create a tree with an explicit hidden-file policy.
    ///
    /// When `show_hidden` is `true`, dotfiles and dot-directories (except heavy
    /// build/cache directories such as `.git` and `.gradle`) are listed.
    pub fn new_with_options(root: impl Into<PathBuf>, show_hidden: bool) -> Self {
        let mut state = Self {
            show_hidden,
            ..Self::default()
        };
        state.set_root(root.into());
        state
    }

    /// Whether dotfiles and dot-directories are currently listed.
    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    /// Change the hidden-file policy and refresh every already-loaded
    /// directory in place, keeping expansion state.
    ///
    /// Returns `true` when the policy actually changed.
    pub fn set_show_hidden(&mut self, show_hidden: bool) -> bool {
        if self.show_hidden == show_hidden {
            return false;
        }
        self.show_hidden = show_hidden;
        let loaded: Vec<PathBuf> = self.children.keys().cloned().collect();
        self.children.clear();
        for dir in loaded {
            self.load_dir(&dir);
        }
        self.rebuild();
        true
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn rows(&self) -> &[TreeRow] {
        &self.rows
    }

    pub fn selected(&self) -> Option<&Path> {
        self.selected.as_deref()
    }

    /// Whether a directory's children have already been read from disk.
    pub fn is_loaded(&self, path: &Path) -> bool {
        self.children.contains_key(path)
    }

    /// Replace the root, dropping all expansion state.
    ///
    /// An empty path is treated as the current directory so the tree always
    /// has an explicit, scannable root (an empty root would silently produce
    /// no rows and break `focus_path`).
    pub fn set_root(&mut self, root: PathBuf) {
        let root = if root.as_os_str().is_empty() {
            std::env::current_dir().unwrap_or_default()
        } else if root.is_dir() {
            root
        } else {
            root.parent().map(Path::to_path_buf).unwrap_or(root)
        };
        self.root = root.clone();
        self.children.clear();
        self.expanded.clear();
        self.selected = None;
        self.expanded.insert(root.clone());
        self.load_dir(&root);
        self.rebuild();
    }

    /// Toggle a directory's expanded state, scanning it on first expansion.
    /// Returns the new expanded state (`false` for non-directories).
    pub fn toggle(&mut self, path: &Path) -> bool {
        if !path.is_dir() {
            return false;
        }
        if self.expanded.contains(path) {
            self.expanded.remove(path);
        } else {
            self.load_dir(path);
            self.expanded.insert(path.to_path_buf());
        }
        self.rebuild();
        self.expanded.contains(path)
    }

    /// Expand `path` (and scan it on first use).
    pub fn expand(&mut self, path: &Path) {
        if !path.is_dir() {
            return;
        }
        self.load_dir(path);
        self.expanded.insert(path.to_path_buf());
        self.rebuild();
    }

    pub fn collapse(&mut self, path: &Path) {
        self.expanded.remove(path);
        self.rebuild();
    }

    /// Mark `path` as the selected row (no filesystem access).
    pub fn select(&mut self, path: Option<PathBuf>) {
        self.selected = path;
    }

    /// Select `path`, switching the root when it lies outside the current tree
    /// and expanding all ancestor directories so the row becomes visible.
    pub fn focus_path(&mut self, path: &Path) {
        let path = path.to_path_buf();
        let parent = if path.is_dir() {
            path.clone()
        } else {
            match path.parent() {
                Some(parent) => parent.to_path_buf(),
                None => {
                    self.selected = Some(path);
                    return;
                }
            }
        };
        if self.root.as_os_str().is_empty() || !path_starts_with(&parent, &self.root) {
            self.set_root(parent.clone());
        } else {
            // Expand the chain root -> parent so `path` is revealed.
            let root = self.root.clone();
            self.load_dir(&root);
            self.expanded.insert(root.clone());
            match parent.strip_prefix(&root) {
                Ok(relative) => {
                    let mut current = root;
                    for component in relative.components() {
                        current.push(component);
                        self.load_dir(&current);
                        self.expanded.insert(current.clone());
                    }
                }
                // Mixed separators / case should not leave the row hidden.
                Err(_) => self.set_root(parent.clone()),
            }
        }
        self.selected = Some(path);
        self.rebuild();
    }

    /// Re-scan `dir` if its children were already loaded.
    ///
    /// Returns `true` when the tree was refreshed. Used by automatic reload:
    /// when an open file changes (or is created/removed), its parent directory
    /// is re-read so newly created sibling files appear in the sidebar.
    pub fn refresh_dir(&mut self, dir: &Path) -> bool {
        if self.children.remove(dir).is_none() {
            return false;
        }
        self.load_dir(dir);
        self.rebuild();
        true
    }

    /// Row index at list-local `y` (already including tree scroll), or `None`
    /// when the point is past the last row.
    pub fn row_index_at(&self, y: f32, row_height: f32) -> Option<usize> {
        // NaN / infinity would poison the float-to-int cast below.
        if !y.is_finite() || !row_height.is_finite() || y < 0.0 || row_height <= 0.0 {
            return None;
        }
        let index = (y / row_height).floor() as usize;
        (index < self.rows.len()).then_some(index)
    }

    /// Total pixel height of all visible rows at `row_height`.
    pub fn content_height(&self, row_height: f32) -> f32 {
        if !row_height.is_finite() || row_height <= 0.0 {
            return 0.0;
        }
        self.rows.len() as f32 * row_height
    }

    fn load_dir(&mut self, dir: &Path) {
        if self.children.contains_key(dir) {
            return;
        }
        self.children
            .insert(dir.to_path_buf(), read_dir_sorted(dir, self.show_hidden));
    }

    fn rebuild(&mut self) {
        let mut rows = Vec::new();
        let root = self.root.clone();
        if !root.as_os_str().is_empty() {
            let name = root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| root.display().to_string());
            build_rows(&root, &name, 0, &self.children, &self.expanded, &mut rows);
        }
        self.rows = rows;
    }
}

fn build_rows(
    dir: &Path,
    name: &str,
    depth: usize,
    children: &HashMap<PathBuf, Vec<DirEntryData>>,
    expanded: &HashSet<PathBuf>,
    out: &mut Vec<TreeRow>,
) {
    let is_expanded = expanded.contains(dir);
    out.push(TreeRow {
        path: dir.to_path_buf(),
        name: name.to_owned(),
        depth,
        is_dir: true,
        expanded: is_expanded,
    });
    if !is_expanded {
        return;
    }
    if let Some(entries) = children.get(dir) {
        for entry in entries {
            if entry.is_dir {
                build_rows(&entry.path, &entry.name, depth + 1, children, expanded, out);
            } else {
                out.push(TreeRow {
                    path: entry.path.clone(),
                    name: entry.name.clone(),
                    depth: depth + 1,
                    is_dir: false,
                    expanded: false,
                });
            }
        }
    }
}

fn read_dir_sorted(dir: &Path, show_hidden: bool) -> Vec<DirEntryData> {
    let mut entries = Vec::new();
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return entries;
    };
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Hidden entries (`.env`, `.gitignore`, …) are skipped in the default
        // mode before any metadata syscall; `show_hidden` lists them except for
        // the heavy build/cache directories rejected below.
        if !show_hidden && name.starts_with('.') {
            continue;
        }
        let path = entry.path();
        let is_dir = match entry.file_type() {
            // `read_dir` reports symlinks as files; follow the link to decide
            // whether it points at a directory so it can be expanded.
            Ok(kind) if kind.is_symlink() => std::fs::metadata(&path)
                .map(|meta| meta.is_dir())
                .unwrap_or(false),
            Ok(kind) => kind.is_dir(),
            Err(_) => path.is_dir(),
        };
        // Build/dependency directory names only hide *directories*: a regular
        // text file called `target` or `node_modules` is still viewable.
        if is_dir && is_ignored_dir_name(&name) {
            continue;
        }
        // Files with a known binary extension (other than the supported
        // standalone image formats) are hidden from the tree; everything else
        // is offered because the code viewer accepts any NUL-free text.
        if !is_dir && !is_viewable_path(&path) {
            continue;
        }
        if !push_dir_entry(&mut entries, DirEntryData { name, path, is_dir }) {
            // A pathological directory (tens of thousands of entries) must not
            // block the UI; the tail is dropped.
            break;
        }
    }
    // Directories first, then case-insensitive name order. Compute the sort
    // keys once instead of lowercasing both names on every comparison.
    entries.sort_by_cached_key(|entry| (!entry.is_dir, entry.name.to_lowercase()));
    entries
}

/// Maximum number of entries read from one directory.
///
/// The sidebar is a browsing aid, not a file manager: reading a directory with
/// hundreds of thousands of entries (e.g. a package cache) would freeze the UI
/// before the first frame. 4,000 rows are far more than a sidebar can show.
pub const MAX_DIR_ENTRIES: usize = 4_000;

/// Append `entry` unless the per-directory limit is reached.
///
/// Returns `false` when the limit was hit so the caller can stop reading.
fn push_dir_entry(entries: &mut Vec<DirEntryData>, entry: DirEntryData) -> bool {
    if entries.len() >= MAX_DIR_ENTRIES {
        return false;
    }
    entries.push(entry);
    true
}

/// Heavy build/dependency/cache directory names that are always hidden from
/// the sidebar (case-insensitive), even when hidden files are shown.
///
/// Dot-directories such as `.github`, `.vscode`, `.idea` and `.config` *are*
/// listed when `show_hidden` is enabled; only the huge, noisy caches are
/// skipped so repositories stay fast to browse.
const IGNORED_DIR_NAMES: &[&str] = &["node_modules", "target", "__pycache__", ".git", ".gradle"];

/// Whether a *directory* name is a build/dependency cache that is hidden.
///
/// This never applies to files: only [`read_dir_sorted`]'s directory branch
/// calls it, so a text file named `target` or `node_modules` stays visible.
fn is_ignored_dir_name(name: &str) -> bool {
    IGNORED_DIR_NAMES.contains(&name.to_ascii_lowercase().as_str())
}

/// Filesystem-independent identity key for a path.
///
/// On Windows this strips the `\\?\` / `\\?\UNC\` verbatim prefixes, unifies
/// separators to `\` and lowercases ASCII, mirroring the key used by the app
/// for watcher events. On other platforms the path string is used as-is.
#[cfg(windows)]
pub fn path_key(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let rest = raw
        .strip_prefix(r"\\?\UNC\")
        .map(|rest| format!(r"\\{rest}"))
        .or_else(|| raw.strip_prefix(r"\\?\").map(str::to_owned))
        .unwrap_or_else(|| raw.into_owned());
    let mut key = String::with_capacity(rest.len());
    for ch in rest.chars() {
        key.push(if ch == '/' { '\\' } else { ch });
    }
    key.make_ascii_lowercase();
    key
}

#[cfg(not(windows))]
pub fn path_key(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// Compare two paths for identity without touching the filesystem.
pub fn paths_equal(a: &Path, b: &Path) -> bool {
    path_key(a) == path_key(b)
}

/// Whether `path` is `ancestor` or lies below it, using [`path_key`].
pub fn path_starts_with(path: &Path, ancestor: &Path) -> bool {
    let path = path_key(path);
    let ancestor = path_key(ancestor);
    if path == ancestor {
        return true;
    }
    let mut prefix = ancestor;
    if !prefix.ends_with(std::path::MAIN_SEPARATOR) {
        prefix.push(std::path::MAIN_SEPARATOR);
    }
    path.starts_with(&prefix)
}

/// File extensions treated as Markdown (icon `📝`).
pub fn is_markdown(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("md" | "markdown" | "mdown" | "mkd" | "mdx")
    )
}

/// File extensions treated as source code (icon `📄`).
pub fn is_code(path: &Path) -> bool {
    matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some(
            "rs" | "toml"
                | "lock"
                | "js"
                | "mjs"
                | "cjs"
                | "ts"
                | "tsx"
                | "jsx"
                | "py"
                | "rb"
                | "go"
                | "c"
                | "h"
                | "cc"
                | "cpp"
                | "hpp"
                | "cs"
                | "java"
                | "kt"
                | "swift"
                | "php"
                | "sh"
                | "bash"
                | "zsh"
                | "ps1"
                | "bat"
                | "html"
                | "htm"
                | "css"
                | "scss"
                | "json"
                | "yaml"
                | "yml"
                | "xml"
                | "sql"
                | "lua"
                | "vim"
                | "zig"
                | "dart"
        )
    )
}

/// Image file extensions that open in the standalone image viewer
/// (case-insensitive).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ImageFormat {
    Png,
    Jpeg,
    Webp,
    Gif,
    Svg,
    Bmp,
    Ico,
    Cur,
    Tiff,
    Avif,
    Heic,
    Heif,
    Tga,
    Qoi,
    Pnm,
    Hdr,
    Exr,
    Dds,
}

/// Whether `path` has an image extension supported by the standalone viewer.
pub fn is_image_extension(path: &Path) -> bool {
    image_format(path).is_some()
}

/// Image format for `path`, if its extension is one of the supported ones.
pub fn image_format(path: &Path) -> Option<ImageFormat> {
    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" | "apng" => Some(ImageFormat::Png),
        "jpg" | "jpeg" | "jfif" => Some(ImageFormat::Jpeg),
        "webp" => Some(ImageFormat::Webp),
        "gif" => Some(ImageFormat::Gif),
        "svg" => Some(ImageFormat::Svg),
        "bmp" => Some(ImageFormat::Bmp),
        "ico" => Some(ImageFormat::Ico),
        "cur" => Some(ImageFormat::Cur),
        "tif" | "tiff" => Some(ImageFormat::Tiff),
        "avif" => Some(ImageFormat::Avif),
        "heic" => Some(ImageFormat::Heic),
        "heif" => Some(ImageFormat::Heif),
        "tga" => Some(ImageFormat::Tga),
        "qoi" => Some(ImageFormat::Qoi),
        "pnm" | "ppm" | "pgm" | "pbm" => Some(ImageFormat::Pnm),
        "hdr" => Some(ImageFormat::Hdr),
        "exr" => Some(ImageFormat::Exr),
        "dds" => Some(ImageFormat::Dds),
        _ => None,
    }
}

/// Extensions of files that the viewer never displays: unsupported images,
/// archives, executables/libraries, office documents, media containers and
/// databases.
///
/// Everything not listed here (including unknown and missing extensions) is
/// treated as possible text and offered in the sidebar; the content check
/// (`NUL` bytes) still rejects binaries when they are opened. `.dat` is
/// deliberately *not* blocked: plain-text `.dat` files are common and NUL
/// detection catches the binary ones. Supported standalone image formats are
/// viewable and therefore also omitted here.
const BINARY_EXTENSIONS: &[&str] = &[
    // Unsupported image formats
    "psd", // Executables / libraries / objects
    "exe", "dll", "sys", "msi", "msix", "class", "jar", "war", "pyc", "o", "obj", "lib", "so",
    "dylib", "a", "bin", "iso", "dmg", "pkg", // Archives / compression
    "zip", "7z", "rar", "tar", "gz", "bz2", "xz", "zst", // Documents
    "pdf", "doc", "docx", "xls", "xlsx", "ppt", "pptx", "odt", // Media
    "mp3", "wav", "flac", "ogg", "m4a", "mp4", "mkv", "avi", "mov", "wmv", "webm",
    // Fonts
    "ttf", "otf", "woff", "woff2", "eot", // Databases
    "db", "sqlite", "sqlite3",
];

/// Whether `path` has a known binary (non-displayable) extension.
pub fn is_binary_extension(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|extension| BINARY_EXTENSIONS.contains(&extension.to_ascii_lowercase().as_str()))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempTree {
        root: PathBuf,
    }

    fn temp_root(tag: &str) -> PathBuf {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let root =
            std::env::temp_dir().join(format!("qmdv-tree-{tag}-{}-{unique}", std::process::id()));
        std::fs::create_dir_all(&root).expect("create temp root");
        root
    }

    /// Owns a temporary directory and removes it on drop.
    struct TempDir {
        root: PathBuf,
    }

    impl TempDir {
        fn new(tag: &str) -> Self {
            Self {
                root: temp_root(tag),
            }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    impl TempTree {
        fn new(tag: &str) -> Self {
            let root = temp_root(tag);
            std::fs::create_dir_all(root.join("sub")).expect("create sub");
            std::fs::write(root.join("b.md"), "# b\n").expect("write b");
            std::fs::write(root.join("a.txt"), "a\n").expect("write a");
            std::fs::write(root.join("sub").join("c.md"), "# c\n").expect("write c");
            Self { root }
        }
    }

    impl Drop for TempTree {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.root);
        }
    }

    fn names(state: &TreeState) -> Vec<String> {
        state.rows().iter().map(|r| r.name.clone()).collect()
    }

    #[test]
    fn root_lists_directories_first_then_files() {
        let temp = TempTree::new("sort");
        let state = TreeState::new(&temp.root);
        let names = names(&state);
        assert_eq!(names[0], temp.root.file_name().unwrap().to_string_lossy());
        assert_eq!(names[1], "sub");
        assert_eq!(names[2], "a.txt");
        assert_eq!(names[3], "b.md");
        assert!(state.rows()[1].is_dir);
        assert!(!state.rows()[2].is_dir);
    }

    #[test]
    fn child_directories_are_only_scanned_when_expanded() {
        let temp = TempTree::new("lazy");
        let mut state = TreeState::new(&temp.root);
        let sub = temp.root.join("sub");
        assert!(!state.is_loaded(&sub));
        assert!(!names(&state).contains(&"c.md".to_owned()));

        assert!(state.toggle(&sub));
        assert!(state.is_loaded(&sub));
        assert!(names(&state).contains(&"c.md".to_owned()));

        assert!(!state.toggle(&sub));
        assert!(!names(&state).contains(&"c.md".to_owned()));
    }

    #[test]
    fn focus_path_expands_ancestors_and_selects_leaf() {
        let temp = TempTree::new("focus");
        let mut state = TreeState::new(&temp.root);
        let leaf = temp.root.join("sub").join("c.md");
        state.focus_path(&leaf);
        assert_eq!(state.selected(), Some(leaf.as_path()));
        let leaf_row = state
            .rows()
            .iter()
            .find(|row| row.path == leaf)
            .expect("leaf row visible");
        assert!(!leaf_row.is_dir);
        assert!(leaf_row.depth >= 2);
    }

    #[test]
    fn focusing_a_file_outside_the_root_replaces_the_root() {
        let first = TempTree::new("root-a");
        let second = TempTree::new("root-b");
        let mut state = TreeState::new(&first.root);
        let outside = second.root.join("b.md");
        state.focus_path(&outside);
        assert_eq!(state.root(), second.root.as_path());
        assert_eq!(state.selected(), Some(outside.as_path()));
    }

    #[test]
    fn row_hit_testing_accounts_for_scroll_and_height() {
        let temp = TempTree::new("hit");
        let state = TreeState::new(&temp.root);
        let row_height = 20.0;
        assert_eq!(state.row_index_at(0.0, row_height), Some(0));
        assert_eq!(state.row_index_at(25.0, row_height), Some(1));
        assert_eq!(state.row_index_at(-1.0, row_height), None);
        assert_eq!(state.row_index_at(10_000.0, row_height), None);
        assert_eq!(
            state.content_height(row_height),
            state.rows().len() as f32 * row_height
        );
    }

    #[test]
    fn focusing_from_an_empty_root_sets_an_explicit_root() {
        let temp = TempTree::new("empty-root");
        let mut state = TreeState::default();
        assert!(state.root().as_os_str().is_empty());
        let leaf = temp.root.join("sub").join("c.md");
        state.focus_path(&leaf);
        // With no root yet, the file's parent directory becomes the root.
        assert_eq!(state.root(), leaf.parent().unwrap());
        assert_eq!(state.selected(), Some(leaf.as_path()));
        assert!(state.rows().iter().any(|row| paths_equal(&row.path, &leaf)));
    }

    #[test]
    fn refresh_dir_rereads_loaded_children() {
        let temp = TempTree::new("refresh");
        let mut state = TreeState::new(&temp.root);
        assert!(!names(&state).contains(&"new.md".to_owned()));
        std::fs::write(temp.root.join("new.md"), "# new\n").expect("write new");
        assert!(state.refresh_dir(&temp.root));
        assert!(names(&state).contains(&"new.md".to_owned()));
        // Directories that were never loaded are left alone.
        assert!(!state.refresh_dir(&temp.root.join("sub")));
    }

    #[test]
    fn row_hit_testing_rejects_non_finite_input() {
        let temp = TempTree::new("nan");
        let state = TreeState::new(&temp.root);
        assert_eq!(state.row_index_at(f32::NAN, 20.0), None);
        assert_eq!(state.row_index_at(0.0, f32::NAN), None);
        assert_eq!(state.content_height(f32::NAN), 0.0);
    }

    #[cfg(unix)]
    #[test]
    fn symlinked_directories_are_reported_as_directories() {
        use std::os::unix::fs::symlink;
        let temp = TempTree::new("symlink");
        let link = temp.root.join("linked");
        symlink(temp.root.join("sub"), &link).expect("create symlink");
        let state = TreeState::new(&temp.root);
        let row = state
            .rows()
            .iter()
            .find(|row| row.name == "linked")
            .expect("symlink row");
        assert!(row.is_dir, "symlink to a directory must be expandable");
    }

    #[cfg(windows)]
    #[test]
    fn path_keys_unify_verbatim_prefixes_and_case() {
        assert_eq!(
            path_key(Path::new(r"\\?\C:\a\B.md")),
            path_key(Path::new(r"c:\A\b.md"))
        );
        assert!(path_starts_with(
            Path::new(r"\\?\C:\a\B.md"),
            Path::new(r"c:\A")
        ));
        assert!(paths_equal(
            Path::new(r"\\?\UNC\server\Share\File.md"),
            Path::new(r"\\server\share\file.md")
        ));
        assert!(!path_starts_with(
            Path::new(r"C:\ab\c.md"),
            Path::new(r"C:\a")
        ));
    }

    #[test]
    fn markdown_and_code_detection() {
        assert!(is_markdown(Path::new("a/b/README.MD")));
        assert!(!is_markdown(Path::new("a/b/main.rs")));
        assert!(is_code(Path::new("main.rs")));
        assert!(is_code(Path::new("style.CSS")));
        assert!(!is_code(Path::new("README.md")));
    }

    #[test]
    fn image_extensions_are_recognized_case_insensitively() {
        for path in [
            "a.png",
            "b.JPG",
            "c.jpeg",
            "c2.jfif",
            "d.WebP",
            "e.gif",
            "f.apng",
            "f.svg",
            "dir/photo.PNG",
            "g.bmp",
            "h.ico",
            "i.cur",
            "j.tif",
            "k.TIFF",
            "l.avif",
            "m.heic",
            "n.heif",
            "o.tga",
            "p.qoi",
            "q.pnm",
            "r.ppm",
            "s.pgm",
            "t.pbm",
            "u.hdr",
            "v.exr",
            "w.dds",
        ] {
            assert!(
                is_image_extension(Path::new(path)),
                "{path} should be an image"
            );
            assert!(
                is_viewable_path(Path::new(path)),
                "{path} should be viewable"
            );
            assert!(
                !is_binary_extension(Path::new(path)),
                "{path} must not be blocked as binary"
            );
        }
        for path in ["a.psd", "b.md", "c.txt", "noext", "d.svgz", "e.avifs"] {
            assert!(
                !is_image_extension(Path::new(path)),
                "{path} is not a supported image"
            );
        }
        assert!(is_binary_extension(Path::new("x.psd")));
        assert_eq!(image_format(Path::new("x.jpg")), Some(ImageFormat::Jpeg));
        assert_eq!(image_format(Path::new("x.apng")), Some(ImageFormat::Png));
        assert_eq!(image_format(Path::new("x.SVG")), Some(ImageFormat::Svg));
        assert_eq!(image_format(Path::new("x.avif")), Some(ImageFormat::Avif));
        assert_eq!(image_format(Path::new("x.heic")), Some(ImageFormat::Heic));
        assert_eq!(image_format(Path::new("x.cur")), Some(ImageFormat::Cur));
        assert_eq!(image_format(Path::new("x.txt")), None);
    }

    #[test]
    fn tree_hides_unviewable_files_and_heavy_directories() {
        let temp = TempDir::new("filter");
        std::fs::create_dir_all(temp.root.join(".git")).expect("create .git");
        std::fs::create_dir_all(temp.root.join(".gradle")).expect("create .gradle");
        std::fs::create_dir_all(temp.root.join("node_modules")).expect("create node_modules");
        std::fs::create_dir_all(temp.root.join("target")).expect("create target");
        std::fs::create_dir_all(temp.root.join("src")).expect("create src");
        std::fs::write(temp.root.join("notes.md"), "# notes\n").expect("write md");
        std::fs::write(temp.root.join("main.rs"), "fn main() {}\n").expect("write rs");
        std::fs::write(temp.root.join("photo.png"), b"\x89PNG\r\n").expect("write png");
        std::fs::write(temp.root.join("diagram.SVG"), "<svg/>").expect("write svg");
        std::fs::write(temp.root.join("data.bin"), b"\0\0\0").expect("write bin");
        std::fs::write(temp.root.join("runtime.exe"), b"MZ\0\0").expect("write exe");
        std::fs::write(temp.root.join("logs.dat"), "key=value\n").expect("write dat");
        std::fs::write(temp.root.join(".hidden.md"), "# hidden\n").expect("write hidden");

        let state = TreeState::new(&temp.root);
        assert!(state.show_hidden(), "hidden files are shown by default");
        let listed = names(&state);
        let root_name = temp.root.file_name().unwrap().to_string_lossy();
        assert_eq!(listed[0], root_name);
        assert!(listed.contains(&"src".to_owned()));
        assert!(listed.contains(&"notes.md".to_owned()));
        assert!(listed.contains(&"main.rs".to_owned()));
        // Unknown-extension text and supported images are visible.
        assert!(listed.contains(&"logs.dat".to_owned()));
        assert!(listed.contains(&"photo.png".to_owned()));
        assert!(listed.contains(&"diagram.SVG".to_owned()));
        // Dotfiles are visible when hidden files are shown.
        assert!(listed.contains(&".hidden.md".to_owned()));
        for hidden in [
            ".git",
            ".gradle",
            "node_modules",
            "target",
            "data.bin",
            "runtime.exe",
        ] {
            assert!(
                !listed.contains(&hidden.to_owned()),
                "{hidden} must be hidden from the tree"
            );
        }

        // With show_hidden = false every dot-prefixed entry is hidden.
        let hidden_state = TreeState::new_with_options(&temp.root, false);
        let listed = names(&hidden_state);
        assert!(listed.contains(&"photo.png".to_owned()));
        assert!(!listed.contains(&".hidden.md".to_owned()));
    }

    #[test]
    fn show_hidden_lists_dotfiles_and_dotdirs_but_not_heavy_caches() {
        let temp = TempDir::new("dotfiles");
        for dir in [
            ".github",
            ".vscode",
            ".idea",
            ".git",
            ".gradle",
            "node_modules",
        ] {
            std::fs::create_dir_all(temp.root.join(dir)).expect("create dir");
        }
        for file in [".gitignore", ".env", ".editorconfig"] {
            std::fs::write(temp.root.join(file), "x\n").expect("write file");
        }
        std::fs::write(temp.root.join("visible.md"), "# visible\n").expect("write visible");

        let shown = TreeState::new_with_options(&temp.root, true);
        let listed = names(&shown);
        for expected in [
            ".github",
            ".vscode",
            ".idea",
            ".gitignore",
            ".env",
            ".editorconfig",
            "visible.md",
        ] {
            assert!(
                listed.contains(&expected.to_owned()),
                "{expected} should be visible with show_hidden = true"
            );
        }
        for hidden in [".git", ".gradle", "node_modules"] {
            assert!(
                !listed.contains(&hidden.to_owned()),
                "{hidden} is a heavy cache directory and stays hidden"
            );
        }

        let hidden = TreeState::new_with_options(&temp.root, false);
        let listed = names(&hidden);
        assert!(listed.contains(&"visible.md".to_owned()));
        for dot in [
            ".github",
            ".vscode",
            ".idea",
            ".gitignore",
            ".env",
            ".editorconfig",
        ] {
            assert!(
                !listed.contains(&dot.to_owned()),
                "{dot} should be hidden with show_hidden = false"
            );
        }
    }

    #[test]
    fn set_show_hidden_refreshes_loaded_directories_immediately() {
        let temp = TempDir::new("toggle-hidden");
        std::fs::create_dir_all(temp.root.join(".github")).expect("create .github");
        std::fs::create_dir_all(temp.root.join("sub")).expect("create sub");
        std::fs::write(temp.root.join(".env"), "A=1\n").expect("write .env");
        std::fs::write(temp.root.join("sub").join(".secret"), "x\n").expect("write secret");
        std::fs::write(temp.root.join("sub").join("c.md"), "# c\n").expect("write c");

        let mut state = TreeState::new_with_options(&temp.root, false);
        let sub = temp.root.join("sub");
        state.expand(&sub);
        assert!(!names(&state).contains(&".env".to_owned()));
        assert!(!names(&state).contains(&".github".to_owned()));
        assert!(!names(&state).contains(&".secret".to_owned()));

        assert!(state.set_show_hidden(true));
        assert!(!state.set_show_hidden(true), "unchanged policy is a no-op");
        let listed = names(&state);
        assert!(listed.contains(&".env".to_owned()));
        assert!(listed.contains(&".github".to_owned()));
        assert!(
            listed.contains(&".secret".to_owned()),
            "expanded subdirectories are reloaded too"
        );
        assert!(listed.contains(&"c.md".to_owned()));
        // Expansion state survives the refresh.
        assert!(
            state
                .rows()
                .iter()
                .any(|row| row.path == sub && row.expanded)
        );

        assert!(state.set_show_hidden(false));
        let listed = names(&state);
        assert!(!listed.contains(&".env".to_owned()));
        assert!(!listed.contains(&".github".to_owned()));
        assert!(!listed.contains(&".secret".to_owned()));
        assert!(listed.contains(&"c.md".to_owned()));
    }

    #[test]
    fn binary_extension_blocklist_is_case_insensitive() {
        for path in [
            "a.psd", "b.PSD", "c.exe", "d.SO", "e.zip", "f.pdf", "g.mp4", "h.db", "i.ttf",
        ] {
            assert!(
                is_binary_extension(Path::new(path)),
                "{path} should be blocked"
            );
            assert!(!is_viewable_path(Path::new(path)));
        }
        // Previously blocked image formats are now viewable standalone images.
        for path in [
            "photo.bmp",
            "icon.ico",
            "scan.tif",
            "photo.avif",
            "photo.heic",
        ] {
            assert!(!is_binary_extension(Path::new(path)), "{path}");
            assert!(is_viewable_path(Path::new(path)), "{path}");
        }
        for path in ["notes.dat", "README", "Makefile", "x.weird", "Dockerfile"] {
            assert!(
                !is_binary_extension(Path::new(path)),
                "{path} should not be blocked"
            );
            assert!(is_viewable_path(Path::new(path)));
        }
    }

    #[test]
    fn ignored_directory_names_only_hide_directories() {
        let temp = TempDir::new("ignored-dirs");
        std::fs::create_dir_all(temp.root.join("target")).expect("create target dir");
        std::fs::create_dir_all(temp.root.join("node_modules")).expect("create modules dir");
        std::fs::create_dir_all(temp.root.join(".vscode")).expect("create .vscode dir");
        std::fs::create_dir_all(temp.root.join(".idea")).expect("create .idea dir");
        std::fs::write(temp.root.join("target_file.txt"), "x\n").expect("write");
        let state = TreeState::new(&temp.root);
        let listed = names(&state);
        assert!(!listed.contains(&"target".to_owned()));
        assert!(!listed.contains(&"node_modules".to_owned()));
        // IDE dot-directories are shown when hidden files are enabled.
        assert!(listed.contains(&".vscode".to_owned()));
        assert!(listed.contains(&".idea".to_owned()));

        // Same names as *files* are ordinary text and must stay visible.
        let files = TempDir::new("ignored-files");
        std::fs::write(files.root.join("target"), "not a build dir\n").expect("write target");
        std::fs::write(files.root.join("node_modules"), "text\n").expect("write modules");
        let state = TreeState::new(&files.root);
        let listed = names(&state);
        assert!(listed.contains(&"target".to_owned()));
        assert!(listed.contains(&"node_modules".to_owned()));
        assert!(is_ignored_dir_name("Target"));
        assert!(is_ignored_dir_name(".GIT"));
        assert!(is_ignored_dir_name(".gradle"));
        assert!(!is_ignored_dir_name("target_file.txt"));
        assert!(!is_ignored_dir_name(".vscode"));
        assert!(!is_ignored_dir_name(".idea"));
    }

    #[test]
    fn directory_reads_stop_at_the_entry_limit() {
        assert_eq!(MAX_DIR_ENTRIES, 4_000);
        let mut entries: Vec<DirEntryData> = (0..MAX_DIR_ENTRIES - 1)
            .map(|index| DirEntryData {
                name: format!("file{index}.md"),
                path: PathBuf::from(format!("file{index}.md")),
                is_dir: false,
            })
            .collect();
        let last = DirEntryData {
            name: "last.md".to_owned(),
            path: PathBuf::from("last.md"),
            is_dir: false,
        };
        assert!(push_dir_entry(&mut entries, last));
        assert_eq!(entries.len(), MAX_DIR_ENTRIES);
        let overflow = DirEntryData {
            name: "overflow.md".to_owned(),
            path: PathBuf::from("overflow.md"),
            is_dir: false,
        };
        assert!(
            !push_dir_entry(&mut entries, overflow),
            "the limit must reject extra rows"
        );
        assert_eq!(entries.len(), MAX_DIR_ENTRIES);
    }
}
