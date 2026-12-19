//! Recently opened files and folders (UI-free access history).
//!
//! The history is a small, ordered list persisted as JSON next to
//! `settings.json` (see [`recent_path`]). Paths are canonicalized on a
//! best-effort basis so the same file recorded through different spellings
//! (`.\a.md`, `a.md`, …) produces a single entry.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Maximum number of entries kept in a [`RecentHistory`].
pub const MAX_RECENT_ENTRIES: usize = 30;

/// Strip a Windows verbatim path prefix (`\\?\`) for display and storage.
///
/// * `\\?\UNC\server\share\...` becomes `\\server\share\...`
/// * `\\?\C:\Users\...` becomes `C:\Users\...`
///
/// Paths without a verbatim prefix are returned unchanged. Both slash
/// conventions are accepted so the helper behaves the same in tests on every
/// platform.
pub fn display_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text
        .strip_prefix(r"\\?\UNC\")
        .or_else(|| text.strip_prefix(r"//?/UNC/"))
    {
        return format!(r"\\{}", rest.replace('/', "\\"));
    }
    if let Some(rest) = text
        .strip_prefix(r"\\?\")
        .or_else(|| text.strip_prefix(r"//?/"))
    {
        return rest.to_owned();
    }
    text.into_owned()
}

/// [`display_path`] as a `PathBuf`, used when recording or loading history.
fn strip_verbatim_path(path: PathBuf) -> PathBuf {
    let text = path.to_string_lossy().into_owned();
    let stripped = display_path(path.as_path());
    if stripped == text {
        path
    } else {
        PathBuf::from(stripped)
    }
}

/// One remembered document or folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub is_dir: bool,
}

/// A directory-grouped slice of the recent history.
///
/// The persisted `recent.json` format stays a flat `Vec<RecentEntry>`; groups
/// are derived on demand by [`group_recent_entries`] for the start view.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentGroup {
    /// Directory used as the group header (clicking it opens this folder).
    pub directory: PathBuf,
    /// Index into the input slice of the most recent entry in this group.
    pub first_index: usize,
    /// Entries in this group, preserving their recency order.
    pub entries: Vec<RecentEntry>,
    /// Original input index for each entry in [`RecentGroup::entries`].
    pub indices: Vec<usize>,
}

/// Group `entries` by parent directory while preserving recency order.
///
/// * Files are grouped under their parent directory.
/// * A directory `D` that has other recent entries directly inside it joins
///   group `D` (so the header and the folder row both open `D`).
/// * A directory without recent children is listed as a folder row under its
///   parent directory's group instead of getting a redundant header of its own.
/// * Groups are ordered by the most recent entry they contain; entries inside
///   each group keep their original order. [`RecentGroup::indices`] maps every
///   row back to the original `entries` index.
pub fn group_recent_entries(entries: &[RecentEntry]) -> Vec<RecentGroup> {
    // Directory keys that own at least one other recent entry.
    let mut directories_with_children: std::collections::HashSet<String> =
        std::collections::HashSet::new();
    for entry in entries {
        if let Some(parent) = entry.path.parent() {
            directories_with_children.insert(crate::tree::path_key(parent));
        }
    }

    let mut groups: Vec<RecentGroup> = Vec::new();
    let mut group_by_key: HashMap<String, usize> = HashMap::new();
    for (index, entry) in entries.iter().enumerate() {
        let directory = if entry.is_dir {
            let own_key = crate::tree::path_key(&entry.path);
            if directories_with_children.contains(&own_key) {
                entry.path.clone()
            } else {
                entry
                    .path
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| entry.path.clone())
            }
        } else {
            entry
                .path
                .parent()
                .map(Path::to_path_buf)
                .unwrap_or_default()
        };
        let key = crate::tree::path_key(&directory);
        let group_index = match group_by_key.get(&key) {
            Some(group) => *group,
            None => {
                let created = groups.len();
                groups.push(RecentGroup {
                    directory,
                    first_index: index,
                    entries: Vec::new(),
                    indices: Vec::new(),
                });
                group_by_key.insert(key, created);
                created
            }
        };
        // `first_index` is the earliest (most recent) input index.
        groups[group_index].entries.push(entry.clone());
        groups[group_index].indices.push(index);
    }
    // A group header already opens its directory, so showing a separate folder
    // row for the group directory itself when the group also contains child
    // files would be a redundant duplicate. Keep it when the group has only
    // folder entries (so folders without recent files stay reachable).
    for group in &mut groups {
        if !group.entries.iter().any(|entry| !entry.is_dir) {
            continue;
        }
        let mut kept_entries = Vec::with_capacity(group.entries.len());
        let mut kept_indices = Vec::with_capacity(group.indices.len());
        for (entry, index) in group
            .entries
            .iter()
            .cloned()
            .zip(group.indices.iter().copied())
        {
            if entry.is_dir && same_path(&entry.path, &group.directory) {
                continue;
            }
            kept_entries.push(entry);
            kept_indices.push(index);
        }
        group.entries = kept_entries;
        group.indices = kept_indices;
    }
    groups
}

