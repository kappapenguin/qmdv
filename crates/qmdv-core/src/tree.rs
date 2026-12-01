//! Lazy directory tree state for the sidebar.
//!
//! Only directories that have been expanded are scanned with `read_dir`;
//! unexpanded subtrees cost nothing. The state is window-independent and fully
//! headlessly testable, while drawing lives in `qmdv-render::sidebar`.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// One visible row of the flattened tree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreeRow {
    pub path: PathBuf,
    pub name: String,
    /// Nesting depth (0 = direct child of the root).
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
    pub fn set_root(&mut self, root: PathBuf) {
        let root = if root.is_dir() {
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
        if !parent.starts_with(&self.root) {
            self.set_root(parent.clone());
        } else {
            // Expand the chain root -> parent so `path` is revealed.
            let root = self.root.clone();
            self.load_dir(&root);
            self.expanded.insert(root.clone());
            if let Ok(relative) = parent.strip_prefix(&root) {
                let mut current = root;
                for component in relative.components() {
                    current.push(component);
                    self.load_dir(&current);
                    self.expanded.insert(current.clone());
                }
            }
        }
        self.selected = Some(path);
        self.rebuild();
    }

    /// Row index at list-local `y` (already including tree scroll), or `None`
    /// when the point is past the last row.
    pub fn row_index_at(&self, y: f32, row_height: f32) -> Option<usize> {
        if y < 0.0 || row_height <= 0.0 {
            return None;
        }
        let index = (y / row_height).floor() as usize;
        (index < self.rows.len()).then_some(index)
    }

    /// Total pixel height of all visible rows at `row_height`.
    pub fn content_height(&self, row_height: f32) -> f32 {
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
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        let is_dir = entry.file_type().map(|t| t.is_dir()).unwrap_or(false)
            || (entry.file_type().is_err() && path.is_dir());
        entries.push(DirEntryData { name, path, is_dir });
    }
    // Directories first, then case-insensitive name order.
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    entries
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempTree {
        root: PathBuf,
    }

    impl TempTree {
        fn new(tag: &str) -> Self {
            let unique = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0);
            let root = std::env::temp_dir()
                .join(format!("qmdv-tree-{tag}-{}-{unique}", std::process::id()));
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
    fn markdown_and_code_detection() {
        assert!(is_markdown(Path::new("a/b/README.MD")));
        assert!(!is_markdown(Path::new("a/b/main.rs")));
        assert!(is_code(Path::new("main.rs")));
        assert!(is_code(Path::new("style.CSS")));
        assert!(!is_code(Path::new("README.md")));
    }
}
