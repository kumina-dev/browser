mod blocker;
mod bookmarks;
mod extensions;
mod history;
#[cfg(windows)]
mod native;
mod network;
mod session;
mod settings;
mod suggest;
mod zoom;

use std::sync::Mutex;

use serde::Serialize;
use session::{Session, SessionStore, SessionTab};
use settings::{Settings, SettingsStore, engine_urls};
use tauri::{
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize,
    Theme, Url, Webview, WebviewUrl, Window, WindowEvent,
    webview::WebviewBuilder,
    window::{Color, WindowBuilder},
};
use tauri_plugin_opener::OpenerExt;
use tauri_plugin_updater::{Update, UpdaterExt};
use tauri_plugin_window_state::{AppHandleExt, StateFlags, WindowExt, DEFAULT_FILENAME};
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment;

/// Tab bar and toolbar; must match App.css.
const UI_HEIGHT: f64 = 76.0;
/// The bookmarks bar under the toolbar, when the setting is on; must match App.css.
const BOOKMARKS_BAR_HEIGHT: f64 = 28.0;
const COSMETIC_JS: &str = include_str!("cosmetic.js");
const LINKS_JS: &str = include_str!("links.js");

// ---------- State ----------

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TabInfo {
    id: String,
    url: String,
    title: String,
    loading: bool,
    /// Favicon URL from WebView2; empty until the page reports one.
    favicon: String,
    /// Requests still waiting for a response (see network.rs). Not saved.
    network: bool,
    can_go_back: bool,
    can_go_forward: bool,
    /// 1.0 = 100 %. Saved per site in zoom.json, not with the session.
    zoom: f64,
    /// Open find box for this tab; None when closed.
    find: Option<FindState>,
    /// History row of the page this tab is on, so its title can be filled in.
    #[serde(skip)]
    visit: Option<(i64, String)>,
    #[serde(skip)]
    cross: Crossing,
}

/// Back/forward over the line between internal pages and websites, which live in
/// different webviews (see `cross`). Not saved.
#[derive(Clone, Default)]
struct Crossing {
    /// Where Back goes once the webview has no history of its own left.
    back_to: Option<String>,
    forward_to: Option<String>,
    /// The webview's own history.
    can_go_back: bool,
    can_go_forward: bool,
    /// Just made by `cross`: its first page load keeps `forward_to`.
    fresh: bool,
}

impl TabInfo {
    fn refresh_history(&mut self) {
        self.can_go_back = self.cross.can_go_back || self.cross.back_to.is_some();
        self.can_go_forward = self.cross.can_go_forward || self.cross.forward_to.is_some();
    }
}

#[derive(Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
struct FindState {
    term: String,
    /// As WebView2 reports them; `active` is -1 when there's no current match.
    matches: i32,
    active: i32,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TabsSnapshot {
    tabs: Vec<TabInfo>,
    active_id: Option<String>,
}

struct ClosedTab {
    url: String,
    index: usize,
}

const MAX_CLOSED: usize = 25;

#[derive(Default)]
struct Tabs {
    list: Vec<TabInfo>,
    active: Option<String>,
    next_id: u32,
    /// Most recently closed last.
    closed: Vec<ClosedTab>,
}

type TabsState = Mutex<Tabs>;

fn snapshot(app: &AppHandle) -> TabsSnapshot {
    let state = app.state::<TabsState>();
    let tabs = state.lock().unwrap();
    let snap = TabsSnapshot {
        tabs: tabs.list.clone(),
        active_id: tabs.active.clone(),
    };
    snap
}

fn emit_tabs(app: &AppHandle) {
    let snap = snapshot(app);
    save_session(app, &snap);
    sync_find(app, &snap);
    let _ = app.emit_to("ui", "tabs-changed", snap);
}

fn save_session(app: &AppHandle, snap: &TabsSnapshot) {
    let active = snap
        .active_id
        .as_ref()
        .and_then(|a| snap.tabs.iter().position(|t| &t.id == a))
        .unwrap_or(0);
    let tabs = snap
        .tabs
        .iter()
        .map(|t| SessionTab {
            url: t.url.clone(),
            title: t.title.clone(),
            favicon: t.favicon.clone(),
        })
        .collect();
    app.state::<SessionStore>().save(&Session { tabs, active });
}

fn update_tab(app: &AppHandle, id: &str, f: impl FnOnce(&mut TabInfo)) {
    let found = {
        let state = app.state::<TabsState>();
        let mut tabs = state.lock().unwrap();
        let tab = tabs.list.iter_mut().find(|t| t.id == id);
        let found = tab.is_some();
        if let Some(tab) = tab {
            f(tab);
        }
        found
    };
    if found {
        emit_tabs(app);
    }
}

fn active_id(app: &AppHandle) -> Option<String> {
    let state = app.state::<TabsState>();
    let active = state.lock().unwrap().active.clone();
    active
}

fn active_tab(app: &AppHandle) -> Result<Webview, String> {
    let id = active_id(app).ok_or("no active tab")?;
    app.get_webview(&id)
        .ok_or_else(|| "active tab not found".to_string())
}

fn search_engine(app: &AppHandle) -> (&'static str, &'static str) {
    let id = app.state::<SettingsStore>().get().search_engine;
    engine_urls(&id)
}

fn filters_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_data_dir()
        .map(|d| d.join("filters"))
        .map_err(|e| e.to_string())
}

/// uBO's scriptlets, bundled (scripts/ubo-scriptlets.mjs).
fn scriptlets_path(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .resolve("resources/ubo-scriptlets.json", tauri::path::BaseDirectory::Resource)
        .map_err(|e| e.to_string())
}

/// Held while the filter lists load: two loads would write and read the same files.
static RELOADING: Mutex<()> = Mutex::new(());

/// Worker thread, at startup: the lists already on disk, without downloading, or None if
/// there are none yet.
fn filters_on_disk(app: &AppHandle) -> Option<blocker::Loaded> {
    let _one = RELOADING.lock().unwrap_or_else(|e| e.into_inner());
    let (dir, scriptlets) = (filters_dir(app).ok()?, scriptlets_path(app).ok()?);
    let loaded = blocker::load_filters(dir, &scriptlets, blocker::Downloads::None);
    (loaded.lists > 0).then_some(loaded)
}

/// Worker thread: loads the filter lists, downloading as `downloads` says, and installs them
/// on the main thread, where the engine lives. With `only_if_new` nothing is installed
/// unless a list was downloaded. Returns how many lists failed to download.
fn reload_filters(
    app: &AppHandle,
    downloads: blocker::Downloads,
    only_if_new: bool,
) -> Result<usize, String> {
    let _one = RELOADING.lock().unwrap_or_else(|e| e.into_inner());
    let loaded = blocker::load_filters(filters_dir(app)?, &scriptlets_path(app)?, downloads);
    if loaded.lists > 0 && !(only_if_new && loaded.downloaded == 0) {
        let (set, scriptlets) = (loaded.set, loaded.scriptlets);
        app.run_on_main_thread(move || blocker::install(set, scriptlets))
            .map_err(|e| e.to_string())?;
    }
    Ok(loaded.failed)
}

// ---------- Layout ----------

/// Height of the `ui` webview in logical pixels: where pages start.
fn ui_height(app: &AppHandle) -> f64 {
    if app.state::<SettingsStore>().get().bookmarks_bar {
        UI_HEIGHT + BOOKMARKS_BAR_HEIGHT
    } else {
        UI_HEIGHT
    }
}

fn content_bounds(window: &Window) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let size = window.inner_size().unwrap_or(PhysicalSize::new(1280, 800));
    let scale = window.scale_factor().unwrap_or(1.0);
    let ui_h = (ui_height(window.app_handle()) * scale) as u32;
    (
        PhysicalPosition::new(0, ui_h as i32),
        PhysicalSize::new(size.width, size.height.saturating_sub(ui_h)),
    )
}

