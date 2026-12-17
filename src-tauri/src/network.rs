//! Per-tab count of requests still waiting for a response, for the toolbar's activity dot.
//! WebView2 reports requests and responses but not failures, so unanswered requests expire.
//! Also counts the requests ad blocking blocked on the tab's page, for its popup.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex, Once};
use std::time::{Duration, Instant};

use tauri::{AppHandle, Emitter, Manager};

use crate::update_tab;

const TIMEOUT: Duration = Duration::from_secs(10);
const SWEEP_EVERY: Duration = Duration::from_secs(1);

#[derive(Default)]
struct Tab {
    /// (uri, started). A response removes the first entry with its uri.
    pending: Vec<(String, Instant)>,
    /// Last value sent to the UI.
    busy: bool,
    /// Blocked on this page, and the last count sent to the ad blocking popup.
    blocked: u32,
    blocked_sent: u32,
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

pub fn blocked(app: &AppHandle, id: &str) {
    start_sweeper(app);
    TABS.lock().unwrap().entry(id.to_string()).or_default().blocked += 1;
}

pub fn blocked_count(id: &str) -> u32 {
    TABS.lock().unwrap().get(id).map_or(0, |t| t.blocked)
}

/// A new navigation: the old page's requests won't be answered.
pub fn reset(app: &AppHandle, id: &str) {
    with_tab(app, id, |t| t.pending.clear());
}

/// A new page is showing: count its blocked requests from 0. Not when its navigation
/// starts: a download or a cancelled navigation leaves the page as it was.
pub fn new_page(id: &str) {
    if let Some(tab) = TABS.lock().unwrap().get_mut(id) {
        tab.blocked = 0;
    }
}

#[derive(Clone, serde::Serialize)]
pub struct Blocked {
    pub tab: String,
    pub count: u32,
}

/// Expires unanswered requests even when no new events arrive, forgets closed tabs, and
/// sends changed blocked counts to the popup (`adblock-blocked`), at most once a second.
fn start_sweeper(app: &AppHandle) {
    SWEEPER.call_once(|| {
        let app = app.clone();
        std::thread::spawn(move || {
            loop {
                std::thread::sleep(SWEEP_EVERY);
                let (changed, blocked): (Vec<(String, bool)>, Vec<Blocked>) = {
                    let mut tabs = TABS.lock().unwrap();
                    tabs.retain(|id, _| app.get_webview(id).is_some());
                    let changed = tabs
                        .iter_mut()
                        .filter_map(|(id, tab)| tab.refresh().map(|busy| (id.clone(), busy)))
                        .collect();
                    let blocked = tabs
                        .iter_mut()
                        .filter(|(_, tab)| tab.blocked != tab.blocked_sent)
                        .map(|(id, tab)| {
                            tab.blocked_sent = tab.blocked;
                            Blocked {
                                tab: id.clone(),
                                count: tab.blocked,
                            }
                        })
                        .collect();
                    (changed, blocked)
                };
                for (id, busy) in changed {
                    update_tab(&app, &id, |t| t.network = busy);
                }
                for blocked in blocked {
                    let _ = app.emit_to(crate::EXT_POPUP, "adblock-blocked", blocked);
                }
            }
        });
    });
}
