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

/// File name, address, and whether it's one of uBO's lists: those go through uBO's
/// preprocessor (`!#if`, `!#include`) when downloaded, and their scriptlets may use uBO's
/// trusted ones (`trusted-*`).
const LISTS: &[(&str, &str, bool)] = &[
    ("easylist.txt", "https://easylist.to/easylist/easylist.txt", false),
    (
        "easyprivacy.txt",
        "https://easylist.to/easylist/easyprivacy.txt",
        false,
    ),
    // uBlock Origin's own lists, which handle YouTube with scriptlets. Saved preprocessed;
    // "ubo2-" because the earlier "ubo-" files weren't.
    (
        "ubo2-filters.txt",
        "https://ublockorigin.github.io/uAssets/filters/filters.txt",
        true,
    ),
    (
        "ubo2-quick-fixes.txt",
        "https://ublockorigin.github.io/uAssets/filters/quick-fixes.txt",
        true,
    ),
    (
        "ubo2-unbreak.txt",
        "https://ublockorigin.github.io/uAssets/filters/unbreak.txt",
        true,
    ),
    (
        "ubo2-privacy.txt",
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

/// Lists download under the reload lock: a server that stops sending mustn't hold it forever.
static AGENT: LazyLock<ureq::Agent> =
    LazyLock::new(|| ureq::AgentBuilder::new().timeout(Duration::from_secs(60)).build());

fn download(url: &str) -> Option<String> {
    let response = AGENT.get(url).call().ok()?;
    response.into_string().ok()
}

fn is_fresh(path: &Path) -> bool {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < MAX_AGE)
}

/// `!#if` tokens that are true: uBO on desktop Chromium. The other tokens uBO knows are
/// false, unknown `cap_*` ones too; any other unknown token keeps its block, like in uBO.
const TRUE_TOKENS: &[&str] = &["ext_ublock", "env_chromium", "adguard_ext_chromium", "adguard_ext_opera"];
const FALSE_TOKENS: &[&str] = &[
    "ext_ubol",
    "ext_devbuild",
    "env_brave",
    "env_edge",
    "env_firefox",
    "env_legacy",
    "env_mobile",
    "env_mv3",
    "env_safari",
    "false",
    "ext_abp",
    "adguard",
    "adguard_app_android",
    "adguard_app_cli",
    "adguard_app_ios",
    "adguard_app_mac",
    "adguard_app_windows",
    "adguard_ext_android_cb",
    "adguard_ext_chromium_mv3",
    "adguard_ext_edge",
    "adguard_ext_firefox",
    "adguard_ext_safari",
];
/// How deep `!#include`d lists may include others.
const MAX_INCLUDE_DEPTH: usize = 3;

/// One `!#if` token, maybe negated with `!`; None when unknown.
fn eval_token(token: &str) -> Option<bool> {
    let (not, token) = match token.strip_prefix('!') {
        Some(token) => (true, token),
        None => (false, token),
    };
    let state = if TRUE_TOKENS.contains(&token) {
        true
    } else if FALSE_TOKENS.contains(&token) || token.starts_with("cap_") {
        false
    } else {
        return None;
    };
    Some(state != not)
}

/// An `!#if` condition: tokens joined by `&&` / `||`, left to right, maybe in parentheses.
/// None when it has an unknown token or doesn't parse.
fn eval_condition(condition: &str) -> Option<bool> {
    let condition = condition
        .strip_prefix('(')
        .and_then(|c| c.strip_suffix(')'))
        .unwrap_or(condition);
    let mut words = condition.split_whitespace();
    let mut result = eval_token(words.next()?)?;
    while let Some(op) = words.next() {
        let state = eval_token(words.next()?)?;
        result = match op {
            "&&" => result && state,
            "||" => result || state,
            _ => return None,
        };
    }
    Some(result)
}

/// uBO's list preprocessor: drops the `!#if` blocks that don't apply here, then replaces each
/// `!#include name` left with the list `name` next to `url`, preprocessed too. None if an
/// included list couldn't be fetched: half a list is worse than the previous one.
fn preprocess(
    text: &str,
    url: &str,
    fetch: &mut impl FnMut(&str) -> Option<String>,
    depth: usize,
) -> Option<String> {
    // (known, discard) per open `!#if`.
    let mut stack: Vec<(bool, bool)> = Vec::new();
    let mut out = String::with_capacity(text.len());

    for line in text.lines() {
        let directive = line.trim_end();
        let condition = directive
            .strip_prefix("!#if")
            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace));
        if let Some(condition) = condition {
            let result = eval_condition(condition.trim());
            stack.push((result.is_some(), result == Some(false)));
            continue;
        }
        if directive == "!#else" || directive.starts_with("!#else ") {
            if let Some(top) = stack.last_mut() {
                top.1 = !top.1;
            }
            continue;
        }
        if directive == "!#endif" || directive.starts_with("!#endif ") {
            stack.pop();
            continue;
        }
        if stack.iter().any(|&(known, discard)| known && discard) {
            continue;
        }

        let include = directive
            .strip_prefix("!#include ")
            .and_then(|rest| rest.split_whitespace().next());
        if let Some(name) = include {
            // uBO only includes lists next to this one.
            let base = url.rfind('/').map(|i| &url[..=i]);
            if name.contains("://") || name.contains("..") || depth >= MAX_INCLUDE_DEPTH {
                continue;
            }
            let Some(base) = base else { continue };
            let sub_url = format!("{base}{name}");
            let sub = fetch(&sub_url)?;
            out += &preprocess(&sub, &sub_url, fetch, depth + 1)?;
            continue;
        }

        out += line;
        out.push('\n');
    }
    Some(out)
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

