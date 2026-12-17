//! Bookmarks in bookmarks.json: a flat list in the order they were added.

use std::{fs, path::PathBuf, sync::Mutex};

use serde::{Deserialize, Serialize};

use crate::history::{Match, recordable, same_page};

/// Most bookmarks in the address bar's suggestions, so history still gets a row.
pub const MAX_SUGGESTED: usize = 3;

/// The address bar's suggestions: bookmarks first, then history without the pages
/// already listed, `limit` in all.
pub fn with_bookmarks(bookmarks: Vec<Bookmark>, history: Vec<Match>, limit: usize) -> Vec<Match> {
    let mut rows: Vec<Match> = bookmarks
        .into_iter()
        .map(|b| Match {
            url: b.url,
            title: b.title,
            favicon: b.favicon,
            bookmark: true,
        })
        .collect();
    for h in history {
        if !rows.iter().any(|r| same_page(&r.url, &h.url)) {
            rows.push(h);
        }
    }
    rows.truncate(limit);
    rows
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Bookmark {
    pub url: String,
    pub title: String,
    pub favicon: String,
}

pub struct BookmarkStore {
    path: PathBuf,
    list: Mutex<Vec<Bookmark>>,
}

impl BookmarkStore {
    pub fn load(path: PathBuf) -> Self {
        let list = fs::read_to_string(&path)
            .ok()
            .and_then(|json| serde_json::from_str(&json).ok())
            .unwrap_or_default();
        Self {
            path,
            list: Mutex::new(list),
        }
    }

    pub fn list(&self) -> Vec<Bookmark> {
        self.list.lock().unwrap().clone()
    }

    /// Adds the page, or removes it when it's already bookmarked. Returns whether it's
    /// bookmarked now, or None for pages that can't be bookmarked (internal pages).
    pub fn toggle(&self, url: &str, title: &str, favicon: &str) -> Option<bool> {
        if !recordable(url) {
            return None;
        }
        let mut list = self.list.lock().unwrap();
        let before = list.len();
        list.retain(|b| !same_page(&b.url, url));
        let added = list.len() == before;
        if added {
            list.push(Bookmark {
                url: url.to_string(),
                title: title.to_string(),
                favicon: favicon.to_string(),
            });
        }
        self.save(&list);
        Some(added)
    }

    /// Bookmarks whose address or title contains the text, ignoring case.
    pub fn matches(&self, query: &str, limit: usize) -> Vec<Bookmark> {
        let q = query.trim().to_lowercase();
        if q.is_empty() {
            return Vec::new();
        }
        self.list
            .lock()
            .unwrap()
            .iter()
            .filter(|b| b.url.to_lowercase().contains(&q) || b.title.to_lowercase().contains(&q))
            .take(limit)
            .cloned()
            .collect()
    }

    /// Called with the lock held so two saves can't race on the temp file.
    fn save(&self, list: &[Bookmark]) {
        if let Some(dir) = self.path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let tmp = self.path.with_extension("json.tmp");
        let result = serde_json::to_string_pretty(list)
            .map_err(|e| e.to_string())
            .and_then(|json| fs::write(&tmp, json).map_err(|e| e.to_string()))
            .and_then(|_| fs::rename(&tmp, &self.path).map_err(|e| e.to_string()));
        if let Err(e) = result {
            eprintln!("[bookmarks] save failed: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn store(name: &str) -> BookmarkStore {
        let dir = std::env::temp_dir().join(format!("browser-bookmarks-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        BookmarkStore::load(dir.join("bookmarks.json"))
    }

    #[test]
    fn toggle_adds_then_removes() {
        let s = store("toggle");
        assert_eq!(s.toggle("https://a.com/", "A", ""), Some(true));
        assert_eq!(s.list().len(), 1);
        assert_eq!(s.toggle("https://a.com/", "A", ""), Some(false));
        assert!(s.list().is_empty());
    }

    #[test]
    fn fragment_is_the_same_page() {
        let s = store("fragment");
        s.toggle("https://a.com/page#top", "A", "");
        assert_eq!(s.toggle("https://a.com/page", "A", ""), Some(false));
        assert!(s.list().is_empty());
    }

    #[test]
    fn internal_pages_cannot_be_bookmarked() {
        let s = store("internal");
        assert_eq!(s.toggle("browser://settings", "Settings", ""), None);
        assert_eq!(s.toggle("about:blank", "", ""), None);
        assert!(s.list().is_empty());
    }

    #[test]
    fn keeps_order_and_survives_reload() {
        let s = store("reload");
        s.toggle("https://b.com/", "B", "icon-b");
        s.toggle("https://a.com/", "A", "icon-a");
        let again = BookmarkStore::load(s.path.clone());
        let urls: Vec<_> = again.list().into_iter().map(|b| b.url).collect();
        assert_eq!(urls, ["https://b.com/", "https://a.com/"]);
        assert_eq!(again.list()[0].favicon, "icon-b");
    }

    fn visited(url: &str) -> Match {
        Match {
            url: url.into(),
            title: String::new(),
            favicon: String::new(),
            bookmark: false,
        }
    }

    fn bookmark(url: &str) -> Bookmark {
        Bookmark {
            url: url.into(),
            title: String::new(),
            favicon: String::new(),
        }
    }

    #[test]
    fn suggestions_put_bookmarks_first_without_duplicates() {
        let rows = with_bookmarks(
            vec![bookmark("https://b.com/")],
            vec![visited("https://a.com/"), visited("https://b.com/#x"), visited("https://c.com/")],
            3,
        );
        let urls: Vec<_> = rows.iter().map(|r| (r.url.as_str(), r.bookmark)).collect();
        assert_eq!(
            urls,
            [("https://b.com/", true), ("https://a.com/", false), ("https://c.com/", false)]
        );
    }

    #[test]
    fn suggestions_keep_to_the_limit() {
        let rows = with_bookmarks(
            vec![bookmark("https://a.com/"), bookmark("https://b.com/")],
            vec![visited("https://c.com/"), visited("https://d.com/")],
            3,
        );
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2].url, "https://c.com/");
    }

    #[test]
    fn matches_url_or_title_ignoring_case() {
        let s = store("matches");
        s.toggle("https://github.com/", "GitHub", "");
        s.toggle("https://news.example/", "Daily News", "");
        s.toggle("https://other.com/", "Other", "");
        let urls = |q: &str| s.matches(q, 10).into_iter().map(|b| b.url).collect::<Vec<_>>();
        assert_eq!(urls("GIT"), ["https://github.com/"]);
        assert_eq!(urls("daily"), ["https://news.example/"]);
        assert_eq!(urls("https").len(), 3);
        assert_eq!(s.matches("https", 2).len(), 2);
        assert!(urls("  ").is_empty());
    }
}
