//! Recently opened files and folders (UI-free access history).
//!
//! The history is a small, ordered list persisted as JSON next to
//! `settings.json` (see [`recent_path`]). Paths are canonicalized on a
//! best-effort basis so the same file recorded through different spellings
//! (`.\a.md`, `a.md`, …) produces a single entry.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

/// Maximum number of entries kept in a [`RecentHistory`].
pub const MAX_RECENT_ENTRIES: usize = 30;

/// One remembered document or folder.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecentEntry {
    pub path: PathBuf,
    pub is_dir: bool,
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
            path: canonical,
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
        let Ok(entries) = serde_json::from_str::<Vec<RecentEntry>>(text) else {
            return RecentHistory::default();
        };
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
        let temporary = temporary_save_path(path);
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

/// Per-process counter that keeps concurrent temporary saves apart.
static TEMP_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Path of a uniquely named temporary file beside `path`.
fn temporary_save_path(path: &Path) -> PathBuf {
    let sequence = TEMP_FILE_COUNTER.fetch_add(1, Ordering::Relaxed);
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "recent.json".to_owned());
    let temporary = format!("{file_name}.{}.{sequence}.tmp", std::process::id());
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(temporary),
        _ => PathBuf::from(temporary),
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

    #[test]
    fn record_dedups_and_moves_to_front() {
        let dir = temp_dir("dedup");
        let a = make_file(&dir, "a.md");
        let b = make_file(&dir, "b.md");
        let mut history = RecentHistory::default();

        assert!(history.record(&a));
        assert_eq!(history.entries().len(), 1);
        assert!(history.record(&b));
        assert_eq!(history.entries()[0].path, b.canonicalize().unwrap());
        assert!(history.record(&a));
        assert_eq!(history.entries().len(), 2, "no duplicate entries");
        assert_eq!(history.entries()[0].path, a.canonicalize().unwrap());
        assert_eq!(history.entries()[1].path, b.canonicalize().unwrap());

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
        assert_eq!(history.entries()[0].path, newest.canonicalize().unwrap());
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
        assert_eq!(loaded.entries()[0].path, kept.canonicalize().unwrap());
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
