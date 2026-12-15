mod blocker;
#[cfg(windows)]
mod native;
mod network;
mod session;
mod settings;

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
use webview2_com::Microsoft::Web::WebView2::Win32::ICoreWebView2Environment;
use tauri_plugin_updater::{Update, UpdaterExt};
use tauri_plugin_window_state::{AppHandleExt, StateFlags, WindowExt, DEFAULT_FILENAME};

const UI_HEIGHT: f64 = 76.0;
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

// ---------- Layout ----------

fn content_bounds(window: &Window) -> (PhysicalPosition<i32>, PhysicalSize<u32>) {
    let size = window.inner_size().unwrap_or(PhysicalSize::new(1280, 800));
    let scale = window.scale_factor().unwrap_or(1.0);
    let ui_h = (UI_HEIGHT * scale) as u32;
    (
        PhysicalPosition::new(0, ui_h as i32),
        PhysicalSize::new(size.width, size.height.saturating_sub(ui_h)),
    )
}

fn layout(app: &AppHandle) {
    let Some(window) = app.get_window("main") else {
        return;
    };
    let (pos, size) = content_bounds(&window);

    if let Some(ui) = app.get_webview("ui") {
        let _ = ui.set_size(PhysicalSize::new(size.width, pos.y as u32));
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
    tabs.list.push(TabInfo {
        id: id.clone(),
        url,
        title,
        loading: false,
        favicon,
        network: false,
        can_go_back: false,
        can_go_forward: false,
    });
    id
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

    let mut builder = WebviewBuilder::new(id, target)
        .background_color(page_background(app))
        .initialization_script(COSMETIC_JS)
        // Tauri's file-drop handler swallows HTML5 drag-and-drop on web pages.
        .disable_drag_drop_handler()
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
            update_tab(webview.app_handle(), webview.label(), |t| t.title = title);
        });
    if let Some(environment) = environment {
        builder = builder.with_environment(environment);
    }

    let (pos, size) = content_bounds(&window);
    let webview = window
        .add_child(builder, pos, size)
        .map_err(|e| e.to_string())?;

    #[cfg(windows)]
    {
        native::install_shortcuts(&webview, app.clone());
        native::install_source_tracking(&webview, app.clone());
        native::install_adblock(&webview, app.clone());
        native::install_cosmetic(&webview);
        native::install_background_links(&webview, app.clone());
        native::install_favicon(&webview, app.clone());
        native::install_loading(&webview, app.clone());
        native::install_popups(&webview, app.clone());
        native::install_network(&webview, app.clone());
        native::install_history(&webview, app.clone());
    }
    Ok(())
}

fn activate(app: &AppHandle, id: &str) {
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
    // The new tab page focuses its own search box.
    create_tab(app, WebviewUrl::App("newtab.html".into()), false)?;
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

fn open_settings_tab(app: &AppHandle) -> Result<(), String> {
    let existing = {
        let state = app.state::<TabsState>();
        let tabs = state.lock().unwrap();
        let existing = tabs
            .list
            .iter()
            .find(|t| internal_page(&t.url).as_deref() == Some("settings"))
            .map(|t| t.id.clone());
        existing
    };
    match existing {
        Some(id) => activate(app, &id),
        None => {
            create_tab(app, WebviewUrl::App("settings.html".into()), false)?;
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
    }
}

// ---------- Navigation ----------

fn resolve_input(input: &str, search_url: &str) -> Option<Url> {
    let input = input.trim();
    if input.is_empty() {
        return None;
    }

    if let Ok(url) = Url::parse(input) {
        if matches!(url.scheme(), "http" | "https" | "file" | "about") {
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
    if input.trim().eq_ignore_ascii_case("browser://settings") {
        return open_settings_tab(&app);
    }
    let (_, search_url) = search_engine(&app);
    let url = resolve_input(&input, search_url).ok_or("empty input")?;
    active_tab(&app)?.navigate(url).map_err(|e| e.to_string())
}

#[tauri::command]
fn go_back(app: AppHandle) -> Result<(), String> {
    run_js(&app, "history.back()")
}

#[tauri::command]
fn go_forward(app: AppHandle) -> Result<(), String> {
    run_js(&app, "history.forward()")
}

#[tauri::command]
fn reload(app: AppHandle) -> Result<(), String> {
    run_js(&app, "location.reload()")
}

#[tauri::command]
fn stop(app: AppHandle) -> Result<(), String> {
    run_js(&app, "window.stop()")
}

#[tauri::command]
fn get_settings(app: AppHandle) -> Settings {
    app.state::<SettingsStore>().get()
}

#[tauri::command]
fn set_settings(app: AppHandle, settings: Settings) -> Result<(), String> {
    let saved = app.state::<SettingsStore>().set(settings)?;
    blocker::set_enabled(saved.adblock);
    let _ = app.emit("settings-changed", saved);
    Ok(())
}

#[tauri::command]
async fn open_settings(app: AppHandle) -> Result<(), String> {
    open_settings_tab(&app)
}

#[tauri::command]
fn get_filter_status(app: AppHandle) -> Result<blocker::FilterStatus, String> {
    Ok(blocker::filter_status(&filters_dir(&app)?))
}

#[tauri::command]
async fn update_filters(app: AppHandle) -> Result<blocker::FilterStatus, String> {
    let dir = filters_dir(&app)?;
    let worker_dir = dir.clone();
    let loaded = tauri::async_runtime::spawn_blocking(move || blocker::load_filters(worker_dir, true))
        .await
        .map_err(|e| e.to_string())?;

    let failed = loaded.failed;
    if loaded.lists > 0 {
        let set = loaded.set;
        app.run_on_main_thread(move || blocker::install(set))
            .map_err(|e| e.to_string())?;
    }
    if failed > 0 {
        return Err(format!("{failed} filter list(s) failed to download"));
    }
    Ok(blocker::filter_status(&dir))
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
            get_settings,
            set_settings,
            open_settings,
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
            blocker::set_enabled(app.state::<SettingsStore>().get().adblock);

            // Filter lists load in the background; the engine itself lives on the main thread.
            let filters_dir = data_dir.join("filters");
            let loader = handle.clone();
            std::thread::spawn(move || {
                let loaded = blocker::load_filters(filters_dir, false);
                let lists = loaded.lists;
                let _ = loader.run_on_main_thread(move || {
                    blocker::install(loaded.set);
                    println!("[adblock] {lists} filter lists loaded");
                });
            });

            let window = WindowBuilder::new(app, "main")
                .title("Browser")
                .inner_size(w, h)
                .min_inner_size(500.0, 300.0)
                .decorations(false)
                .visible(false)
                .build()?;

            let ui = window.add_child(
                WebviewBuilder::new("ui", WebviewUrl::App(Default::default())),
                LogicalPosition::new(0.0, 0.0),
                LogicalSize::new(w, UI_HEIGHT),
            )?;

            #[cfg(windows)]
            native::install_shortcuts(&ui, handle.clone());

            restore_session(&handle)?;

            tauri::async_runtime::spawn(check_for_update(handle.clone()));

            let layout_handle = handle.clone();
            window.on_window_event(move |event| {
                if let WindowEvent::Resized(_) = event {
                    layout(&layout_handle);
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