fn layout(app: &AppHandle) {
    hide_suggest(app);
    close_ext_popup(app, false);
    let Some(window) = app.get_window("main") else {
        return;
    };
    let (pos, size) = content_bounds(&window);

    if let Some(ui) = app.get_webview("ui") {
        let _ = ui.set_size(PhysicalSize::new(size.width, pos.y as u32));
    }
    if let Some(find) = app.get_webview("find") {
        let (find_pos, find_size) = find_bounds(&window);
        let _ = find.set_position(find_pos);
        let _ = find.set_size(find_size);
    }

    let ids: Vec<String> = {
        let state = app.state::<TabsState>();
        let tabs = state.lock().unwrap();
        let ids = tabs.list.iter().map(|t| t.id.clone()).collect();
        ids
    };
    for id in ids {
        if let Some(tab) = app.get_webview(&id) {
            let _ = tab.set_position(pos);
            let _ = tab.set_size(size);
        }
    }
}

// ---------- Tabs ----------

/// Adds a tab to the list without a webview. It gets one on first activation.
fn add_tab_entry(app: &AppHandle, url: String, title: String, favicon: String) -> String {
    let state = app.state::<TabsState>();
    let mut tabs = state.lock().unwrap();
    tabs.next_id += 1;
    let id = format!("tab-{}", tabs.next_id);
    tabs.list.push(tab_info(id.clone(), url, title, favicon));
    id
}

fn tab_info(id: String, url: String, title: String, favicon: String) -> TabInfo {
    TabInfo {
        id,
        url,
        title,
        loading: false,
        favicon,
        network: false,
        can_go_back: false,
        can_go_forward: false,
        zoom: 1.0,
        find: None,
        visit: None,
        cross: Crossing::default(),
    }
}

/// A hidden blank web tab kept ready for the next new window (native::install_popups).
/// An extension's `tabs.create` blocks creating any webview until its window exists, so
/// that window has to exist beforehand. It isn't in the tab list until it's handed over.
fn prepare_spare(app: &AppHandle) {
    let id = {
        let state = app.state::<TabsState>();
        let mut tabs = state.lock().unwrap();
        tabs.next_id += 1;
        format!("tab-{}", tabs.next_id)
    };
    let blank: Url = "about:blank".parse().expect("valid URL");
    if let Err(e) = create_webview(app, &id, WebviewUrl::External(blank), None) {
        eprintln!("[tabs] could not prepare a spare tab: {e}");
        return;
    }
    if let Some(wv) = app.get_webview(&id) {
        let _ = wv.hide();
        native::keep_spare(&wv, app.clone());
    }
}

/// The spare became a page's new window: list it as a tab and show it.
fn adopt_spare(app: &AppHandle, id: &str) {
    {
        let state = app.state::<TabsState>();
        let mut tabs = state.lock().unwrap();
        let blank = "about:blank".to_string();
        let tab = tab_info(id.to_string(), blank, String::new(), String::new());
        tabs.list.push(tab);
    }
    activate(app, id);
    // WebView2 resizes a webview when it becomes a page's new window.
    layout(app);
}

/// Background tabs load right away but stay hidden, and focus stays where it was.
fn create_tab(app: &AppHandle, target: WebviewUrl, background: bool) -> Result<String, String> {
    let initial_url = match &target {
        WebviewUrl::External(u) => u.to_string(),
        WebviewUrl::App(p) => format!("browser://{}", p.with_extension("").display()),
        _ => String::new(),
    };
    let id = add_tab_entry(app, initial_url, String::new(), String::new());

    if let Err(e) = create_webview(app, &id, target, None) {
        let state = app.state::<TabsState>();
        state.lock().unwrap().list.retain(|t| t.id != id);
        return Err(e);
    }
    if background {
        if let Some(wv) = app.get_webview(&id) {
            let _ = wv.hide();
        }
        if let Ok(active) = active_tab(app) {
            let _ = active.set_focus();
        }
        emit_tabs(app);
    } else {
        activate(app, &id);
    }
    Ok(id)
}

/// A blank foreground tab for a page's window.open / target=_blank. It must not
/// navigate before native::install_popups hands it to the page: Tauri skips the
/// initial navigation for about:blank, and `environment` must be the opener's.
fn open_popup_tab(
    app: &AppHandle,
    environment: ICoreWebView2Environment,
) -> Result<Webview, String> {
    let blank: Url = "about:blank".parse().expect("valid URL");
    let id = add_tab_entry(app, blank.to_string(), String::new(), String::new());
    if let Err(e) = create_webview(app, &id, WebviewUrl::External(blank), Some(environment)) {
        let state = app.state::<TabsState>();
        state.lock().unwrap().list.retain(|t| t.id != id);
        return Err(e);
    }
    activate(app, &id);
    app.get_webview(&id)
        .ok_or_else(|| "popup tab not found".to_string())
}

/// Links that can't become a linked tab: mailto: and tel: go to the Windows app
/// for them, web URLs open a plain tab. Anything else is dropped, so pages can't
/// launch arbitrary protocol handlers without a click.
fn open_from_page(app: &AppHandle, url: Url, background: bool) {
    match url.scheme() {
        "http" | "https" => {
            if let Err(e) = create_tab(app, WebviewUrl::External(url.clone()), background) {
                eprintln!("[tabs] could not open {url}: {e}");
            }
        }
        "mailto" | "tel" => {
            if let Err(e) = app.opener().open_url(url.as_str(), None::<&str>) {
                eprintln!("[tabs] could not open {url}: {e}");
            }
        }
        _ => {}
    }
}

fn create_webview(
    app: &AppHandle,
    id: &str,
    target: WebviewUrl,
    environment: Option<ICoreWebView2Environment>,
) -> Result<(), String> {
    let window = app.get_window("main").ok_or("main window not found")?;

    // Internal pages (newtab.html, history.html, …) run in the UI's data folder, where
    // extensions are off; websites in the tabs' folder, where they're on. See `cross`.
    let internal = matches!(target, WebviewUrl::App(_));
    let mut builder = WebviewBuilder::new(id, target)
        .background_color(page_background(app))
        // Ctrl+wheel, Ctrl+/-/0 and pinch. Off by default in wry (and stays off for the UI webview).
        .zoom_hotkeys_enabled(true)
        .initialization_script(LINKS_JS)
        .on_page_load(|webview, payload| {
            let raw = payload.url().to_string();
            let url = internal_page(&raw)
                .map(|page| format!("browser://{page}"))
                .unwrap_or(raw);
            // `loading` comes from native::install_loading, which fires earlier.
            update_tab(webview.app_handle(), webview.label(), |t| t.url = url);
        })
        .on_document_title_changed(|webview, title| {
            let app = webview.app_handle();
            update_tab(app, webview.label(), |t| t.title = title.clone());
            record_title(app, webview.label(), &title);
        });
    if internal {
        builder = builder.data_directory(ui_data_dir(app)?);
    } else {
        builder = builder
            .browser_extensions_enabled(true)
            // WebView2's own form suggestions open over the password manager's list.
            .general_autofill_enabled(false)
            .initialization_script(COSMETIC_JS)
            // Tauri's file-drop handler swallows HTML5 drag-and-drop on web pages.
            .disable_drag_drop_handler();
        // All web tabs share one environment, so the spare can become any page's new window.
        if let Some(environment) = environment.or_else(native::shared_environment) {
            builder = builder.with_environment(environment);
        }
    }

    let (pos, size) = content_bounds(&window);
    let webview = window
        .add_child(builder, pos, size)
        .map_err(|e| e.to_string())?;

    #[cfg(windows)]
    {
        native::install_crossing(&webview, app.clone(), internal);
        native::focus_closes_ext_popup(&webview, app.clone());
        native::install_shortcuts(&webview, app.clone());
        native::install_background_links(&webview, app.clone());
        native::install_loading(&webview, app.clone());
        native::install_history(&webview, app.clone());
        native::install_zoom(&webview, app.clone());
        native::install_find(&webview, app.clone());
        if !internal {
            native::share_environment(&webview, app.clone());
            native::install_extensions(&webview, app.clone());
            native::install_source_tracking(&webview, app.clone());
            native::install_adblock(&webview, app.clone());
            native::install_cosmetic(&webview);
            native::install_scriptlets(&webview);
            native::install_favicon(&webview, app.clone());
            native::install_popups(&webview, app.clone());
            native::install_network(&webview, app.clone());
        }
    }
    Ok(())
}

/// WebView2 data folder of the browser's own pages: the UI webviews and internal pages
/// in tabs. Extensions are off there, so they can't read these pages or their calls to Rust.
fn ui_data_dir(app: &AppHandle) -> Result<std::path::PathBuf, String> {
    app.path()
        .app_local_data_dir()
        .map(|d| d.join("UIWebView"))
        .map_err(|e| e.to_string())
}