/// Ordered most-recent-first access history.
#[derive(Debug, Clone, Default)]
pub struct RecentHistory {
    entries: Vec<RecentEntry>,
}

impl RecentHistory {
    /// Entries in most-recent-first order.
    pub fn entries(&self) -> &[RecentEntry] {
        &self.entries
    }

    /// Drop every entry (used by the "clear cache" action, which also clears
    /// the recent-access history).
    pub fn clear(&mut self) {
        self.entries.clear();
    }

    /// Record an access to `path`.
    ///
    /// Paths that do not exist are ignored. The path is canonicalized when
    /// possible, deduplicated (case-insensitively on Windows), moved to the
    /// front and the list is truncated to [`MAX_RECENT_ENTRIES`]. Returns
    /// whether the list actually changed.
    pub fn record(&mut self, path: &Path) -> bool {
        if !path.exists() {
            return false;
        }
        let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
        let entry = RecentEntry {
            is_dir: canonical.is_dir(),
            path: strip_verbatim_path(canonical),
        };
        let previous = self.entries.clone();
        if let Some(index) = self
            .entries
            .iter()
            .position(|existing| same_path(&existing.path, &entry.path))
        {
            self.entries.remove(index);
        }
        self.entries.insert(0, entry);
        self.entries.truncate(MAX_RECENT_ENTRIES);
        self.entries != previous
    }

    /// Drop entries whose path no longer exists.
    pub fn remove_missing(&mut self) {
        self.entries.retain(|entry| entry.path.exists());
    }

    /// Load the history from `path`.
    ///
    /// A missing, unreadable, empty or corrupt file yields an empty history.
    /// An optional UTF-8 BOM is accepted and missing paths are pruned.
    pub fn load(path: &Path) -> RecentHistory {
        let Ok(bytes) = std::fs::read(path) else {
            return RecentHistory::default();
        };
        let text = String::from_utf8_lossy(&bytes);
        let text = text.trim_start_matches('\u{feff}');
        if text.trim().is_empty() {
            return RecentHistory::default();
        }
        let Ok(mut entries) = serde_json::from_str::<Vec<RecentEntry>>(text) else {
            return RecentHistory::default();
        };
        for entry in &mut entries {
            let path = std::mem::take(&mut entry.path);
            entry.path = strip_verbatim_path(path);
        }
        let mut history = RecentHistory { entries };
        history.entries.truncate(MAX_RECENT_ENTRIES);
        history.remove_missing();
        history
    }

    /// Persist the history as pretty JSON.
    ///
    /// Parent directories are created. The write goes to a uniquely named
    /// temporary file beside `path` and is then renamed, so a crash cannot
    /// leave a truncated `recent.json`; the temporary file is removed on
    /// failure.
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(&self.entries)
            .map_err(|error| std::io::Error::other(error.to_string()))?;
        let temporary = crate::settings::temporary_save_path_with_default(path, "recent.json");
        if let Err(error) = std::fs::write(&temporary, json.as_bytes()) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error);
        }
        if let Err(error) = std::fs::rename(&temporary, path) {
            let _ = std::fs::remove_file(&temporary);
            return Err(error);
        }
        Ok(())
    }
}

/// Default history file: `recent.json` beside `settings.json`.
pub fn recent_path() -> Option<PathBuf> {
    let config = crate::settings::config_path()?;
    Some(config.parent()?.join("recent.json"))
}