/// Which lists `load_filters` downloads before parsing.
#[derive(Clone, Copy, PartialEq)]
pub enum Downloads {
    /// Only what's on disk.
    None,
    Stale,
    All,
}

/// Background thread: downloads lists as `downloads` says and parses what's on disk,
/// with the scriptlets from the bundled `scriptlets` file.
pub fn load_filters(dir: PathBuf, scriptlets: &Path, downloads: Downloads) -> Loaded {
    let _ = fs::create_dir_all(&dir);
    let mut set = FilterSet::new(false);
    let mut lists = 0;
    let mut downloaded = 0;
    let mut failed = 0;

    for (name, url, ubo) in LISTS {
        let path = dir.join(name);
        let download_it = match downloads {
            Downloads::None => false,
            Downloads::Stale => !is_fresh(&path),
            Downloads::All => true,
        };
        if download_it {
            let text = download(url).and_then(|text| match ubo {
                true => preprocess(&text, url, &mut |url| download(url), 0),
                false => Some(text),
            });
            match text {
                Some(text) => {
                    let _ = fs::write(&path, text);
                    downloaded += 1;
                }
                None => failed += 1,
            }
        }
        if let Ok(text) = fs::read_to_string(&path) {
            let _ = set.add_filter_list(text, parse_options(*ubo));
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

/// The page a request belongs to, for `should_block`: the tab's page (`source`), except for
/// the request that loads the page a navigation is going to (`navigating`), which belongs
/// to that page. The tab only reports the new page once it has loaded. The request has no
/// `#fragment`, the navigation can.
pub fn request_page<'a>(uri: &'a str, request_type: &str, navigating: &str, source: &'a str) -> &'a str {
    let target = navigating.split('#').next().unwrap_or(navigating);
    if request_type == "document" && uri == target {
        uri
    } else {
        source
    }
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

    fn prep(text: &str) -> String {
        preprocess(text, "https://lists.example/f/main.txt", &mut |_| None, 0).unwrap()
    }

    #[test]
    fn if_blocks_follow_desktop_chromium() {
        let list = "a\n!#if env_firefox\nfirefox\n!#else\nnot-firefox\n!#endif\n!#if env_chromium\nchromium\n!#endif\nb\n";
        assert_eq!(prep(list), "a\nnot-firefox\nchromium\nb\n");
    }

    #[test]
    fn if_blocks_nest_and_negate() {
        let list = "!#if !env_mobile\ndesktop\n!#if env_safari\nsafari\n!#endif\n!#endif\n!#if env_mobile\n!#if env_chromium\nmobile-chromium\n!#endif\n!#endif\n";
        assert_eq!(prep(list), "desktop\n");
    }

    #[test]
    fn if_conditions_combine_left_to_right() {
        assert_eq!(eval_condition("env_chromium && env_mobile"), Some(false));
        assert_eq!(eval_condition("env_firefox || ext_ublock"), Some(true));
        assert_eq!(eval_condition("(env_chromium)"), Some(true));
        assert_eq!(eval_condition("&& env_chromium"), None);
        assert_eq!(eval_condition("env_chromium env_firefox"), None);
        assert_eq!(eval_condition(""), None);
    }

    #[test]
    fn unknown_tokens_keep_their_block_except_capabilities() {
        assert_eq!(prep("!#if env_unknown\nkept\n!#else\nalso-kept\n!#endif\n"), "kept\nalso-kept\n");
        assert_eq!(prep("!#if cap_new_thing\ndropped\n!#endif\n"), "");
        assert_eq!(prep("!#if cap_html_filtering\ndropped\n!#endif\n"), "");
    }

    #[test]
    fn includes_are_fetched_next_to_the_list_unless_dropped() {
        let mut fetched = Vec::new();
        let mut fetch = |url: &str| {
            fetched.push(url.to_string());
            match url {
                "https://lists.example/f/general.txt" => {
                    Some("general\n!#if env_firefox\nfirefox\n!#endif\n!#include nested.txt\n".to_string())
                }
                "https://lists.example/f/nested.txt" => Some("nested\n".to_string()),
                _ => None,
            }
        };
        let list = "top\n!#include general.txt\n!#if env_mobile\n!#include mobile.txt\n!#endif\n!#include https://other.example/x.txt\n!#include ../up.txt\nend\n";
        let out = preprocess(list, "https://lists.example/f/main.txt", &mut fetch, 0).unwrap();
        assert_eq!(out, "top\ngeneral\nnested\nend\n");
        assert_eq!(
            fetched,
            ["https://lists.example/f/general.txt", "https://lists.example/f/nested.txt"]
        );
    }

    #[test]
    fn a_failed_include_fails_the_list() {
        let out = preprocess("a\n!#include gone.txt\n", "https://lists.example/main.txt", &mut |_| None, 0);
        assert_eq!(out, None);
    }

    #[test]
    fn includes_stop_at_the_depth_limit() {
        let mut fetch = |_: &str| Some("x\n!#include self.txt\n".to_string());
        let out = preprocess("!#include self.txt\n", "https://lists.example/main.txt", &mut fetch, 0).unwrap();
        assert_eq!(out, "x\nx\nx\n");
    }

    #[test]
    fn a_page_load_belongs_to_the_page_it_loads() {
        let (old, new) = ("https://a.example/", "https://b.example/page");
        assert_eq!(request_page(new, "document", new, old), new);
        let fragment = format!("{new}#top");
        assert_eq!(request_page(new, "document", &fragment, old), new);
        // A frame, or another document, still belongs to the tab's page.
        assert_eq!(request_page("https://c.example/frame", "document", new, old), old);
        assert_eq!(request_page(new, "script", new, old), old);
    }

    /// uBO's real lists, from the network: `cargo test -- --ignored real_ubo_lists`.
    #[test]
    #[ignore]
    fn real_ubo_lists_preprocess() {
        let url = "https://ublockorigin.github.io/uAssets/filters/filters.txt";
        let raw = download(url).unwrap();
        let out = preprocess(&raw, url, &mut |url| download(url), 0).unwrap();
        let general = download("https://ublockorigin.github.io/uAssets/filters/filters-general.txt").unwrap();
        let rule = general
            .lines()
            .find(|l| !l.is_empty() && !l.starts_with('!') && !l.starts_with('['))
            .unwrap();
        assert!(out.contains(rule), "filters-general.txt's rules are in: {rule}");
        assert!(!out.lines().any(|l| l.starts_with("!#")));
        // Firefox's side of `!#if env_firefox` is left out.
        let firefox: Vec<&str> = raw
            .split("!#if env_firefox")
            .skip(1)
            .filter_map(|block| block.split("!#endif").next())
            .filter(|block| !block.contains("!#if") && !block.contains("!#else"))
            .flat_map(|block| block.lines())
            .filter(|l| !l.is_empty() && !l.starts_with('!'))
            .collect();
        assert!(!firefox.is_empty());
        let in_out = firefox.iter().filter(|l| out.lines().any(|o| o == **l)).count();
        println!(
            "raw {} lines, preprocessed {} lines; {} of {} Firefox-only rules also outside their block",
            raw.lines().count(),
            out.lines().count(),
            in_out,
            firefox.len()
        );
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
