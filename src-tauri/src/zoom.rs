//! Zoom level per site (host), stored in zoom.json. Sites at 100 % aren't stored.

use std::{collections::HashMap, fs, path::PathBuf, sync::Mutex};

use tauri::Url;

pub struct ZoomStore {
    path: PathBuf,
    levels: Mutex<HashMap<String, f64>>,
}

fn same(a: f64, b: f64) -> bool {
    (a - b).abs() < 0.001
}

/// The key zoom is stored under; None for pages without a host (about:blank).
pub fn host(url: &str) -> Option<String> {
    Url::parse(url).ok()?.host_str().map(str::to_string)
}

impl ZoomStore {
    pub fn load(path: PathBuf) -> Self {
        let levels = fs::read_to_string(&path)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        Self {
            path,
            levels: Mutex::new(levels),
        }
    }

    pub fn get(&self, host: &str) -> f64 {
        self.levels
            .lock()
            .unwrap()
            .get(host)
            .copied()
            .unwrap_or(1.0)
    }

    /// Returns false when the level was already stored, so callers don't spread it again.
    pub fn set(&self, host: &str, level: f64) -> bool {
        let mut levels = self.levels.lock().unwrap();
        if same(levels.get(host).copied().unwrap_or(1.0), level) {
            return false;
        }
        if same(level, 1.0) {
            levels.remove(host);
        } else {
            levels.insert(host.to_string(), level);
        }
        if let Some(dir) = self.path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        // Written while the lock is held so two saves can't race on the temp file.
        let tmp = self.path.with_extension("json.tmp");
        let result = serde_json::to_string_pretty(&*levels)
            .map_err(|e| e.to_string())
            .and_then(|json| fs::write(&tmp, json).map_err(|e| e.to_string()))
            .and_then(|_| fs::rename(&tmp, &self.path).map_err(|e| e.to_string()));
        if let Err(e) = result {
            eprintln!("[zoom] save failed: {e}");
        }
        true
    }
}