/// Moves a tab over the line between internal pages and websites by replacing its webview
/// with one of the other kind, under the same label. `back`/`forward` stand in for the
/// history that stays behind in the closed webview.
fn cross(app: &AppHandle, id: &str, url: String, back: Option<String>, forward: Option<String>) {
    let Some(target) = tab_target(&url) else {
        return;
    };
    {
        let state = app.state::<TabsState>();
        let mut tabs = state.lock().unwrap();
        let Some(tab) = tabs.list.iter_mut().find(|t| t.id == id) else {
            return;
        };
        tab.url = url.clone();
        tab.find = None;
        tab.visit = None;
        tab.cross = Crossing {
            back_to: back,
            forward_to: forward,
            fresh: true,
            ..Crossing::default()
        };
        tab.refresh_history();
    }
    if let Some(wv) = app.get_webview(id) {
        let _ = wv.close();
    }
    native::spare_settled(app, id);
    if let Err(e) = create_webview(app, id, target, None) {
        eprintln!("[tabs] could not open {url}: {e}");
    }
    if active_id(app).as_deref() == Some(id) {
        activate(app, id);
    } else {
        if let Some(wv) = app.get_webview(id) {
            let _ = wv.hide();
        }
        emit_tabs(app);
    }
}

/// A page in the tab asked for an address on the other side of the line (see native::install_crossing).
fn cross_to(app: &AppHandle, id: &str, url: String) {
    let here = {
        let state = app.state::<TabsState>();
        let tabs = state.lock().unwrap();
        let here = tabs.list.iter().find(|t| t.id == id).map(|t| t.url.clone());
        here
    };
    cross(app, id, url, here, None);
}

/// Back or forward over the line, when the tab's webview has no history of its own left
/// that way. False if there's nothing to cross to.
fn cross_history(app: &AppHandle, id: &str, back: bool) -> bool {
    let jump = {
        let state = app.state::<TabsState>();
        let tabs = state.lock().unwrap();
        let Some(tab) = tabs.list.iter().find(|t| t.id == id) else {
            return false;
        };
        let c = &tab.cross;
        let (own, other) = if back {
            (c.can_go_back, &c.back_to)
        } else {
            (c.can_go_forward, &c.forward_to)
        };
        if own {
            None
        } else {
            other.clone().map(|to| (to, tab.url.clone()))
        }
    };
    let Some((to, here)) = jump else {
        return false;
    };
    if back {
        cross(app, id, to, None, Some(here));
    } else {
        cross(app, id, to, Some(here), None);
    }
    true
}

/// A new page loads in a tab's webview: what was ahead over the line is gone, except on
/// the first load of a webview `cross` just made.
fn new_document(app: &AppHandle, id: &str) {
    let changed = {
        let state = app.state::<TabsState>();
        let mut tabs = state.lock().unwrap();
        let Some(tab) = tabs.list.iter_mut().find(|t| t.id == id) else {
            return;
        };
        if tab.cross.fresh {
            tab.cross.fresh = false;
            false
        } else if tab.cross.forward_to.take().is_some() {
            tab.refresh_history();
            true
        } else {
            false
        }
    };
    if changed {
        emit_tabs(app);
    }
}

fn step_history(app: &AppHandle, back: bool) -> Result<(), String> {
    let id = active_id(app).ok_or("no active tab")?;
    if cross_history(app, &id, back) {
        return Ok(());
    }
    let js = if back {
        "history.back()"
    } else {
        "history.forward()"
    };
    run_js(app, js)
}

fn activate(app: &AppHandle, id: &str) {
    hide_suggest(app);
    let (ids, url) = {
        let state = app.state::<TabsState>();
        let mut tabs = state.lock().unwrap();
        let Some(url) = tabs.list.iter().find(|t| t.id == id).map(|t| t.url.clone()) else {
            return;
        };
        tabs.active = Some(id.to_string());
        let ids: Vec<String> = tabs.list.iter().map(|t| t.id.clone()).collect();
        (ids, url)
    };

    // Restored tabs get their webview the first time they're shown.
    if app.get_webview(id).is_none() {
        let target = tab_target(&url).unwrap_or(WebviewUrl::App("newtab.html".into()));
        if let Err(e) = create_webview(app, id, target, None) {
            eprintln!("[tabs] could not load {url}: {e}");
        }
    }

    if let Some(wv) = app.get_webview(id) {
        let _ = wv.show();
        let _ = wv.set_focus();
    }
    for other in ids.iter().filter(|other| other.as_str() != id) {
        if let Some(wv) = app.get_webview(other) {
            let _ = wv.hide();
        }
    }
    emit_tabs(app);
}

fn close_tab_inner(app: &AppHandle, id: &str) {
    let (removed, empty, next) = {
        let state = app.state::<TabsState>();
        let mut tabs = state.lock().unwrap();
        let pos = tabs.list.iter().position(|t| t.id == id);
        let result = match pos {
            None => (false, false, None),
            Some(idx) => {
                let tab = tabs.list.remove(idx);
                if tabs.closed.len() == MAX_CLOSED {
                    tabs.closed.remove(0);
                }
                tabs.closed.push(ClosedTab {
                    url: tab.url,
                    index: idx,
                });
                let next = if tabs.list.is_empty() {
                    None
                } else if tabs.active.as_deref() == Some(id) {
                    let ni = idx.min(tabs.list.len() - 1);
                    Some(tabs.list[ni].id.clone())
                } else {
                    tabs.active.clone()
                };
                (true, tabs.list.is_empty(), next)
            }
        };
        result
    };

    if !removed {
        return;
    }
    if let Some(wv) = app.get_webview(id) {
        let _ = wv.close();
    }
    native::spare_settled(app, id);
    if empty {
        let _ = app.save_window_state(StateFlags::all());
        app.exit(0);
        return;
    }
    match next {
        Some(n) => activate(app, &n),
        None => emit_tabs(app),
    }
}

fn reopen_tab(app: &AppHandle) {
    let closed = {
        let state = app.state::<TabsState>();
        let closed = state.lock().unwrap().closed.pop();
        closed
    };
    let Some(closed) = closed else {
        return;
    };
    let target = tab_target(&closed.url).unwrap_or(WebviewUrl::App("newtab.html".into()));
    match create_tab(app, target, false) {
        Ok(id) => move_tab_inner(app, &id, closed.index),
        Err(e) => eprintln!("[tabs] could not reopen {}: {e}", closed.url),
    }
}

fn cycle_tab(app: &AppHandle, delta: i32) {
    let target = {
        let state = app.state::<TabsState>();
        let tabs = state.lock().unwrap();
        let len = tabs.list.len() as i32;
        if len < 2 {
            return;
        }
        let current = tabs
            .active
            .as_ref()
            .and_then(|a| tabs.list.iter().position(|t| &t.id == a))
            .unwrap_or(0) as i32;
        let target = tabs.list[(current + delta).rem_euclid(len) as usize]
            .id
            .clone();
        target
    };
    activate(app, &target);
}

fn move_tab_inner(app: &AppHandle, id: &str, to: usize) {
    let moved = {
        let state = app.state::<TabsState>();
        let mut tabs = state.lock().unwrap();
        match tabs.list.iter().position(|t| t.id == id) {
            Some(from) => {
                let to = to.min(tabs.list.len() - 1);
                if from != to {
                    let tab = tabs.list.remove(from);
                    tabs.list.insert(to, tab);
                }
                from != to
            }
            None => false,
        }
    };
    if moved {
        emit_tabs(app);
    }
}

fn focus_address(app: &AppHandle) {
    if let Some(ui) = app.get_webview("ui") {
        let _ = ui.set_focus();
    }
    let _ = app.emit_to("ui", "focus-address", ());
}

fn open_new_tab(app: &AppHandle) -> Result<(), String> {
    create_tab(app, WebviewUrl::App("newtab.html".into()), false)?;
    focus_address(app);
    Ok(())
}