/// Load the history from [`recent_path`], or an empty history when the config
/// directory cannot be determined.
pub fn load_default() -> RecentHistory {
    match recent_path() {
        Some(path) => RecentHistory::load(&path),
        None => RecentHistory::default(),
    }
}

/// Whether two paths identify the same file.
///
/// Windows comparisons are case-insensitive; other platforms compare exactly.
fn same_path(a: &Path, b: &Path) -> bool {
    #[cfg(windows)]
    {
        a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let mut path = std::env::temp_dir();
        let unique = format!(
            "qmdv-recent-{}-{}-{name}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        );
        path.push(unique);
        std::fs::create_dir_all(&path).expect("create temp dir");
        path
    }

    fn make_file(dir: &Path, name: &str) -> PathBuf {
        let path = dir.join(name);
        std::fs::write(&path, b"x").expect("write file");
        path
    }

    fn stored(path: &Path) -> PathBuf {
        strip_verbatim_path(path.canonicalize().expect("canonicalize"))
    }

    #[test]
    fn record_dedups_and_moves_to_front() {
        let dir = temp_dir("dedup");
        let a = make_file(&dir, "a.md");
        let b = make_file(&dir, "b.md");
        let mut history = RecentHistory::default();

        assert!(history.record(&a));
        assert_eq!(history.entries().len(), 1);
        assert!(history.record(&b));
        assert_eq!(history.entries()[0].path, stored(&b));
        assert!(history.record(&a));
        assert_eq!(history.entries().len(), 2, "no duplicate entries");
        assert_eq!(history.entries()[0].path, stored(&a));
        assert_eq!(history.entries()[1].path, stored(&b));

        // Recording the same path again does not change the list.
        assert!(!history.record(&a));
        assert_eq!(history.entries().len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn clear_drops_every_entry() {
        let dir = temp_dir("clear");
        let a = make_file(&dir, "a.md");
        let b = make_file(&dir, "b.md");
        let mut history = RecentHistory::default();
        history.record(&a);
        history.record(&b);
        assert_eq!(history.entries().len(), 2);

        history.clear();
        assert!(history.entries().is_empty());
        // Clearing is persistent: saving and loading keeps it empty.
        let path = dir.join("recent.json");
        history.save(&path).unwrap();
        let loaded = RecentHistory::load(&path);
        assert!(loaded.entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn nonexistent_paths_are_ignored() {
        let dir = temp_dir("missing-record");
        let missing = dir.join("nope.md");
        let mut history = RecentHistory::default();
        assert!(!history.record(&missing));
        assert!(history.entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn history_is_truncated_to_the_maximum() {
        let dir = temp_dir("max");
        let mut history = RecentHistory::default();
        for index in 0..(MAX_RECENT_ENTRIES + 5) {
            let path = make_file(&dir, &format!("f{index}.md"));
            history.record(&path);
        }
        assert_eq!(history.entries().len(), MAX_RECENT_ENTRIES);
        let newest = dir.join(format!("f{}.md", MAX_RECENT_ENTRIES + 4));
        assert_eq!(history.entries()[0].path, stored(&newest));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn folders_and_files_are_distinguished() {
        let dir = temp_dir("kind");
        let file = make_file(&dir, "a.md");
        let folder = dir.join("sub");
        std::fs::create_dir_all(&folder).unwrap();
        let mut history = RecentHistory::default();
        history.record(&file);
        history.record(&folder);
        assert!(!history.entries()[1].is_dir, "file must not be a dir");
        assert!(history.entries()[0].is_dir, "folder must be a dir");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_and_load_round_trip() {
        let dir = temp_dir("round-trip");
        let path = dir.join("nested").join("recent.json");
        let file = make_file(&dir, "a.md");
        let folder = dir.join("sub");
        std::fs::create_dir_all(&folder).unwrap();
        let mut history = RecentHistory::default();
        history.record(&file);
        history.record(&folder);
        history.save(&path).expect("save");

        let loaded = RecentHistory::load(&path);
        assert_eq!(loaded.entries(), history.entries());
        assert!(loaded.entries()[0].is_dir);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_and_corrupt_files_load_as_empty() {
        let dir = temp_dir("corrupt");
        let missing = dir.join("nope.json");
        assert!(RecentHistory::load(&missing).entries().is_empty());

        let corrupt = dir.join("recent.json");
        std::fs::write(&corrupt, b"{ not json").unwrap();
        assert!(RecentHistory::load(&corrupt).entries().is_empty());

        let empty = dir.join("empty.json");
        std::fs::write(&empty, b"").unwrap();
        assert!(RecentHistory::load(&empty).entries().is_empty());

        // A UTF-8 BOM is accepted.
        let bom = dir.join("bom.json");
        std::fs::write(&bom, b"\xEF\xBB\xBF[]").unwrap();
        assert!(RecentHistory::load(&bom).entries().is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_paths_are_dropped_on_load() {
        let dir = temp_dir("prune");
        let kept = make_file(&dir, "kept.md");
        let removed = make_file(&dir, "removed.md");
        let path = dir.join("recent.json");
        let mut history = RecentHistory::default();
        history.record(&kept);
        history.record(&removed);
        history.save(&path).expect("save");

        // `remove_missing` prunes in memory too.
        std::fs::remove_file(&removed).unwrap();
        history.remove_missing();
        assert_eq!(history.entries().len(), 1);

        let loaded = RecentHistory::load(&path);
        assert_eq!(loaded.entries().len(), 1);
        assert_eq!(loaded.entries()[0].path, stored(&kept));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn display_path_strips_windows_verbatim_prefixes() {
        assert_eq!(
            display_path(Path::new(r"\\?\C:\Users\wakuk\docs\a.md")),
            r"C:\Users\wakuk\docs\a.md"
        );
        assert_eq!(
            display_path(Path::new(r"\\?\UNC\server\share\docs\a.md")),
            r"\\server\share\docs\a.md"
        );
        // Forward-slash spellings are handled as well.
        assert_eq!(
            display_path(Path::new("//?/C:/Users/wakuk/a.md")),
            "C:/Users/wakuk/a.md"
        );
        assert_eq!(
            display_path(Path::new("//?/UNC/server/share/a.md")),
            r"\\server\share\a.md"
        );
        // Ordinary paths are untouched.
        assert_eq!(
            display_path(Path::new(r"C:\Users\wakuk\a.md")),
            r"C:\Users\wakuk\a.md"
        );
    }

    #[test]
    fn strip_verbatim_path_cleans_recorded_and_loaded_paths() {
        assert_eq!(
            strip_verbatim_path(PathBuf::from(r"\\?\C:\Users\wakuk\docs\a.md")),
            PathBuf::from(r"C:\Users\wakuk\docs\a.md")
        );
        assert_eq!(strip_verbatim_path(PathBuf::from(r"\\?\")), PathBuf::new());

        // Older `recent.json` files containing `\\?\` paths load cleanly.
        let dir = temp_dir("load-verbatim");
        let file = make_file(&dir, "a.md");
        let canonical = std::fs::canonicalize(&file).expect("canonicalize");
        let expected = PathBuf::from(display_path(&canonical));
        let path = dir.join("recent.json");
        let raw = vec![RecentEntry {
            path: canonical,
            is_dir: false,
        }];
        let body = serde_json::to_string(&raw).expect("serialize");
        std::fs::write(&path, body.as_bytes()).expect("write recent");
        let loaded = RecentHistory::load(&path);
        assert_eq!(loaded.entries().len(), 1);
        let text = loaded.entries()[0].path.to_string_lossy();
        assert!(
            !text.contains(r"\\?\"),
            "verbatim prefix leaked into loaded history: {text}"
        );
        assert_eq!(loaded.entries()[0].path, expected);
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn entry(path: &str, is_dir: bool) -> RecentEntry {
        RecentEntry {
            path: PathBuf::from(path),
            is_dir,
        }
    }

    #[test]
    fn grouping_collects_files_under_their_parent_directory_in_recency_order() {
        let entries = vec![
            entry("C:/docs/b.md", false),
            entry("C:/other/x.md", false),
            entry("C:/docs/a.md", false),
        ];
        let groups = group_recent_entries(&entries);
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].directory, PathBuf::from("C:/docs"));
        assert_eq!(groups[0].first_index, 0);
        assert_eq!(groups[0].indices, vec![0, 2]);
        assert_eq!(groups[0].entries[0].path, PathBuf::from("C:/docs/b.md"));
        assert_eq!(groups[0].entries[1].path, PathBuf::from("C:/docs/a.md"));
        assert_eq!(groups[1].directory, PathBuf::from("C:/other"));
        assert_eq!(groups[1].indices, vec![1]);
        assert!(group_recent_entries(&[]).is_empty());
    }

    #[test]
    fn a_directory_and_its_files_share_one_group() {
        let entries = vec![
            entry("C:/docs", true),
            entry("C:/docs/a.md", false),
            entry("C:/docs/sub", true),
            entry("C:/docs/sub/c.md", false),
        ];
        let groups = group_recent_entries(&entries);
        assert_eq!(groups.len(), 2);
        // The parent directory was the most recent entry, so its group leads
        // and contains its directly-contained files. The redundant folder row
        // for the group directory itself is dropped once the group has files.
        assert_eq!(groups[0].directory, PathBuf::from("C:/docs"));
        assert_eq!(groups[0].first_index, 0);
        assert_eq!(groups[0].indices, vec![1]);
        assert_eq!(groups[0].entries.len(), 1);
        assert!(!groups[0].entries[0].is_dir);
        assert_eq!(groups[1].directory, PathBuf::from("C:/docs/sub"));
        assert_eq!(groups[1].first_index, 2);
        assert_eq!(groups[1].indices, vec![3]);
        assert_eq!(groups[1].entries.len(), 1);
        assert!(!groups[1].entries[0].is_dir);
    }

    #[test]
    fn a_group_with_only_folder_entries_keeps_its_folder_rows() {
        let entries = vec![entry("C:/docs", true), entry("C:/docs/sub", true)];
        let groups = group_recent_entries(&entries);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].directory, PathBuf::from("C:/docs"));
        // No child files: both folder rows stay reachable.
        assert_eq!(groups[0].indices, vec![0, 1]);
        assert!(groups[0].entries.iter().all(|entry| entry.is_dir));
    }

    #[test]
    fn a_directory_without_child_files_lands_under_its_parent_group() {
        let entries = vec![
            entry("C:/docs/sub", true),
            entry("C:/docs/readme.md", false),
        ];
        let groups = group_recent_entries(&entries);
        assert_eq!(groups.len(), 1, "no duplicate group for the folder");
        assert_eq!(groups[0].directory, PathBuf::from("C:/docs"));
        assert_eq!(groups[0].indices, vec![0, 1]);
        assert!(groups[0].entries[0].is_dir);
        assert!(!groups[0].entries[1].is_dir);
    }

    #[test]
    fn a_child_entry_before_its_directory_still_orders_by_recency() {
        let entries = vec![
            entry("C:/docs/a.md", false),
            entry("C:/docs", true),
            entry("C:/docs/b.md", false),
        ];
        let groups = group_recent_entries(&entries);
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].directory, PathBuf::from("C:/docs"));
        assert_eq!(groups[0].first_index, 0);
        // The directory entry at index 1 is redundant with the C:/docs header.
        assert_eq!(groups[0].indices, vec![0, 2]);
    }

    #[test]
    fn the_persisted_json_format_stays_a_flat_entry_array() {
        let dir = temp_dir("json-shape");
        let path = dir.join("recent.json");
        let file = make_file(&dir, "a.md");
        let mut history = RecentHistory::default();
        history.record(&file);
        history.save(&path).expect("save");
        let json = std::fs::read_to_string(&path).expect("read json");
        let parsed: serde_json::Value = serde_json::from_str(&json).expect("json");
        let array = parsed.as_array().expect("top-level array");
        assert_eq!(array.len(), 1);
        assert!(array[0].get("path").is_some());
        assert_eq!(
            array[0].get("is_dir"),
            Some(&serde_json::Value::Bool(false))
        );
        let reloaded = RecentHistory::load(&path);
        assert_eq!(reloaded.entries(), history.entries());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn save_leaves_no_temporary_file_behind() {
        let dir = temp_dir("no-temp");
        let path = dir.join("recent.json");
        RecentHistory::default().save(&path).expect("save");
        assert!(path.exists());
        let leftovers: Vec<PathBuf> = std::fs::read_dir(&dir)
            .expect("read temp dir")
            .flatten()
            .filter(|entry| {
                entry
                    .file_name()
                    .to_string_lossy()
                    .starts_with("recent.json.")
            })
            .map(|entry| entry.path())
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporary files must be renamed away: {leftovers:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
