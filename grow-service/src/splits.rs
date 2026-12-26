//! §9 split assignments, read from the same JSONL file Sly's label page uses (`GROW_SPLIT_FILE`), one line per
//! camera-day: `{"device_id", "day_utc", "split"}`. Re-read whenever the file's mtime or size changes.
//! A missing file means no frame counts as test (a warning is logged at startup). The service never writes it.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::SystemTime;

use chrono::NaiveDate;
use serde::Deserialize;

#[derive(Deserialize)]
struct Line {
    device_id: String,
    day_utc: NaiveDate,
    split: String,
}

#[derive(Default)]
struct Cache {
    stamp: Option<(SystemTime, u64)>,
    map: HashMap<(String, NaiveDate), String>,
    missing_warned: bool,
}

pub struct SplitStore {
    path: PathBuf,
    cache: Mutex<Cache>,
}

impl SplitStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path, cache: Mutex::new(Cache::default()) }
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    /// Called at startup: warns when the file is missing.
    pub fn startup_check(&self) {
        if !self.path.exists() {
            tracing::warn!(path = %self.path.display(), "split file missing: no frames are treated as test until it exists");
        }
        self.refresh();
    }

    fn refresh(&self) {
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let meta = match std::fs::metadata(&self.path) {
            Ok(m) => m,
            Err(_) => {
                if !c.missing_warned && c.stamp.is_some() {
                    tracing::warn!(path = %self.path.display(), "split file disappeared: no frames are treated as test");
                }
                c.missing_warned = true;
                c.stamp = None;
                c.map.clear();
                return;
            }
        };
        let stamp = (meta.modified().unwrap_or(SystemTime::UNIX_EPOCH), meta.len());
        if c.stamp == Some(stamp) {
            return;
        }
        let text = match std::fs::read_to_string(&self.path) {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "split file unreadable; keeping the previous assignments");
                return;
            }
        };
        let mut map = HashMap::new();
        let mut bad = 0usize;
        for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
            match serde_json::from_str::<Line>(line) {
                Ok(l) if matches!(l.split.as_str(), "train" | "val" | "test") => {
                    let key = (l.device_id, l.day_utc);
                    // If a day appears twice with different splits, test wins (never leak test frames).
                    let keep_old_test = map.get(&key).is_some_and(|s: &String| s == "test");
                    if !keep_old_test {
                        map.insert(key, l.split);
                    }
                }
                _ => bad += 1,
            }
        }
        if bad > 0 {
            tracing::warn!(bad, "split file: skipped lines that aren't {{device_id, day_utc, split}}");
        }
        c.map = map;
        c.stamp = Some(stamp);
        c.missing_warned = false;
    }

    /// 'train' | 'val' | 'test' | 'unassigned'
    pub fn split_of(&self, device_id: &str, day: NaiveDate) -> String {
        self.refresh();
        let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        c.map.get(&(device_id.to_owned(), day)).cloned().unwrap_or_else(|| "unassigned".into())
    }

    /// All test camera-days as two parallel arrays (for SQL `unnest`).
    pub fn test_days(&self) -> (Vec<String>, Vec<NaiveDate>) {
        self.refresh();
        let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        c.map.iter().filter(|(_, s)| s.as_str() == "test").map(|((d, day), _)| (d.clone(), *day)).unzip()
    }

    pub fn all(&self, device: Option<&str>) -> Vec<(String, NaiveDate, String)> {
        self.refresh();
        let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        let mut v: Vec<_> = c
            .map
            .iter()
            .filter(|((d, _), _)| device.is_none_or(|x| x == d))
            .map(|((d, day), s)| (d.clone(), *day, s.clone()))
            .collect();
        v.sort();
        v
    }

    pub fn file_present(&self) -> bool {
        self.path.exists()
    }
}