/// "settings" for tauri.localhost/settings.html, localhost:1420/settings.html or browser://settings.
fn internal_page(url: &str) -> Option<String> {
    if let Some(name) = url.strip_prefix("browser://") {
        return Some(name.to_string());
    }
    let u = Url::parse(url).ok()?;
    let internal = u.scheme() == "tauri"
        || u.host_str() == Some("tauri.localhost")
        || (u.host_str() == Some("localhost") && u.port() == Some(1420));
    if !internal {
        return None;
    }
    u.path()
        .strip_prefix('/')?
        .strip_suffix(".html")
        .map(str::to_string)
}

/// Inverse of the URL a tab stores: browser://x → x.html, anything else as is.
fn tab_target(url: &str) -> Option<WebviewUrl> {
    if let Some(page) = url.strip_prefix("browser://") {
        return Some(WebviewUrl::App(format!("{page}.html").into()));
    }
    Url::parse(url).ok().map(WebviewUrl::External)
}

/// Restores the last session's tabs (only the active one is loaded), or opens a new tab page.
fn restore_session(app: &AppHandle) -> Result<(), String> {
    let session = if app.state::<SettingsStore>().get().restore_session {
        app.state::<SessionStore>().load()
    } else {
        None
    };
    let Some(session) = session else {
        return create_tab(app, WebviewUrl::App("newtab.html".into()), false).map(|_| ());
    };
    let ids: Vec<String> = session
        .tabs
        .into_iter()
        .map(|tab| add_tab_entry(app, tab.url, tab.title, tab.favicon))
        .collect();
    let active = ids.get(session.active).unwrap_or(&ids[0]);
    activate(app, active);
    Ok(())
}

/// Matches --bg-tab-active so tabs don't flash white before the page paints.
fn page_background(app: &AppHandle) -> Color {
    let dark = match app.state::<SettingsStore>().get().theme.as_str() {
        "light" => false,
        "dark" => true,
        _ => app
            .get_window("main")
            .and_then(|w| w.theme().ok())
            .map_or(true, |t| t == Theme::Dark),
    };
    if dark {
        Color(0x2a, 0x2a, 0x30, 0xff)
    } else {
        Color(0xff, 0xff, 0xff, 0xff)
    }
}

/// Internal pages that are opened once and reused: settings, history.
const SINGLE_PAGES: [&str; 2] = ["settings", "history"];

/// Switches to the page's tab if one is open, otherwise opens it in a new tab.
fn open_internal_tab(app: &AppHandle, page: &str) -> Result<(), String> {
    let existing = {
        let state = app.state::<TabsState>();
        let tabs = state.lock().unwrap();
        let existing = tabs
            .list
            .iter()
            .find(|t| internal_page(&t.url).as_deref() == Some(page))
            .map(|t| t.id.clone());
        existing
    };
    match existing {
        Some(id) => activate(app, &id),
        None => {
            create_tab(app, WebviewUrl::App(format!("{page}.html").into()), false)?;
        }
    }
    Ok(())
}

// ---------- Shortcuts ----------

enum Shortcut {
    NewTab,
    ReopenTab,
    CloseTab,
    NextTab,
    PrevTab,
    FocusAddress,
    Find,
    History,
    Bookmark,
    Back,
    Forward,
}

fn handle_shortcut(app: &AppHandle, shortcut: Shortcut) {
    match shortcut {
        Shortcut::NewTab => {
            let _ = open_new_tab(app);
        }
        Shortcut::ReopenTab => reopen_tab(app),
        Shortcut::CloseTab => {
            if let Some(id) = active_id(app) {
                close_tab_inner(app, &id);
            }
        }
        Shortcut::NextTab => cycle_tab(app, 1),
        Shortcut::PrevTab => cycle_tab(app, -1),
        Shortcut::FocusAddress => focus_address(app),
        Shortcut::Find => open_find(app),
        Shortcut::History => {
            let _ = open_internal_tab(app, "history");
        }
        Shortcut::Bookmark => toggle_bookmark(app),
        Shortcut::Back => {
            let _ = step_history(app, true);
        }
        Shortcut::Forward => {
            let _ = step_history(app, false);
        }
    }
}

// ---------- Navigation ----------

fn resolve_input(input: &str, search_url: &str) -> Option<Url> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }

    if let Ok(url) = Url::parse(input) {
        if matches!(
            url.scheme(),
            "http" | "https" | "file" | "about" | "chrome-extension"
        ) {
            return Some(url);
        }
    }

    let is_local = input.starts_with("localhost") || input.starts_with("127.");
    let looks_like_host = !input.contains(' ') && (input.contains('.') || is_local);
    if looks_like_host {
        let scheme = if is_local { "http" } else { "https" };
        if let Ok(url) = Url::parse(&format!("{scheme}://{input}")) {
            return Some(url);
        }
    }

    Url::parse_with_params(search_url, &[("q", input)]).ok()
}

fn run_js(app: &AppHandle, js: &str) -> Result<(), String> {
    active_tab(app)?.eval(js).map_err(|e| e.to_string())
}

// ---------- Commands ----------

#[tauri::command]
fn get_tabs(app: AppHandle) -> TabsSnapshot {
    snapshot(&app)
}

#[tauri::command]
async fn new_tab(app: AppHandle) -> Result<(), String> {
    open_new_tab(&app)
}

#[tauri::command]
async fn close_tab(app: AppHandle, id: String) -> Result<(), String> {
    close_tab_inner(&app, &id);
    Ok(())
}

#[tauri::command]
async fn activate_tab(app: AppHandle, id: String) -> Result<(), String> {
    activate(&app, &id);
    Ok(())
}

#[tauri::command]
fn move_tab(app: AppHandle, id: String, to: usize) {
    move_tab_inner(&app, &id, to);
}

#[tauri::command]
async fn navigate(app: AppHandle, input: String) -> Result<(), String> {
    navigate_inner(&app, &input)
}

/// Opens what was typed in the active tab: an internal page, an address, or a search.
fn navigate_inner(app: &AppHandle, input: &str) -> Result<(), String> {
    let typed = input.trim().to_ascii_lowercase();
    if let Some(page) = typed.strip_prefix("browser://") {
        if SINGLE_PAGES.contains(&page) {
            return open_internal_tab(app, page);
        }
    }
    let (_, search_url) = search_engine(app);
    let url = resolve_input(input, search_url).ok_or("empty input")?;
    active_tab(app)?.navigate(url).map_err(|e| e.to_string())
}

// Async: crossing creates a webview, which must not happen on the IPC request's turn.
#[tauri::command]
async fn go_back(app: AppHandle) -> Result<(), String> {
    step_history(&app, true)
}

#[tauri::command]
async fn go_forward(app: AppHandle) -> Result<(), String> {
    step_history(&app, false)
}

#[tauri::command]
fn reload(app: AppHandle) -> Result<(), String> {
    run_js(&app, "location.reload()")
}

#[tauri::command]
fn stop(app: AppHandle) -> Result<(), String> {
    run_js(&app, "window.stop()")
}

/// Back to 100 %. native::install_zoom saves it for the site and applies it to the site's other tabs.
#[tauri::command]
fn reset_zoom(app: AppHandle) -> Result<(), String> {
    active_tab(&app)?.set_zoom(1.0).map_err(|e| e.to_string())
}

// ---------- Extensions ----------

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ExtensionInfo {
    #[serde(flatten)]
    extension: extensions::Extension,
    /// Data URL, about 32 px.
    icon: Option<String>,
    /// Has a toolbar popup.
    popup: bool,
}

#[tauri::command]
fn extensions_list(app: AppHandle) -> Vec<ExtensionInfo> {
    let store = app.state::<extensions::ExtensionStore>();
    let mut list: Vec<_> = store
        .list()
        .into_iter()
        .map(|extension| ExtensionInfo {
            icon: store.icon(&extension.id, 32),
            popup: store.popup(&extension.id).is_some(),
            extension,
        })
        .collect();
    list.sort_by_key(|e| e.extension.name.to_lowercase());
    list
}

/// Installs (or updates) an extension from a Chrome Web Store link or ID.
#[tauri::command]
async fn extension_install(app: AppHandle, input: String) -> Result<extensions::Extension, String> {
    let id = extensions::parse_store_input(&input)
        .ok_or("Paste a Chrome Web Store link or an extension ID.")?;
    tauri::async_runtime::spawn_blocking(move || install_from_store(&app, &id))
        .await
        .map_err(|e| e.to_string())?
}

