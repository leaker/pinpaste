use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::snip::SnipHistoryEntry;

#[derive(Debug, Default, Serialize, Deserialize)]
struct HistoryIndexFile {
    entries: Vec<SnipHistoryEntry>,
}

/// Disk-backed LRU store for completed screenshot history with `,` / `.` replay navigation.
#[derive(Debug, Default)]
pub struct SnipHistoryStore {
    dir: PathBuf,
    max_items: usize,
    entries: Vec<SnipHistoryEntry>,
    cursor: Option<usize>,
}

impl SnipHistoryStore {
    pub fn load(dir: PathBuf, max_items: usize) -> Self {
        let index_path = dir.join("index.toml");
        let entries = fs::read_to_string(&index_path)
            .ok()
            .and_then(|s| toml::from_str::<HistoryIndexFile>(&s).ok())
            .map(|idx| {
                idx.entries
                    .into_iter()
                    .filter(|e| e.image_path.exists())
                    .collect()
            })
            .unwrap_or_default();

        let mut store = Self {
            dir,
            max_items: max_items.max(1),
            entries,
            cursor: None,
        };
        let before_len = store.entries.len();
        store.trim_overflow();
        store.sweep_orphan_files();
        if store.entries.len() != before_len {
            store.persist_index();
        }
        store
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn set_max_items(&mut self, max_items: usize) {
        self.max_items = max_items.max(1);
        self.trim_overflow();
        self.persist_index();
    }

    pub fn push(&mut self, entry: SnipHistoryEntry) {
        self.entries.push(entry);
        self.trim_overflow();
        self.cursor = None;
        self.persist_index();
    }

    /// Move backward to an older screenshot in history (Snipaste `,` shortcut).
    pub fn step_prev(&mut self) -> Option<&SnipHistoryEntry> {
        if self.entries.is_empty() {
            return None;
        }
        let next_idx = match self.cursor {
            None => self.entries.len() - 1,
            Some(0) => 0,
            Some(i) => i - 1,
        };
        self.cursor = Some(next_idx);
        self.entries.get(next_idx)
    }

    /// Move forward to a newer screenshot in history (Snipaste `.` shortcut).
    pub fn step_next(&mut self) -> Option<&SnipHistoryEntry> {
        let idx = self.cursor?;
        if idx + 1 >= self.entries.len() {
            self.cursor = None;
            return None;
        }
        let next_idx = idx + 1;
        self.cursor = Some(next_idx);
        self.entries.get(next_idx)
    }

    pub fn reset_cursor(&mut self) {
        self.cursor = None;
    }

    fn trim_overflow(&mut self) {
        while self.entries.len() > self.max_items {
            let removed = self.entries.remove(0);
            let _ = fs::remove_file(&removed.image_path);
            if let Some(cur) = self.cursor {
                self.cursor = cur.checked_sub(1);
            }
        }
        if let Some(cur) = self.cursor
            && cur >= self.entries.len()
        {
            self.cursor = None;
        }
    }

    fn sweep_orphan_files(&self) {
        let Ok(read_dir) = fs::read_dir(&self.dir) else {
            return;
        };
        for entry in read_dir.flatten() {
            let path = entry.path();
            let is_snip_png = path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("snip_") && n.ends_with(".png"));
            if is_snip_png && !self.entries.iter().any(|e| e.image_path == path) {
                let _ = fs::remove_file(&path);
            }
        }
    }

    fn persist_index(&self) {
        if fs::create_dir_all(&self.dir).is_err() {
            return;
        }
        let payload = HistoryIndexFile {
            entries: self.entries.clone(),
        };
        if let Ok(body) = toml::to_string_pretty(&payload) {
            let path = self.dir.join("index.toml");
            let tmp = path.with_extension("toml.tmp");
            if fs::write(&tmp, body).is_ok() {
                let _ = fs::rename(&tmp, &path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::geometry::LogicalRect;

    #[test]
    fn navigates_history_and_evicts_oldest() {
        let dir = std::env::temp_dir().join(format!("pinpaste_hist_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let mut store = SnipHistoryStore::load(dir.clone(), 2);
        for id in 1..=3 {
            let img = dir.join(format!("{id}.png"));
            fs::write(&img, b"fake").unwrap();
            store.push(SnipHistoryEntry {
                id,
                created_at_ms: id as i64 * 1000,
                image_path: img,
                width: 100,
                height: 80,
                selection: LogicalRect::new(0.0, 0.0, 100.0, 80.0),
                annotations: Vec::new(),
            });
        }
        assert_eq!(store.len(), 2);
        assert_eq!(store.step_prev().unwrap().id, 3);
        assert_eq!(store.step_prev().unwrap().id, 2);
        assert_eq!(store.step_next().unwrap().id, 3);
        assert!(store.step_next().is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
