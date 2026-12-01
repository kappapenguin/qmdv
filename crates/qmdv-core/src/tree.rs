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
#[derive(Debug, Default)]
pub struct TreeState {
    root: PathBuf,
    children: HashMap<PathBuf, Vec<DirEntryData>>,
    expanded: HashSet<PathBuf>,
    selected: Option<PathBuf>,
    rows: Vec<TreeRow>,
}

impl TreeState {
    /// Create a tree rooted at `root` (normally the parent directory of the
    /// open file). The root itself is expanded and its children are listed.
    pub fn new(root: impl Into<PathBuf>) -> Self {
        let mut state = Self::default();
        state.set_root(root.into());
        state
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
            .insert(dir.to_path_buf(), read_dir_sorted(dir));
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

fn read_dir_sorted(dir: &Path) -> Vec<DirEntryData> {
    let mut entries = Vec::new();
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return entries;
    };
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        // Hidden entries (`.git`, `.env`, …) are never shown; skip them before
        // any metadata syscall.
        if name.starts_with('.') {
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
        // Files with a known binary extension are hidden from the tree;
        // everything else (text, unknown extensions, extension-less files) is
        // offered because the code viewer accepts any NUL-free text.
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

/// Directory names that are always hidden from the sidebar (case-insensitive).
const IGNORED_DIR_NAMES: &[&str] = &[
    "node_modules",
    "target",
    "__pycache__",
    ".gradle",
    ".idea",
    ".vscode",
];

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

/// Extensions of files that the viewer never displays: images, archives,
/// executables/libraries, office documents, media containers and databases.
///
/// Everything not listed here (including unknown and missing extensions) is
/// treated as possible text and offered in the sidebar; the content check
/// (`NUL` bytes) still rejects binaries when they are opened. `.dat` is
/// deliberately *not* blocked: plain-text `.dat` files are common and NUL
/// detection catches the binary ones.
const BINARY_EXTENSIONS: &[&str] = &[
    // Images
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "ico", "tif", "tiff", "psd", "avif", "heic",
    // Executables / libraries / objects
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
    fn tree_hides_unviewable_files_and_ignored_directories() {
        let temp = TempDir::new("filter");
        std::fs::create_dir_all(temp.root.join(".git")).expect("create .git");
        std::fs::create_dir_all(temp.root.join("node_modules")).expect("create node_modules");
        std::fs::create_dir_all(temp.root.join("target")).expect("create target");
        std::fs::create_dir_all(temp.root.join("src")).expect("create src");
        std::fs::write(temp.root.join("notes.md"), "# notes\n").expect("write md");
        std::fs::write(temp.root.join("main.rs"), "fn main() {}\n").expect("write rs");
        std::fs::write(temp.root.join("photo.png"), b"\x89PNG\r\n").expect("write png");
        std::fs::write(temp.root.join("data.bin"), b"\0\0\0").expect("write bin");
        std::fs::write(temp.root.join("runtime.exe"), b"MZ\0\0").expect("write exe");
        std::fs::write(temp.root.join("logs.dat"), "key=value\n").expect("write dat");
        std::fs::write(temp.root.join(".hidden.md"), "# hidden\n").expect("write hidden");

        let state = TreeState::new(&temp.root);
        let listed = names(&state);
        let root_name = temp.root.file_name().unwrap().to_string_lossy();
        assert_eq!(listed[0], root_name);
        assert!(listed.contains(&"src".to_owned()));
        assert!(listed.contains(&"notes.md".to_owned()));
        assert!(listed.contains(&"main.rs".to_owned()));
        // Unknown-extension text is now visible (Phase 6e-1).
        assert!(listed.contains(&"logs.dat".to_owned()));
        for hidden in [
            ".git",
            "node_modules",
            "target",
            "photo.png",
            "data.bin",
            "runtime.exe",
            ".hidden.md",
        ] {
            assert!(
                !listed.contains(&hidden.to_owned()),
                "{hidden} must be hidden from the tree"
            );
        }
    }

    #[test]
    fn binary_extension_blocklist_is_case_insensitive() {
        for path in [
            "a.png", "b.JPG", "c.exe", "d.SO", "e.zip", "f.pdf", "g.mp4", "h.db", "i.ttf",
        ] {
            assert!(
                is_binary_extension(Path::new(path)),
                "{path} should be blocked"
            );
            assert!(!is_viewable_path(Path::new(path)));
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
        std::fs::write(temp.root.join("target_file.txt"), "x\n").expect("write");
        let state = TreeState::new(&temp.root);
        let listed = names(&state);
        assert!(!listed.contains(&"target".to_owned()));
        assert!(!listed.contains(&"node_modules".to_owned()));

        // Same names as *files* are ordinary text and must stay visible.
        let files = TempDir::new("ignored-files");
        std::fs::write(files.root.join("target"), "not a build dir\n").expect("write target");
        std::fs::write(files.root.join("node_modules"), "text\n").expect("write modules");
        let state = TreeState::new(&files.root);
        let listed = names(&state);
        assert!(listed.contains(&"target".to_owned()));
        assert!(listed.contains(&"node_modules".to_owned()));
        assert!(is_ignored_dir_name("Target"));
        assert!(!is_ignored_dir_name("target_file.txt"));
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