/// Downloads extension `id` from the store, unpacks it and loads it. Blocks: not on the
/// main thread. Loading over an installed one keeps its data (sign-ins, settings).
fn install_from_store(app: &AppHandle, id: &str) -> Result<extensions::Extension, String> {
    let crx = extensions::download(id)?;
    let store = app.state::<extensions::ExtensionStore>();
    let installed = store.install_crx(id, &crx);
    // Loaded from its folder either way: the new version, or after a failure the old
    // one, which install_crx leaves in place.
    let enabled = store
        .list()
        .iter()
        .find(|e| e.id == id)
        .is_none_or(|e| e.enabled);
    #[cfg(windows)]
    if store.folder(id).exists() {
        let folder = store.folder(id);
        wait_native(|done| native::extension_load(app, folder, enabled, done))?;
    }
    let _ = app.emit("extensions-changed", ());
    installed
}

#[tauri::command]
async fn extension_remove(app: AppHandle, id: String) -> Result<(), String> {
    #[cfg(windows)]
    wait_native(|done| native::extension_unload(&app, id.clone(), done))?;
    app.state::<extensions::ExtensionStore>().remove(&id);
    let _ = app.emit("extensions-changed", ());
    Ok(())
}

#[tauri::command]
async fn extension_set_enabled(app: AppHandle, id: String, enabled: bool) -> Result<(), String> {
    app.state::<extensions::ExtensionStore>()
        .set_enabled(&id, enabled)?;
    #[cfg(windows)]
    wait_native(|done| native::extension_set_enabled(&app, id.clone(), enabled, done))?;
    let _ = app.emit("extensions-changed", ());
    Ok(())
}

/// Waits for a WebView2 extension change, which finishes on the main thread. Only from
/// async commands, which run elsewhere.
#[cfg(windows)]
/// Updates installed extensions that have a new version in the store, once a day at most.
/// A failed check is tried again at the next start.
fn update_extensions(app: &AppHandle) {
    let store = app.state::<extensions::ExtensionStore>();
    if !store.update_check_due() {
        return;
    }
    let mut checked = true;
    for extension in store.list() {
        match extensions::update_available(&extension.id, &extension.version) {
            Ok(false) => {}
            Ok(true) => match install_from_store(app, &extension.id) {
                Ok(new) => eprintln!("[ext] updated {} to {}", new.name, new.version),
                Err(e) => eprintln!("[ext] could not update {}: {e}", extension.name),
            },
            Err(e) => {
                eprintln!("[ext] {}: {e}", extension.name);
                checked = false;
            }
        }
    }
    if checked {
        store.checked_for_updates();
    }
}

fn wait_native(start: impl FnOnce(native::Done)) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    start(Box::new(move |r| {
        let _ = tx.send(r);
    }));
    rx.recv_timeout(std::time::Duration::from_secs(30))
        .map_err(|_| "WebView2 didn't answer".to_string())?
}

// ---------- History ----------

/// A tab's address changed: a new visit, unless it's the same page (reload, #fragment).
fn record_visit(app: &AppHandle, id: &str, url: &str) {
    let state = app.state::<TabsState>();
    let mut tabs = state.lock().unwrap();
    let Some(tab) = tabs.list.iter_mut().find(|t| t.id == id) else {
        return;
    };
    if internal_page(url).is_some() || !history::recordable(url) {
        // Not recorded; also stops this page's title landing on the previous visit.
        tab.visit = None;
        return;
    }
    if tab
        .visit
        .as_ref()
        .is_some_and(|(_, last)| history::same_page(last, url))
    {
        return;
    }
    tab.visit = app
        .state::<history::History>()
        .add(url)
        .map(|row| (row, url.to_string()));
}

/// The history row of the page a tab is on, if that page is recorded.
fn visit_row(app: &AppHandle, id: &str) -> Option<i64> {
    let state = app.state::<TabsState>();
    let tabs = state.lock().unwrap();
    let tab = tabs.list.iter().find(|t| t.id == id)?;
    tab.visit.as_ref().map(|(row, _)| *row)
}

/// Titles arrive after the address; they belong to the tab's latest visit.
fn record_title(app: &AppHandle, id: &str, title: &str) {
    if let Some(row) = visit_row(app, id) {
        app.state::<history::History>().set_title(row, title);
    }
}

fn record_favicon(app: &AppHandle, id: &str, favicon: &str) {
    if let Some(row) = visit_row(app, id) {
        app.state::<history::History>().set_favicon(row, favicon);
    }
}

const HISTORY_PAGE: u32 = 100;
const SUGGESTIONS: usize = 4;

/// Whether the suggestion list is showing, so it's only raised when it appears.
#[derive(Default)]
struct SuggestShown(std::sync::atomic::AtomicBool);

// ---------- Extension popup ----------

/// The webview showing an extension's toolbar popup, under its button.
const EXT_POPUP: &str = "extpopup";
/// Ad blocking's id in `extension_popup`: its popup is adblock.html, one of our pages.
const ADBLOCK: &str = "adblock";
/// Chrome's limits for popups.
const POPUP_MIN: f64 = 25.0;
const POPUP_MAX: (f64, f64) = (800.0, 600.0);

#[derive(Default)]
struct ExtPopupState {
    /// Extension and generation of the open popup. The generation tells a measuring loop
    /// that its popup was replaced.
    open: Option<(String, u64)>,
    generation: u64,
    /// The last popup closed and when: a click on its button that closed it by taking the
    /// focus shouldn't open it again.
    closed: Option<(String, std::time::Instant)>,
}

#[derive(Default)]
struct ExtPopup(Mutex<ExtPopupState>);

/// Opens extension `id`'s popup with its right edge at `right` (the button's, in the UI's
/// CSS pixels), or leaves it closed if that click is what just closed it. `ADBLOCK` opens
/// ad blocking's.
#[tauri::command]
async fn extension_popup(app: AppHandle, id: String, right: f64) -> Result<(), String> {
    let builtin = id == ADBLOCK;
    let page = if builtin {
        None
    } else {
        Some(
            app.state::<extensions::ExtensionStore>()
                .popup(&id)
                .ok_or("this extension has no popup")?,
        )
    };
    {
        let state = app.state::<ExtPopup>();
        let mut popup = state.0.lock().unwrap();
        let toggled = matches!(&popup.closed, Some((closed, at))
            if *closed == id && at.elapsed() < std::time::Duration::from_millis(300));
        popup.closed = None;
        if toggled {
            return Ok(());
        }
    }
    let (app_main, done) = (app.clone(), std::sync::mpsc::channel());
    let _ = app.run_on_main_thread(move || {
        close_ext_popup(&app_main, false);
        let _ = done.0.send(());
    });
    let _ = done.1.recv();

    let window = app.get_window("main").ok_or("main window not found")?;
    let mut builder = match &page {
        // Ours, like the other internal pages: in the UI's data folder, without extensions.
        None => WebviewBuilder::new(EXT_POPUP, WebviewUrl::App("adblock.html".into()))
            .data_directory(ui_data_dir(&app)?),
        Some(page) => {
            let url = Url::parse(&format!("chrome-extension://{id}/{page}"))
                .map_err(|e| e.to_string())?;
            WebviewBuilder::new(EXT_POPUP, WebviewUrl::External(url))
                .browser_extensions_enabled(true)
        }
    }
    .background_color(page_background(&app))
    .disable_drag_drop_handler();
    #[cfg(windows)]
    if !builtin {
        if let Some(environment) = native::shared_environment() {
            builder = builder.with_environment(environment);
        }
    }
    let (pos, size) = (
        LogicalPosition::new(right - POPUP_MIN, ui_height(&app)),
        LogicalSize::new(POPUP_MIN, POPUP_MIN),
    );
    let popup = window
        .add_child(builder, pos, size)
        .map_err(|e| e.to_string())?;
    // Shown once it has been measured.
    let _ = popup.hide();
    let (loaded_tx, loaded) = std::sync::mpsc::channel();
    #[cfg(windows)]
    native::measure_when_loaded(&popup, move |size| {
        let _ = loaded_tx.send(size);
    });

    let generation = {
        let state = app.state::<ExtPopup>();
        let mut popup = state.0.lock().unwrap();
        popup.generation += 1;
        popup.open = Some((id, popup.generation));
        popup.generation
    };
    #[cfg(windows)]
    {
        if !builtin {
            native::share_environment(&popup, app.clone());
            native::install_extensions(&popup, app.clone());
            // Its tabs.create, like "Sign in" or "Settings", opens a tab.
            native::install_popups(&popup, app.clone());
        }
        native::install_ext_popup(&popup, app.clone());
    }
    std::thread::spawn(move || fit_ext_popup(app, generation, right, loaded));
    Ok(())
}

