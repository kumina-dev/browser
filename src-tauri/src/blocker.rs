use std::{
    cell::RefCell,
    fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use adblock::{Engine, FilterSet, lists::ParseOptions, request::Request};
use serde::Serialize;

const LISTS: &[(&str, &str)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    (
        "easyprivacy.txt",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
];
const MAX_AGE: Duration = Duration::from_secs(4 * 24 * 60 * 60);

static ENABLED: AtomicBool = AtomicBool::new(true);

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = RefCell::new(None);
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

fn enabled() -> bool {
    ENABLED.load(Ordering::Relaxed)
}

fn download(url: &str) -> Option<String> {
    let response = ureq::get(url).call().ok()?;
    response.into_string().ok()
}

fn is_fresh(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < MAX_AGE)
}

pub struct Loaded {
    pub set: FilterSet,
    pub lists: usize,
    pub failed: usize,
}

/// Background thread: downloads stale lists (or all with `force`) and parses what's on disk.
pub fn load_filters(dir: PathBuf, force: bool) -> Loaded {
    let _ = fs::create_dir_all(&dir);
    let mut set = FilterSet::new(false);
    let mut lists = 0;
    let mut failed = 0;

    for (name, url) in LISTS {
        let path = dir.join(name);
        if force || !is_fresh(&path) {
            match download(url) {
                Some(text) => {
                    let _ = fs::write(&path, text);
                }
                None => failed += 1,
            }
        }
        if let Ok(text) = fs::read_to_string(&path) {
            let _ = set.add_filter_list(text, ParseOptions::default());
            lists += 1;
        }
    }

    Loaded { set, lists, failed }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FilterStatus {
    pub lists: usize,
    /// Unix ms of the oldest list on disk.
    pub updated_at: Option<u64>,
}

pub fn filter_status(dir: &Path) -> FilterStatus {
    let times: Vec<SystemTime> = LISTS
        .iter()
        .filter_map(|(name, _)| fs::metadata(dir.join(name)).and_then(|m| m.modified()).ok())
        .collect();
    FilterStatus {
        lists: times.len(),
        updated_at: times
            .iter()
            .min()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_millis() as u64),
    }
}

/// Main thread only: Engine is !Send.
pub fn install(set: FilterSet) {
    let engine = Engine::new_with_filter_set(set);
    ENGINE.with(|e| *e.borrow_mut() = Some(engine));
}

pub fn should_block(url: &str, source_url: &str, request_type: &str) -> bool {
    if !enabled() {
        return false;
    }
    ENGINE.with(|e| {
        let engine = e.borrow();
        let Some(engine) = engine.as_ref() else {
            return false;
        };
        let Ok(request) = Request::new(url, source_url, request_type, "GET") else {
            return false;
        };
        let result = engine.check_network_request(&request);
        result.should_block()
    })
}

pub fn cosmetic_selectors(
    url: &str,
    classes: &[String],
    ids: &[String],
    first: bool,
) -> Vec<String> {
    if !enabled() {
        return Vec::new();
    }
    ENGINE.with(|e| {
        let engine = e.borrow();
        let Some(engine) = engine.as_ref() else {
            return Vec::new();
        };

        let resources = engine.url_cosmetic_resources(url);
        let mut selectors: Vec<String> = Vec::new();

        if first {
            selectors.extend(resources.hide_selectors.iter().cloned());
        }
        if !resources.generichide && (!classes.is_empty() || !ids.is_empty()) {
            selectors.extend(engine.hidden_class_id_selectors(classes, ids, &resources.exceptions));
        }
        selectors
    })
}
