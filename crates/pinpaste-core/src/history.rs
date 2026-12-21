use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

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
    entries: Vec<Arc<SnipHistoryEntry>>,
    cursor: Option<usize>,
}

impl SnipHistoryStore {
    pub fn load(dir: PathBuf, max_items: usize) -> Self {
        let index_path = dir.join("index.toml");
        let index = fs::read_to_string(&index_path)
            .ok()
            .and_then(|s| toml::from_str::<HistoryIndexFile>(&s).ok());

        let entries = index
            .map(|idx| {
                idx.entries
                    .into_iter()
                    .filter(|e| e.image_path.exists())
                    .map(Arc::new)
                    .collect()
            })
            .unwrap_or_default();

        let mut store = Self {
            dir,
            max_items: max_items.max(1),
            entries,
            cursor: None,
        };
        store.set_max_items(max_items);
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
        if let Some(write) = self.update(max_items, None) {
            let _ = write();
        }
    }

    pub fn push(&mut self, entry: SnipHistoryEntry) {
        if let Some(write) = self.update(self.max_items, Some(entry)) {
            let _ = write();
        }
    }

    /// Update navigation immediately. Run the returned writes in order, off the UI thread.
    pub fn update(
        &mut self,
        max_items: usize,
        entry: Option<SnipHistoryEntry>,
    ) -> Option<impl FnOnce() -> std::io::Result<()> + Send + 'static + use<>> {
        self.max_items = max_items.max(1);
        if let Some(entry) = entry {
            self.entries.push(Arc::new(entry));
            self.cursor = None;
        } else if self.entries.len() <= self.max_items {
            return None;
        }
        let excess = self.entries.len().saturating_sub(self.max_items);
        let evicted: Vec<_> = self.entries.drain(..excess).collect();
        self.cursor = self.cursor.and_then(|idx| idx.checked_sub(excess));
        let dir = self.dir.clone();
        let entries = self.entries.clone();
        Some(move || {
            #[derive(Serialize)]
            struct Index<'a> {
                entries: Vec<&'a SnipHistoryEntry>,
            }
            let payload = Index {
                entries: entries.iter().map(Arc::as_ref).collect(),
            };
            let body = toml::to_string(&payload).map_err(std::io::Error::other)?;
            fs::create_dir_all(&dir)?;
            let path = dir.join("index.toml");
            let tmp = path.with_extension("toml.tmp");
            fs::write(&tmp, body)?;
            fs::rename(&tmp, &path)?;
            // Never infer ownership from a filename or a missing/corrupt index.
            for old in evicted {
                if old.image_path.parent() == Some(dir.as_path())
                    && !entries.iter().any(|e| e.image_path == old.image_path)
                {
                    let _ = fs::remove_file(&old.image_path);
                }
            }
            Ok(())
        })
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
        self.entries.get(next_idx).map(Arc::as_ref)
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
        self.entries.get(next_idx).map(Arc::as_ref)
    }

    pub fn reset_cursor(&mut self) {
        self.cursor = None;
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
        let mut store = SnipHistoryStore::load(dir.clone(), 2);
        assert_eq!(store.len(), 2);
        assert_eq!(store.step_prev().unwrap().id, 3);
        assert_eq!(store.step_prev().unwrap().id, 2);
        assert_eq!(store.step_next().unwrap().id, 3);
        assert!(store.step_next().is_none());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unreadable_index_does_not_destroy_screenshots() {
        let dir = std::env::temp_dir().join(format!("pinpaste_corrupt_{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let image = dir.join("snip_123.png");
        fs::write(&image, b"image").unwrap();
        fs::write(dir.join("index.toml"), "[[").unwrap();
        let _store = SnipHistoryStore::load(dir.clone(), 5);
        let preserved = image.exists();
        fs::remove_dir_all(dir).unwrap();
        assert!(preserved);
    }
}