/// Sizes the popup to its page while it's open, like Chrome: laid out in a small viewport,
/// its content's width and height are what it wants. Shown and focused after the first fit.
fn fit_ext_popup(
    app: AppHandle,
    generation: u64,
    right: f64,
    loaded: std::sync::mpsc::Receiver<Option<(f64, f64)>>,
) {
    let current = |app: &AppHandle| {
        let state = app.state::<ExtPopup>();
        let popup = state.0.lock().unwrap();
        matches!(&popup.open, Some((_, g)) if *g == generation)
    };
    let mut fitted: Option<(f64, f64)> = None;
    // The first size from the page as loaded, then whatever it grows to.
    let mut next = loaded
        .recv_timeout(std::time::Duration::from_secs(5))
        .ok()
        .flatten();
    loop {
        if !current(&app) {
            return;
        }
        let Some(popup) = app.get_webview(EXT_POPUP) else {
            return;
        };
        let measured = match next.take() {
            Some(size) => Some(size),
            None => {
                std::thread::sleep(std::time::Duration::from_millis(150));
                let (tx, rx) = std::sync::mpsc::channel();
                #[cfg(windows)]
                native::measure_page(&popup, move |size| {
                    let _ = tx.send(size);
                });
                rx.recv_timeout(std::time::Duration::from_secs(2))
                    .ok()
                    .flatten()
            }
        };
        let Some((width, height)) = measured else {
            continue;
        };
        let size = (
            width.clamp(POPUP_MIN, POPUP_MAX.0),
            height.clamp(POPUP_MIN, POPUP_MAX.1),
        );
        if fitted == Some(size) || !current(&app) {
            continue;
        }
        let x = (right - size.0).max(0.0);
        let _ = popup.set_position(LogicalPosition::new(x, ui_height(&app)));
        let _ = popup.set_size(LogicalSize::new(size.0, size.1));
        if fitted.is_none() {
            let _ = popup.show();
            #[cfg(windows)]
            native::raise(&popup);
            let _ = popup.set_focus();
        }
        fitted = Some(size);
    }
}

/// Closes the extension popup, if one is open. `refocus` gives the page the focus back,
/// for when the popup had it (Esc, window.close()) rather than lost it to a click.
fn close_ext_popup(app: &AppHandle, refocus: bool) {
    let closed = {
        let state = app.state::<ExtPopup>();
        let mut popup = state.0.lock().unwrap();
        let closed = popup.open.take();
        if let Some((id, _)) = &closed {
            popup.closed = Some((id.clone(), std::time::Instant::now()));
        }
        closed
    };
    if closed.is_none() {
        return;
    }
    if let Some(popup) = app.get_webview(EXT_POPUP) {
        let _ = popup.close();
    }
    if refocus {
        if let Some(active) = active_id(app).and_then(|id| app.get_webview(&id)) {
            let _ = active.set_focus();
        }
    }
}

const SUGGEST_ROW: f64 = 36.0;
const SUGGEST_PADDING: f64 = 8.0;

/// Shows the suggestion list at the given spot (logical px, from the address bar's box)
/// with room for `rows` rows. The rows themselves go from the UI straight to the list.
#[tauri::command]
fn suggest_show(app: AppHandle, x: f64, y: f64, width: f64, rows: u32) -> Result<(), String> {
    let list = app
        .get_webview("suggest")
        .ok_or("suggestion list not found")?;
    let height = f64::from(rows) * SUGGEST_ROW + SUGGEST_PADDING;
    list.set_position(LogicalPosition::new(x, y))
        .map_err(|e| e.to_string())?;
    list.set_size(LogicalSize::new(width, height))
        .map_err(|e| e.to_string())?;
    let shown = &app.state::<SuggestShown>().0;
    if !shown.swap(true, std::sync::atomic::Ordering::SeqCst) {
        let _ = list.show();
        // Tab webviews created later sit above it.
        native::raise(&list);
    }
    Ok(())
}

fn hide_suggest(app: &AppHandle) {
    let shown = &app.state::<SuggestShown>().0;
    if shown.swap(false, std::sync::atomic::Ordering::SeqCst) {
        if let Some(list) = app.get_webview("suggest") {
            let _ = list.hide();
        }
    }
}

#[tauri::command]
fn suggest_hide(app: AppHandle) {
    hide_suggest(&app);
}

/// A row was picked (Enter or click). Search suggestions always search, even when they
/// look like an address ("github.com"). Focus goes to the page.
#[tauri::command]
async fn suggest_pick(app: AppHandle, input: String, search: bool) -> Result<(), String> {
    hide_suggest(&app);
    let _ = app.emit_to("ui", "suggest-picked", ());
    if search {
        let (_, search_url) = search_engine(&app);
        let url = Url::parse_with_params(search_url, &[("q", input.trim())])
            .map_err(|e| e.to_string())?;
        active_tab(&app)?.navigate(url).map_err(|e| e.to_string())?;
    } else {
        navigate_inner(&app, &input)?;
    }
    if let Ok(tab) = active_tab(&app) {
        let _ = tab.set_focus();
    }
    Ok(())
}

/// Address bar suggestions from bookmarks and history. Instant, unlike suggest_search.
#[tauri::command]
async fn suggest_history(app: AppHandle, query: String) -> Vec<history::Match> {
    let query = query.trim();
    let marked = app
        .state::<bookmarks::BookmarkStore>()
        .matches(query, bookmarks::MAX_SUGGESTED);
    // Extra history rows to fill in for the ones that turn out to be bookmarks.
    let visited = app
        .state::<history::History>()
        .suggest(query, (SUGGESTIONS + marked.len()) as u32);
    bookmarks::with_bookmarks(marked, visited, SUGGESTIONS)
}

/// Address bar suggestions from the search engine; none when the setting is off or the
/// text is already an address.
#[tauri::command]
async fn suggest_search(app: AppHandle, query: String) -> Vec<String> {
    let settings = app.state::<SettingsStore>().get();
    let query = query.trim().to_string();
    if !settings.search_suggestions || query.is_empty() || query.contains("://") {
        return Vec::new();
    }
    let engine = settings.search_engine;
    tauri::async_runtime::spawn_blocking(move || suggest::fetch(&engine, &query, SUGGESTIONS))
        .await
        .unwrap_or_default()
}

#[tauri::command]
async fn history_list(app: AppHandle, query: String, before: Option<i64>) -> Vec<history::Visit> {
    app.state::<history::History>()
        .list(query.trim(), before, HISTORY_PAGE)
}

#[tauri::command]
async fn history_delete(app: AppHandle, id: i64) {
    app.state::<history::History>().delete(id);
}

#[tauri::command]
async fn history_clear(app: AppHandle) {
    app.state::<history::History>().clear();
}

// ---------- Bookmarks ----------

fn emit_bookmarks(app: &AppHandle) {
    let list = app.state::<bookmarks::BookmarkStore>().list();
    let _ = app.emit("bookmarks-changed", list);
}

/// Bookmarks the active tab's page or removes its bookmark (the star, Ctrl+D).
fn toggle_bookmark(app: &AppHandle) {
    let page = {
        let state = app.state::<TabsState>();
        let tabs = state.lock().unwrap();
        let page = tabs
            .list
            .iter()
            .find(|t| Some(&t.id) == tabs.active.as_ref())
            .map(|t| (t.url.clone(), t.title.clone(), t.favicon.clone()));
        page
    };
    let Some((url, title, favicon)) = page else {
        return;
    };
    if app
        .state::<bookmarks::BookmarkStore>()
        .toggle(&url, &title, &favicon)
        .is_some()
    {
        emit_bookmarks(app);
    }
}

#[tauri::command]
async fn bookmarks_list(app: AppHandle) -> Vec<bookmarks::Bookmark> {
    app.state::<bookmarks::BookmarkStore>().list()
}

#[tauri::command]
async fn bookmark_active(app: AppHandle) {
    toggle_bookmark(&app);
}

