use std::{fs, path::PathBuf, sync::Mutex};

use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Settings {
    pub search_engine: String,
    pub theme: String,
    pub accent: String,
    pub adblock: bool,
    /// Hosts where ad blocking is off.
    pub adblock_off: Vec<String>,
    pub restore_session: bool,
    /// Days of history to keep; 0 = forever.
    pub history_days: u32,
    /// Ask the search engine for address bar suggestions (sends what's typed).
    pub search_suggestions: bool,
    /// Show the bookmarks bar under the toolbar.
    pub bookmarks_bar: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            search_engine: "google".into(),
            theme: "dark".into(),
            accent: "#7c9cff".into(),
            adblock: true,
            adblock_off: Vec::new(),
            restore_session: true,
            history_days: 90,
            search_suggestions: true,
            bookmarks_bar: false,
        }
    }
}

pub struct SettingsStore {
    path: PathBuf,
    data: Mutex<Settings>,
}

impl SettingsStore {
    pub fn load(path: PathBuf) -> Self {
        let data = fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        Self {
            path,
            data: Mutex::new(data),
        }
    }

    pub fn get(&self) -> Settings {
        let data = self.data.lock().unwrap().clone();
        data
    }

    pub fn set(&self, mut new: Settings) -> Result<Settings, String> {
        let defaults = Settings::default();
        if !matches!(new.search_engine.as_str(), "google" | "duckduckgo" | "bing") {
            new.search_engine = defaults.search_engine;
        }
        if !matches!(new.theme.as_str(), "dark" | "light" | "system") {
            new.theme = defaults.theme;
        }
        let valid_accent = new.accent.len() == 7
            && new.accent.starts_with('#')
            && new.accent[1..].chars().all(|c| c.is_ascii_hexdigit());
        if !valid_accent {
            new.accent = defaults.accent;
        }
        new.adblock_off.retain(|host| !host.is_empty());
        for host in &mut new.adblock_off {
            *host = host.to_ascii_lowercase();
        }
        new.adblock_off.sort();
        new.adblock_off.dedup();
        if !matches!(new.history_days, 0 | 7 | 30 | 90 | 365) {
            new.history_days = defaults.history_days;
        }

        let json = serde_json::to_string_pretty(&new).map_err(|e| e.to_string())?;
        if let Some(dir) = self.path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        fs::write(&self.path, json).map_err(|e| e.to_string())?;
        *self.data.lock().unwrap() = new.clone();
        Ok(new)
    }
}

/// (homepage, search endpoint taking `q`)
pub fn engine_urls(id: &str) -> (&'static str, &'static str) {
    match id {
        "duckduckgo" => ("https://duckduckgo.com", "https://duckduckgo.com/"),
        "bing" => ("https://www.bing.com", "https://www.bing.com/search"),
        _ => ("https://www.google.com", "https://www.google.com/search"),
    }
}
