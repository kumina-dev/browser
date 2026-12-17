//! Browsing history in SQLite (history.db): one row per visit.

use std::{
    path::Path,
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, params};
use serde::Serialize;

pub struct History {
    db: Mutex<Connection>,
}

#[derive(Serialize)]
pub struct Visit {
    pub id: i64,
    pub url: String,
    pub title: String,
    pub favicon: String,
    /// Unix time in milliseconds.
    pub time: i64,
}

/// A page for the address bar's suggestions.
#[derive(Serialize)]
pub struct Match {
    pub url: String,
    pub title: String,
    pub favicon: String,
    /// Set by bookmarks::with_bookmarks; the list draws a star.
    pub bookmark: bool,
}

/// `%text%` for LIKE, with LIKE's own wildcards in the text escaped (ESCAPE '\').
fn like_pattern(text: &str) -> String {
    format!("%{}%", like_escape(text))
}

/// LIKE's wildcards (and its escape character) in `text`, escaped with '\'.
fn like_escape(text: &str) -> String {
    text.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as i64)
}

/// Only web pages are recorded; internal pages are filtered out by the caller.
pub fn recordable(url: &str) -> bool {
    url.starts_with("http://") || url.starts_with("https://")
}

/// Visits that differ only in the #fragment count as the same page.
pub fn same_page(a: &str, b: &str) -> bool {
    let strip = |u: &str| u.split('#').next().unwrap_or(u).to_string();
    strip(a) == strip(b)
}

impl History {
    /// Falls back to an in-memory database, so a broken file never stops the browser.
    pub fn open(path: &Path) -> Self {
        Self::open_file(path).unwrap_or_else(|e| {
            eprintln!("[history] could not open {}: {e}", path.display());
            Self::init(Connection::open_in_memory().expect("in-memory SQLite"))
                .expect("in-memory history")
        })
    }

    fn open_file(path: &Path) -> rusqlite::Result<Self> {
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        Self::init(Connection::open(path)?)
    }