/// A click on the bookmarks bar: the active tab, or a background tab (Ctrl/middle-click).
/// Async: crossing from an internal page creates a webview.
#[tauri::command]
async fn open_bookmark(app: AppHandle, url: String, background: bool) -> Result<(), String> {
    let parsed = Url::parse(&url).map_err(|e| e.to_string())?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(format!("not a web address: {url}"));
    }
    if background {
        return create_tab(&app, WebviewUrl::External(parsed), true).map(|_| ());
    }
    active_tab(&app)?.navigate(parsed).map_err(|e| e.to_string())?;
    if let Ok(tab) = active_tab(&app) {
        let _ = tab.set_focus();
    }
    Ok(())
}

// ---------- Find in page ----------

/// Ctrl+F: opens the active tab's find box (keeping its term if it was open) and asks the
/// box to take focus.
fn open_find(app: &AppHandle) {
    let Some(id) = active_id(app) else {
        return;
    };
    update_tab(app, &id, |t| {
        t.find.get_or_insert_with(|| FindState {
            active: -1,
            ..Default::default()
        });
    });
    if let Some(find) = app.get_webview("find") {
        let _ = find.set_focus();
    }
    let _ = app.emit_to("find", "find-focus", ());
}

/// Which tab the find box is showing, so it's only shown, hidden or raised on a change.
#[derive(Default)]
struct FindShown(Mutex<Option<String>>);

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct FindPayload {
    tab_id: String,
    #[serde(flatten)]
    state: FindState,
}

/// Shows the find box for the active tab's open search, hides it otherwise, and sends
/// the box that search.
fn sync_find(app: &AppHandle, snap: &TabsSnapshot) {
    let Some(find) = app.get_webview("find") else {
        return;
    };
    let payload = snap
        .active_id
        .as_ref()
        .and_then(|a| snap.tabs.iter().find(|t| &t.id == a))
        .and_then(|t| {
            t.find.clone().map(|state| FindPayload {
                tab_id: t.id.clone(),
                state,
            })
        });

    let showing = payload.as_ref().map(|p| p.tab_id.clone());
    let state = app.state::<FindShown>();
    let mut shown = state.0.lock().unwrap();
    if *shown != showing {
        if showing.is_some() {
            let _ = find.show();
            // Tab webviews created later sit above it.
            native::raise(&find);
        } else {
            let _ = find.hide();
        }
        *shown = showing;
    }
    drop(shown);
    let _ = app.emit_to("find", "find-state", payload);
}

const FIND_SIZE: (f64, f64) = (360.0, 44.0);
const FIND_MARGIN: f64 = 8.0;

/// Top-right corner of the page area.
fn find_bounds(window: &Window) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let (pos, size) = content_bounds(window);
    let scale = window.scale_factor().unwrap_or(1.0);
    let (w, h) = ((FIND_SIZE.0 * scale) as u32, (FIND_SIZE.1 * scale) as u32);
    let margin = (FIND_MARGIN * scale) as i32;
    (
        PhysicalPosition::new(size.width as i32 - w as i32 - margin, pos.y + margin),
        PhysicalSize::new(w, h),
    )
}

/// The term to search again after the tab navigated, if its find box is open.
fn find_term(app: &AppHandle, id: &str) -> Option<String> {
    let state = app.state::<TabsState>();
    let tabs = state.lock().unwrap();
    let tab = tabs.list.iter().find(|t| t.id == id)?;
    let term = tab.find.as_ref()?.term.clone();
    (!term.is_empty()).then_some(term)
}

#[tauri::command]
fn find_start(app: AppHandle, term: String) -> Result<(), String> {
    let webview = active_tab(&app)?;
    update_tab(&app, webview.label(), |t| {
        // Counts stay until WebView2 reports the new ones, so the box doesn't flash "0/0".
        t.find
            .get_or_insert_with(|| FindState {
                active: -1,
                ..Default::default()
            })
            .term = term.clone();
    });
    native::find_start(&webview, term);
    Ok(())
}

#[tauri::command]
fn find_next(app: AppHandle) -> Result<(), String> {
    native::find_step(&active_tab(&app)?, true);
    Ok(())
}

#[tauri::command]
fn find_previous(app: AppHandle) -> Result<(), String> {
    native::find_step(&active_tab(&app)?, false);
    Ok(())
}

/// Esc or ×: clears the highlights, forgets the search and gives focus back to the page.
#[tauri::command]
fn find_close(app: AppHandle) -> Result<(), String> {
    let webview = active_tab(&app)?;
    native::find_stop(&webview);
    update_tab(&app, webview.label(), |t| t.find = None);
    webview.set_focus().map_err(|e| e.to_string())
}

#[tauri::command]
fn get_settings(app: AppHandle) -> Settings {
    app.state::<SettingsStore>().get()
}

#[tauri::command]
fn set_settings(app: AppHandle, settings: Settings) -> Result<(), String> {
    let before = app.state::<SettingsStore>().get();
    let saved = app.state::<SettingsStore>().set(settings)?;
    blocker::set_enabled(saved.adblock);
    blocker::set_off(&saved.adblock_off);
    if saved.history_days != before.history_days {
        app.state::<history::History>().prune(saved.history_days);
    }
    if saved.bookmarks_bar != before.bookmarks_bar {
        layout(&app);
    }
    let _ = app.emit("settings-changed", saved);
    Ok(())
}

