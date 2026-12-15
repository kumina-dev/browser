use std::{fs, path::PathBuf, sync::Mutex};

use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct SessionTab {
    pub url: String,
    pub title: String,
    /// Missing in sessions saved before favicons existed.
    #[serde(default)]
    pub favicon: String,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Session {
    pub tabs: Vec<SessionTab>,
    pub active: usize,
}

pub struct SessionStore {
    path: PathBuf,
    /// JSON of the last write, so unchanged sessions aren't written again.
    last: Mutex<String>,
}

impl SessionStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            last: Mutex::new(String::new()),
        }
    }

    /// None when the file is missing, broken or has no tabs.
    pub fn load(&self) -> Option<Session> {
        let session: Session = serde_json::from_str(&fs::read_to_string(&self.path).ok()?).ok()?;
        (!session.tabs.is_empty()).then_some(session)
    }

    /// An empty session is never written: closing the last tab keeps it for the next launch.
    pub fn save(&self, session: &Session) {
        if session.tabs.is_empty() {
            return;
        }
        let Ok(json) = serde_json::to_string_pretty(session) else {
            return;
        };
        // Held during the write so two threads can't race on the temp file.
        let mut last = self.last.lock().unwrap();
        if *last == json {
            return;
        }
        if let Some(dir) = self.path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension("json.tmp");
        match fs::write(&tmp, &json).and_then(|_| fs::rename(&tmp, &self.path)) {
            Ok(()) => *last = json,
            Err(e) => eprintln!("[session] save failed: {e}"),
        }
    }
}
