use std::{cell::RefCell, fs, path::Path, path::PathBuf, time::Duration};

use adblock::{Engine, FilterSet, lists::ParseOptions, request::Request};

const LISTS: &[(&str, &str)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt"),
    (
        "easyprivacy.txt",
        "https://easylist.to/easylist/easyprivacy.txt",
    ),
];
const MAX_AGE: Duration = Duration::from_secs(4 * 24 * 60 * 60);

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = RefCell::new(None);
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

/// Background thread: refreshes stale lists and parses them.
pub fn load_filters(dir: PathBuf) -> (FilterSet, usize) {
    let _ = fs::create_dir_all(&dir);
    let mut set = FilterSet::new(false);
    let mut loaded = 0;

    for (name, url) in LISTS {
        let path = dir.join(name);
        if !is_fresh(&path) {
            if let Some(text) = download(url) {
                let _ = fs::write(&path, text);
            }
        }
        if let Ok(text) = fs::read_to_string(&path) {
            let _ = set.add_filter_list(text, ParseOptions::default());
            loaded += 1;
        }
    }

    (set, loaded)
}

/// Main thread only: Engine is !Send.
pub fn install(set: FilterSet) {
    let engine = Engine::new_with_filter_set(set);
    ENGINE.with(|e| *e.borrow_mut() = Some(engine));
}

pub fn should_block(url: &str, source_url: &str, request_type: &str) -> bool {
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
