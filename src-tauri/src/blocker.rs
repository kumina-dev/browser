use std::{
    cell::RefCell,
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
    sync::{
        LazyLock, RwLock,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use adblock::{
    Engine, FilterSet,
    lists::ParseOptions,
    request::Request,
    resources::{PermissionMask, Resource},
};
use serde::Serialize;

/// File name, address, and whether its scriptlets may use uBO's trusted ones (`trusted-*`).
const LISTS: &[(&str, &str, bool)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt", false),
    (
        "easyprivacy.txt",
        "https://easylist.to/easylist/easyprivacy.txt",
        false,
    ),
    // uBlock Origin's own lists, which handle YouTube with scriptlets.
    (
        "ubo-filters.txt",
        "https://ublockorigin.github.io/uAssets/filters/filters.txt",
        true,
    ),
    (
        "ubo-quick-fixes.txt",
        "https://ublockorigin.github.io/uAssets/filters/quick-fixes.txt",
        true,
    ),
    (
        "ubo-unbreak.txt",
        "https://ublockorigin.github.io/uAssets/filters/unbreak.txt",
        true,
    ),
    (
        "ubo-privacy.txt",
        "https://ublockorigin.github.io/uAssets/filters/privacy.txt",
        true,
    ),
];
/// YouTube changes often, and uBO's lists follow it.
const MAX_AGE: Duration = Duration::from_secs(24 * 60 * 60);
/// The `permission` scripts/ubo-scriptlets.mjs gives uBO's `requiresTrust` scriptlets.
const TRUSTED: PermissionMask = PermissionMask::from_bits(1);

static ENABLED: AtomicBool = AtomicBool::new(true);
/// Hosts where it's off (the `adblockOff` setting), matched against the tab's page.
static OFF: LazyLock<RwLock<HashSet<String>>> = LazyLock::new(Default::default);

thread_local! {
    static ENGINE: RefCell<Option<Engine>> = RefCell::new(None);
}

pub fn set_enabled(on: bool) {
    ENABLED.store(on, Ordering::Relaxed);
}

pub fn set_off(hosts: &[String]) {
    *OFF.write().unwrap() = hosts.iter().cloned().collect();
}

/// On, and not turned off for `page`'s site.
fn enabled(page: &str) -> bool {
    ENABLED.load(Ordering::Relaxed)
        && crate::zoom::host(page).is_none_or(|host| !OFF.read().unwrap().contains(&host))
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
    pub scriptlets: Vec<Resource>,
    pub lists: usize,
    pub downloaded: usize,
    pub failed: usize,
}

fn parse_options(trusted: bool) -> ParseOptions {
    ParseOptions {
        permissions: if trusted { TRUSTED } else { PermissionMask::default() },
        ..ParseOptions::default()
    }
}

/// Background thread: downloads stale lists (or all with `force`) and parses what's on disk,
/// with the scriptlets from the bundled `scriptlets` file.
pub fn load_filters(dir: PathBuf, scriptlets: &Path, force: bool) -> Loaded {
    let _ = fs::create_dir_all(&dir);
    let mut set = FilterSet::new(false);
    let mut lists = 0;
    let mut downloaded = 0;
    let mut failed = 0;

    for (name, url, trusted) in LISTS {
        let path = dir.join(name);
        if force || !is_fresh(&path) {
            match download(url) {
                Some(text) => {
                    let _ = fs::write(&path, text);
                    downloaded += 1;
                }
                None => failed += 1,
            }
        }
        if let Ok(text) = fs::read_to_string(&path) {
            let _ = set.add_filter_list(text, parse_options(*trusted));
            lists += 1;
        }
    }

    let scriptlets = fs::read_to_string(scriptlets)
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();

    Loaded {
        set,
        scriptlets,
        lists,
        downloaded,
        failed,
    }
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
        .filter_map(|(name, ..)| fs::metadata(dir.join(name)).and_then(|m| m.modified()).ok())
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

fn engine(set: FilterSet, scriptlets: Vec<Resource>) -> Engine {
    let mut engine = Engine::new_with_filter_set(set);
    engine.use_resources(scriptlets);
    engine
}

/// Main thread only: Engine is !Send.
pub fn install(set: FilterSet, scriptlets: Vec<Resource>) {
    let engine = engine(set, scriptlets);
    ENGINE.with(|e| *e.borrow_mut() = Some(engine));
}

/// `source_url` is the tab's page.
pub fn should_block(url: &str, source_url: &str, request_type: &str) -> bool {
    if !enabled(source_url) {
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

/// The scriptlets (`+js(...)` rules) for `url`'s page, ready to run at document start, or
/// `None` without any. They run in the top frame of that host only, and in one scope with
/// the `scriptletGlobals` uBO's scriptlets share.
pub fn page_script(url: &str) -> Option<String> {
    if !enabled(url) {
        return None;
    }
    let host = crate::zoom::host(url)?;
    let script = ENGINE.with(|e| {
        let engine = e.borrow();
        engine.as_ref().map(|engine| engine.url_cosmetic_resources(url).injected_script)
    })?;
    if script.is_empty() {
        return None;
    }
    let host = serde_json::to_string(&host).ok()?;
    Some(format!(
        "(() => {{\nif (window.top !== window || location.hostname !== {host}) return;\nconst scriptletGlobals = {{}};\n{script}\n}})();"
    ))
}

pub fn cosmetic_selectors(
    url: &str,
    classes: &[String],
    ids: &[String],
    first: bool,
) -> Vec<String> {
    if !enabled(url) {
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

#[cfg(test)]
mod tests {
    use super::*;

    const YOUTUBE: &str = "https://www.youtube.com/watch?v=x";

    fn scriptlets() -> Vec<Resource> {
        serde_json::from_str(include_str!("../resources/ubo-scriptlets.json")).unwrap()
    }

    fn engine_with(list: &str, trusted: bool) -> Engine {
        let mut set = FilterSet::new(false);
        set.add_filter_list(list.to_string(), parse_options(trusted));
        engine(set, scriptlets())
    }

    #[test]
    fn injects_ubo_scriptlets() {
        let engine = engine_with(
            "youtube.com##+js(json-prune, playerResponse.adPlacements)",
            false,
        );
        let script = engine.url_cosmetic_resources(YOUTUBE).injected_script;
        assert!(script.contains("function jsonPrune("));
        assert!(script.contains("playerResponse.adPlacements"));
    }

    #[test]
    fn trusted_scriptlets_need_a_trusted_list() {
        let rule = "youtube.com##+js(trusted-rpnt, script, foo, bar)";
        let untrusted = engine_with(rule, false);
        assert!(untrusted.url_cosmetic_resources(YOUTUBE).injected_script.is_empty());
        let trusted = engine_with(rule, true);
        assert!(trusted.url_cosmetic_resources(YOUTUBE).injected_script.contains("foo"));
    }

    /// One test: the engine and the off list are per thread and global.
    #[test]
    fn page_script_and_off_sites() {
        let mut set = FilterSet::new(false);
        set.add_filter_list(
            "||ads.example^\nyoutube.com##+js(json-prune, playerResponse.adPlacements)".to_string(),
            parse_options(false),
        );
        install(set, scriptlets());

        let script = page_script(YOUTUBE).unwrap();
        assert!(script.contains(r#"location.hostname !== "www.youtube.com""#));
        assert!(script.contains("const scriptletGlobals = {};"));
        assert!(script.contains("function jsonPrune("));
        assert_eq!(page_script("https://example.com/"), None);

        set_off(&["www.youtube.com".to_string()]);
        assert_eq!(page_script(YOUTUBE), None);
        assert!(!should_block("https://ads.example/a.js", YOUTUBE, "script"));
        assert!(should_block("https://ads.example/a.js", "https://news.example/", "script"));
        set_off(&[]);
        assert!(page_script(YOUTUBE).is_some());
    }

    #[test]
    fn no_scriptlets_elsewhere() {
        let engine = engine_with(
            "youtube.com##+js(json-prune, playerResponse.adPlacements)",
            false,
        );
        let script = engine.url_cosmetic_resources("https://example.com/").injected_script;
        assert!(script.is_empty());
    }
}