    fn init(db: Connection) -> rusqlite::Result<Self> {
        // WAL keeps the insert on every page visit cheap.
        db.execute_batch(
            "PRAGMA journal_mode = WAL;
             PRAGMA synchronous = NORMAL;
             CREATE TABLE IF NOT EXISTS visits (
                 id INTEGER PRIMARY KEY,
                 url TEXT NOT NULL,
                 title TEXT NOT NULL DEFAULT '',
                 favicon TEXT NOT NULL DEFAULT '',
                 time INTEGER NOT NULL
             );
             CREATE INDEX IF NOT EXISTS visits_time ON visits(time);
             CREATE INDEX IF NOT EXISTS visits_url ON visits(url);",
        )?;
        // Databases created before favicons were stored don't have the column yet.
        if db.prepare("SELECT favicon FROM visits LIMIT 0").is_err() {
            db.execute(
                "ALTER TABLE visits ADD COLUMN favicon TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        Ok(Self { db: Mutex::new(db) })
    }

    /// Returns the new visit's id, for set_title.
    pub fn add(&self, url: &str) -> Option<i64> {
        let db = self.db.lock().unwrap();
        db.execute(
            "INSERT INTO visits (url, time) VALUES (?1, ?2)",
            params![url, now_ms()],
        )
        .map_err(|e| eprintln!("[history] add failed: {e}"))
        .ok()?;
        Some(db.last_insert_rowid())
    }

    pub fn set_favicon(&self, id: i64, favicon: &str) {
        let db = self.db.lock().unwrap();
        if let Err(e) = db.execute(
            "UPDATE visits SET favicon = ?1 WHERE id = ?2",
            params![favicon, id],
        ) {
            eprintln!("[history] favicon failed: {e}");
        }
    }

    /// Newest first, `limit` at a time. `before` is the last id of the previous page;
    /// ids grow with time, so they make a cursor that never skips visits with equal times.
    pub fn list(&self, query: &str, before: Option<i64>, limit: u32) -> Vec<Visit> {
        let db = self.db.lock().unwrap();
        let result = db
            .prepare(
                "SELECT id, url, title, favicon, time FROM visits
                 WHERE id < ?1 AND (?2 = '' OR url LIKE ?3 ESCAPE '\\' OR title LIKE ?3 ESCAPE '\\')
                 ORDER BY id DESC LIMIT ?4",
            )
            .and_then(|mut stmt| {
                stmt.query_map(
                    params![
                        before.unwrap_or(i64::MAX),
                        query,
                        like_pattern(query),
                        limit
                    ],
                    |row| {
                        Ok(Visit {
                            id: row.get(0)?,
                            url: row.get(1)?,
                            title: row.get(2)?,
                            favicon: row.get(3)?,
                            time: row.get(4)?,
                        })
                    },
                )?
                .collect()
            });
        result.unwrap_or_else(|e| {
            eprintln!("[history] list failed: {e}");
            Vec::new()
        })
    }

    /// One entry per address. Addresses whose host starts with the text come first
    /// ("git" → github.com), then the rest by visit count, weighted towards recent visits.
    /// Title, favicon and time come from the latest visit: SQLite takes bare columns from
    /// the MAX() row, and MAX(id) rather than MAX(time) so visits in the same millisecond
    /// still have a clear latest.
    pub fn suggest(&self, query: &str, limit: u32) -> Vec<Match> {
        if query.is_empty() {
            return Vec::new();
        }
        let text = like_escape(query);
        let db = self.db.lock().unwrap();
        let result = db
            .prepare(
                "SELECT url, title, favicon, time AS last, MAX(id), COUNT(*) AS visits FROM visits
                 WHERE url LIKE ?1 ESCAPE '\\' OR title LIKE ?1 ESCAPE '\\'
                 GROUP BY url
                 ORDER BY (url LIKE ?2 ESCAPE '\\' OR url LIKE ?3 ESCAPE '\\') DESC,
                          visits / (1.0 + (?4 - last) / 86400000.0) DESC
                 LIMIT ?5",
            )
            .and_then(|mut stmt| {
                stmt.query_map(
                    params![
                        format!("%{text}%"),
                        format!("%://{text}%"),
                        format!("%://www.{text}%"),
                        now_ms(),
                        limit
                    ],
                    |row| {
                        Ok(Match {
                            url: row.get(0)?,
                            title: row.get(1)?,
                            favicon: row.get(2)?,
                            bookmark: false,
                        })
                    },
                )?
                .collect()
            });
        result.unwrap_or_else(|e| {
            eprintln!("[history] suggest failed: {e}");
            Vec::new()
        })
    }

    pub fn delete(&self, id: i64) {
        let db = self.db.lock().unwrap();
        if let Err(e) = db.execute("DELETE FROM visits WHERE id = ?1", params![id]) {
            eprintln!("[history] delete failed: {e}");
        }
    }

    /// Deletes everything and compacts the file, so cleared history isn't left on disk.
    pub fn clear(&self) {
        let db = self.db.lock().unwrap();
        if let Err(e) =
            db.execute_batch("DELETE FROM visits; VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")
        {
            eprintln!("[history] clear failed: {e}");
        }
    }

    pub fn set_title(&self, id: i64, title: &str) {
        let db = self.db.lock().unwrap();
        if let Err(e) = db.execute(
            "UPDATE visits SET title = ?1 WHERE id = ?2",
            params![title, id],
        ) {
            eprintln!("[history] title failed: {e}");
        }
    }

    /// Deletes visits older than `days`; 0 keeps everything.
    pub fn prune(&self, days: u32) {
        if days == 0 {
            return;
        }
        let cutoff = now_ms() - i64::from(days) * 24 * 60 * 60 * 1000;
        let db = self.db.lock().unwrap();
        match db.execute("DELETE FROM visits WHERE time < ?1", params![cutoff]) {
            Ok(n) if n > 0 => println!("[history] pruned {n} visits older than {days} days"),
            Ok(_) => {}
            Err(e) => eprintln!("[history] prune failed: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY_MS: i64 = 24 * 60 * 60 * 1000;

    fn memory() -> History {
        History::init(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn insert_at(history: &History, url: &str, time: i64) {
        let db = history.db.lock().unwrap();
        db.execute(
            "INSERT INTO visits (url, time) VALUES (?1, ?2)",
            params![url, time],
        )
        .unwrap();
    }

    fn urls(history: &History) -> Vec<String> {
        let db = history.db.lock().unwrap();
        let mut stmt = db.prepare("SELECT url FROM visits ORDER BY id").unwrap();
        stmt.query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    #[test]
    fn add_and_set_title() {
        let history = memory();
        let first = history.add("https://example.com/").unwrap();
        let second = history.add("https://github.com/").unwrap();
        history.set_title(first, "Example");

        let db = history.db.lock().unwrap();
        let title = |id: i64| -> String {
            db.query_row("SELECT title FROM visits WHERE id = ?1", [id], |r| r.get(0))
                .unwrap()
        };
        assert_eq!(title(first), "Example");
        assert_eq!(title(second), "");
    }

    #[test]
    fn prune_removes_only_older_visits() {
        let history = memory();
        insert_at(&history, "https://old.example/", now_ms() - 10 * DAY_MS);
        insert_at(&history, "https://new.example/", now_ms() - DAY_MS);

        history.prune(7);

        assert_eq!(urls(&history), ["https://new.example/"]);
    }

    #[test]
    fn prune_zero_keeps_everything() {
        let history = memory();
        insert_at(
            &history,
            "https://ancient.example/",
            now_ms() - 1000 * DAY_MS,
        );

        history.prune(0);

        assert_eq!(urls(&history), ["https://ancient.example/"]);
    }

    fn titled(history: &History, url: &str, title: &str) -> i64 {
        let id = history.add(url).unwrap();
        history.set_title(id, title);
        id
    }

    fn listed(visits: &[Visit]) -> Vec<&str> {
        visits.iter().map(|v| v.url.as_str()).collect()
    }

    #[test]
    fn list_is_newest_first_and_filters_url_and_title() {
        let history = memory();
        titled(&history, "https://github.com/", "GitHub");
        titled(&history, "https://example.com/", "Example Domain");
        titled(&history, "https://news.example/", "Hub of news");

        assert_eq!(
            listed(&history.list("", None, 10)),
            [
                "https://news.example/",
                "https://example.com/",
                "https://github.com/"
            ]
        );
        // "hub" matches github.com by address and "Hub of news" by title, case-insensitively.
        assert_eq!(
            listed(&history.list("hub", None, 10)),
            ["https://news.example/", "https://github.com/"]
        );
    }

    #[test]
    fn list_treats_like_wildcards_as_text() {
        let history = memory();
        titled(&history, "https://a.example/", "100% done");
        titled(&history, "https://b.example/", "100 done");
        titled(&history, "https://c.example/snake_case", "");
        titled(&history, "https://d.example/snakeXcase", "");

        assert_eq!(
            listed(&history.list("100%", None, 10)),
            ["https://a.example/"]
        );
        assert_eq!(
            listed(&history.list("snake_case", None, 10)),
            ["https://c.example/snake_case"]
        );
    }

    #[test]
    fn list_pages_with_the_last_id() {
        let history = memory();
        for i in 0..5 {
            history.add(&format!("https://site{i}.example/")).unwrap();
        }

        let first = history.list("", None, 2);
        let second = history.list("", Some(first.last().unwrap().id), 2);
        let third = history.list("", Some(second.last().unwrap().id), 2);

        assert_eq!(
            listed(&first),
            ["https://site4.example/", "https://site3.example/"]
        );
        assert_eq!(
            listed(&second),
            ["https://site2.example/", "https://site1.example/"]
        );
        assert_eq!(listed(&third), ["https://site0.example/"]);
    }

    #[test]
    fn delete_and_clear() {
        let history = memory();
        let keep = history.add("https://keep.example/").unwrap();
        let gone = history.add("https://gone.example/").unwrap();

        history.delete(gone);
        assert_eq!(urls(&history), ["https://keep.example/"]);
        assert_eq!(history.list("", None, 10)[0].id, keep);

        history.clear();
        assert!(urls(&history).is_empty());
    }

    #[test]
    fn favicon_column_is_added_to_older_databases() {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(
            "CREATE TABLE visits (id INTEGER PRIMARY KEY, url TEXT NOT NULL,
                 title TEXT NOT NULL DEFAULT '', time INTEGER NOT NULL);
             INSERT INTO visits (url, time) VALUES ('https://old.example/', 1);",
        )
        .unwrap();

        let history = History::init(db).unwrap();
        let id = history.list("", None, 1)[0].id;
        history.set_favicon(id, "https://old.example/favicon.ico");

        assert_eq!(
            history.list("", None, 1)[0].favicon,
            "https://old.example/favicon.ico"
        );
    }

    fn suggested(history: &History, query: &str) -> Vec<String> {
        history
            .suggest(query, 10)
            .into_iter()
            .map(|m| m.url)
            .collect()
    }

    #[test]
    fn suggest_puts_host_prefix_matches_first() {
        let history = memory();
        // Visited more often, but "git" is only in the path.
        for _ in 0..5 {
            history.add("https://example.com/git-guide").unwrap();
        }
        history.add("https://github.com/").unwrap();
        history.add("https://www.gitlab.com/").unwrap();

        let urls = suggested(&history, "git");
        assert_eq!(urls.len(), 3);
        assert_eq!(urls[2], "https://example.com/git-guide");
    }

    #[test]
    fn suggest_ranks_by_visits_and_recency() {
        let history = memory();
        for _ in 0..3 {
            insert_at(&history, "https://often.example/", now_ms() - DAY_MS);
        }
        insert_at(&history, "https://once.example/", now_ms() - DAY_MS);
        for _ in 0..3 {
            insert_at(
                &history,
                "https://long-ago.example/",
                now_ms() - 300 * DAY_MS,
            );
        }

        assert_eq!(
            suggested(&history, "example"),
            [
                "https://often.example/",
                "https://once.example/",
                "https://long-ago.example/"
            ]
        );
    }

    #[test]
    fn suggest_gives_one_entry_per_address_with_the_latest_title() {
        let history = memory();
        titled(&history, "https://github.com/", "Old title");
        titled(&history, "https://github.com/", "GitHub");

        let matches = history.suggest("github", 10);
        assert_eq!(matches.len(), 1);
        assert_eq!(matches[0].title, "GitHub");
    }

    #[test]
    fn suggest_matches_titles_and_ignores_empty_queries() {
        let history = memory();
        titled(
            &history,
            "https://www.youtube.com/watch?v=1",
            "Rust in 100 seconds",
        );

        assert_eq!(suggested(&history, "rust").len(), 1);
        assert!(suggested(&history, "").is_empty());
        assert!(suggested(&history, "50%").is_empty());
    }

    #[test]
    fn same_page_ignores_only_the_fragment() {
        assert!(same_page("https://a.com/doc", "https://a.com/doc#part"));
        assert!(same_page("https://a.com/doc#one", "https://a.com/doc#two"));
        assert!(!same_page("https://a.com/doc", "https://a.com/other"));
        assert!(!same_page("https://a.com/doc?q=1", "https://a.com/doc?q=2"));
    }

    #[test]
    fn recordable_is_web_pages_only() {
        assert!(recordable("https://example.com/"));
        assert!(recordable("http://example.com/"));
        assert!(!recordable("about:blank"));
        assert!(!recordable("file:///C:/notes.txt"));
        assert!(!recordable("browser://settings"));
    }
}