#[tauri::command]
async fn open_settings(app: AppHandle) -> Result<(), String> {
    open_internal_tab(&app, "settings")
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct AdblockPageInfo {
    tab: String,
    /// None on pages that aren't websites (internal pages, about:blank).
    host: Option<String>,
    blocked: u32,
    /// The `adblock` setting.
    enabled: bool,
    /// Turned off for this site.
    site_off: bool,
}

/// What the ad blocking popup shows for the active tab.
#[tauri::command]
fn adblock_page_info(app: AppHandle) -> Result<AdblockPageInfo, String> {
    let id = active_id(&app).ok_or("no active tab")?;
    let url = snapshot(&app)
        .tabs
        .into_iter()
        .find(|t| t.id == id)
        .map(|t| t.url)
        .unwrap_or_default();
    let host = url
        .starts_with("http")
        .then(|| zoom::host(&url))
        .flatten();
    let settings = app.state::<SettingsStore>().get();
    Ok(AdblockPageInfo {
        blocked: network::blocked_count(&id),
        enabled: settings.adblock,
        site_off: host.as_ref().is_some_and(|h| settings.adblock_off.contains(h)),
        host,
        tab: id,
    })
}

/// Turns ad blocking off (or back on) for `host` and reloads the site's open pages: the change
/// reaches their requests at once, but their scriptlets only when they load.
#[tauri::command]
fn adblock_set_site(app: AppHandle, host: String, off: bool) -> Result<(), String> {
    let mut settings = app.state::<SettingsStore>().get();
    settings.adblock_off.retain(|h| *h != host);
    if off {
        settings.adblock_off.push(host.clone());
    }
    set_settings(app.clone(), settings)?;
    for tab in snapshot(&app).tabs {
        let on_site = tab.url.starts_with("http") && zoom::host(&tab.url).as_deref() == Some(&host);
        // Tabs not loaded yet (restored, never shown) have no webview and load with the change.
        if let Some(webview) = on_site.then(|| app.get_webview(&tab.id)).flatten() {
            let _ = webview.eval("location.reload()");
        }
    }
    Ok(())
}

#[tauri::command]
fn get_filter_status(app: AppHandle) -> Result<blocker::FilterStatus, String> {
    Ok(blocker::filter_status(&filters_dir(&app)?))
}

#[tauri::command]
async fn update_filters(app: AppHandle) -> Result<blocker::FilterStatus, String> {
    let worker = app.clone();
    let failed = tauri::async_runtime::spawn_blocking(move || reload_filters(&worker, blocker::Downloads::All, false))
        .await
        .map_err(|e| e.to_string())??;
    if failed > 0 {
        return Err(format!("{failed} filter list(s) failed to download"));
    }
    Ok(blocker::filter_status(&filters_dir(&app)?))
}

// ---------- Updates ----------

type PendingUpdate = Mutex<Option<Update>>;

async fn fetch_update(app: &AppHandle) -> Result<Option<String>, String> {
    let update = app
        .updater()
        .map_err(|e| e.to_string())?
        .check()
        .await
        .map_err(|e| e.to_string())?;
    Ok(update.map(|update| {
        let version = update.version.clone();
        *app.state::<PendingUpdate>().lock().unwrap() = Some(update);
        let _ = app.emit_to("ui", "update-available", version.clone());
        version
    }))
}

async fn check_for_update(app: AppHandle) {
    if let Err(e) = fetch_update(&app).await {
        eprintln!("[updater] check failed: {e}");
    }
}

#[tauri::command]
async fn check_update(app: AppHandle) -> Result<Option<String>, String> {
    fetch_update(&app).await
}

#[tauri::command]
fn get_update(app: AppHandle) -> Option<String> {
    let pending = app.state::<PendingUpdate>();
    let version = pending.lock().unwrap().as_ref().map(|u| u.version.clone());
    version
}

#[tauri::command]
async fn install_update(app: AppHandle) -> Result<(), String> {
    let update = app
        .state::<PendingUpdate>()
        .lock()
        .unwrap()
        .clone()
        .ok_or("no update available")?;
    update
        .download_and_install(|_, _| {}, || {})
        .await
        .map_err(|e| e.to_string())?;
    app.restart();
}

// ---------- App ----------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(
            tauri_plugin_window_state::Builder::new()
                .skip_initial_state("main")
                .build(),
        )
        .manage(TabsState::default())
        .manage(PendingUpdate::default())
        .manage(FindShown::default())
        .manage(SuggestShown::default())
        .manage(ExtPopup::default())
        .invoke_handler(tauri::generate_handler![
            get_tabs,
            new_tab,
            close_tab,
            activate_tab,
            move_tab,
            navigate,
            go_back,
            go_forward,
            reload,
            stop,
            reset_zoom,
            extensions_list,
            extension_install,
            extension_remove,
            extension_set_enabled,
            find_start,
            find_next,
            find_previous,
            find_close,
            history_list,
            history_delete,
            history_clear,
            bookmarks_list,
            bookmark_active,
            open_bookmark,
            suggest_history,
            suggest_search,
            suggest_show,
            suggest_hide,
            extension_popup,
            suggest_pick,
            get_settings,
            set_settings,
            open_settings,
            adblock_page_info,
            adblock_set_site,
            get_filter_status,
            update_filters,
            check_update,
            get_update,
            install_update
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let (w, h) = (1280.0, 800.0);

            let data_dir = app.path().app_data_dir()?;
            app.manage(SettingsStore::load(data_dir.join("settings.json")));
            app.manage(SessionStore::new(data_dir.join("session.json")));
            app.manage(zoom::ZoomStore::load(data_dir.join("zoom.json")));
            app.manage(bookmarks::BookmarkStore::load(data_dir.join("bookmarks.json")));
            let extensions_dir = data_dir.join("extensions");
            app.manage(extensions::ExtensionStore::load(extensions_dir));
            let history = history::History::open(&data_dir.join("history.db"));
            history.prune(app.state::<SettingsStore>().get().history_days);
            app.manage(history);
            let settings = app.state::<SettingsStore>().get();
            blocker::set_enabled(settings.adblock);
            blocker::set_off(&settings.adblock_off);

            // The lists on disk are parsed while the window is made; the session is restored
            // once their engine is installed, so restored tabs are filtered from their first
            // load. Then stale lists download, and are checked again every 6 h.
            // Zero capacity: if setup has stopped waiting, the lists come back to be installed
            // later instead of being lost in the channel.
            let (disk_tx, disk_lists) = std::sync::mpsc::sync_channel::<Option<blocker::Loaded>>(0);
            let loader = handle.clone();
            std::thread::spawn(move || {
                if let Err(std::sync::mpsc::SendError(Some(late))) =
                    disk_tx.send(filters_on_disk(&loader))
                {
                    let (set, scriptlets) = (late.set, late.scriptlets);
                    let _ = loader.run_on_main_thread(move || blocker::install(set, scriptlets));
                }
                let _ = reload_filters(&loader, blocker::Downloads::Stale, true);
                loop {
                    std::thread::sleep(std::time::Duration::from_secs(6 * 60 * 60));
                    let _ = reload_filters(&loader, blocker::Downloads::Stale, true);
                }
            });

            let window = WindowBuilder::new(app, "main")
                .title("Browser")
                .inner_size(w, h)
                .min_inner_size(500.0, 300.0)
                .decorations(false)
                .visible(false)
                .build()?;

            // The browser's own webviews get a WebView2 data folder of their own, with
            // extensions off: extensions are per data folder, and they must not run in
            // the tab bar or see its calls to Rust. Tabs keep the default folder.
            let ui_data = ui_data_dir(&handle)?;

            let ui = window.add_child(
                WebviewBuilder::new("ui", WebviewUrl::App(Default::default()))
                    .data_directory(ui_data.clone()),
                LogicalPosition::new(0.0, 0.0),
                LogicalSize::new(w, ui_height(&handle)),
            )?;

            #[cfg(windows)]
            native::install_shortcuts(&ui, handle.clone());
            #[cfg(windows)]
            native::focus_closes_ext_popup(&ui, handle.clone());

            // Find box over the page's top-right corner, hidden until a tab opens a search.
            let (find_pos, find_size) = find_bounds(&window);
            let find = window.add_child(
                WebviewBuilder::new("find", WebviewUrl::App("find.html".into()))
                    .data_directory(ui_data.clone())
                    .background_color(page_background(&handle)),
                find_pos,
                find_size,
            )?;
            let _ = find.hide();
            #[cfg(windows)]
            native::install_shortcuts(&find, handle.clone());
            #[cfg(windows)]
            native::focus_closes_ext_popup(&find, handle.clone());

            // Address bar suggestions, placed and sized by suggest_show.
            let suggest = window.add_child(
                WebviewBuilder::new("suggest", WebviewUrl::App("suggest.html".into()))
                    .data_directory(ui_data)
                    .background_color(page_background(&handle)),
                LogicalPosition::new(0.0, ui_height(&handle)),
                LogicalSize::new(400.0, 100.0),
            )?;
            let _ = suggest.hide();
            #[cfg(windows)]
            native::install_shortcuts(&suggest, handle.clone());
            #[cfg(windows)]
            native::focus_closes_ext_popup(&suggest, handle.clone());

            // Setup runs on the main thread, where the engine has to be built.
            if let Ok(Some(loaded)) = disk_lists.recv_timeout(std::time::Duration::from_secs(3)) {
                blocker::install(loaded.set, loaded.scriptlets);
            }
            drop(disk_lists);
            restore_session(&handle)?;

            tauri::async_runtime::spawn(check_for_update(handle.clone()));
            let updates = handle.clone();
            std::thread::spawn(move || {
                // After the start, when the first web tab has loaded the extensions.
                std::thread::sleep(std::time::Duration::from_secs(10));
                update_extensions(&updates);
            });

            let layout_handle = handle.clone();
            window.on_window_event(move |event| {
                match event {
                    WindowEvent::Resized(_) => layout(&layout_handle),
                    // Another app took the focus. (Also sent when one of our own webviews
                    // takes it, which leaves the window in front.)
                    #[cfg(windows)]
                    WindowEvent::Focused(false) if !native::in_front(&layout_handle) => {
                        close_ext_popup(&layout_handle, false)
                    }
                    _ => {}
                }
            });

            let has_saved_state = app
                .path()
                .app_config_dir()
                .map(|dir| dir.join(DEFAULT_FILENAME).exists())
                .unwrap_or(false);
            if has_saved_state {
                let _ = window.restore_state(StateFlags::all().difference(StateFlags::VISIBLE));
            } else {
                let _ = window.maximize();
            }
            let _ = window.show();
            layout(&handle);

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

#[cfg(test)]
mod tests {
    use super::*;

    const SEARCH: &str = "https://duckduckgo.com/?q=";

    #[test]
    fn resolve_input_opens_extension_pages() {
        let page = "chrome-extension://ghmbeldphafepmbegfdlkpapadhbakde/popup.html";
        assert_eq!(resolve_input(page, SEARCH).unwrap().as_str(), page);
    }

    #[test]
    fn resolve_input_does_not_open_other_schemes() {
        let url = resolve_input("javascript:alert(1)", SEARCH).unwrap();
        assert_ne!(url.scheme(), "javascript");
    }
}
