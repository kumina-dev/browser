//! Per-tab count of requests still waiting for a response, for the toolbar's activity dot.
//! WebView2 reports requests and responses but not failures, so unanswered requests expire.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, Once};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Manager};

use crate::update_tab;

const TIMEOUT: Duration = Duration::from_secs(10);
const SWEEP_EVERY: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Tab {
    /// (uri, started). A response removes the first entry with its uri.
    pending: Vec<(String, Instant)>,
    /// Last value sent to the UI.
    busy: bool,
}

impl Tab {
    /// Drops expired requests; returns the new busy state if it changed.
    fn refresh(&mut self) -> Option<bool> {
        let now = Instant::now();
        self.pending.retain(|(_, started)| now - *started < TIMEOUT);
        let busy = !self.pending.is_empty();
        (busy != self.busy).then(|| {
            self.busy = busy;
            busy
        })
    }
}

static TABS: LazyLock<Mutex<HashMap<String, Tab>>> = LazyLock::new(Default::default);
static SWEEPER: Once = Once::new();

/// Runs `f` on the tab's entry and tells the UI if its busy state changed.
fn with_tab(app: &AppHandle, id: &str, f: impl FnOnce(&mut Tab)) {
    let changed = {
        let mut tabs = TABS.lock().unwrap();
        let tab = tabs.entry(id.to_string()).or_default();
        f(tab);
        tab.refresh()
    };
    if let Some(busy) = changed {
        update_tab(app, id, |t| t.network = busy);
    }
}

pub fn started(app: &AppHandle, id: &str, uri: String) {
    start_sweeper(app);
    with_tab(app, id, |t| t.pending.push((uri, Instant::now())));
}

pub fn finished(app: &AppHandle, id: &str, uri: &str) {
    with_tab(app, id, |t| {
        if let Some(i) = t.pending.iter().position(|(u, _)| u == uri) {
            t.pending.remove(i);
        }
    });
}

/// A new navigation: the old page's requests won't be answered.
pub fn reset(app: &AppHandle, id: &str) {
    with_tab(app, id, |t| t.pending.clear());
}

/// Expires unanswered requests even when no new events arrive, and forgets closed tabs.
fn start_sweeper(app: &AppHandle) {
    SWEEPER.call_once(|| {
        let app = app.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(SWEEP_EVERY);
                let changed: Vec<(String, bool)> = {
                    let mut tabs = TABS.lock().unwrap();
                    tabs.retain(|id, _| app.get_webview(id).is_some());
                    tabs.iter_mut()
                        .filter_map(|(id, tab)| tab.refresh().map(|busy| (id.clone(), busy)))
                        .collect()
                };
                for (id, busy) in changed {
                    update_tab(&app, &id, |t| t.network = busy);
                }
            }
        });
    });
}
