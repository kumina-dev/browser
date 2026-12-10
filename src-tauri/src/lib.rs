mod blocker;
#[cfg(windows)]
mod native;

use std::sync::Mutex;

use serde::Serialize;
use tauri::{
    webview::{PageLoadEvent, WebviewBuilder},
    window::WindowBuilder,
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize,
    Url, Webview, WebviewUrl, Window, WindowEvent,
};

const UI_HEIGHT: f64 = 76.0;
const HOME_URL: &str = "https://www.google.com";
const SEARCH_URL: &str = "https://www.google.com/search";
const COSMETIC_JS: &str = include_str!("cosmetic.js");

// ---------- State ----------

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TabInfo {
    id: String,
    url: String,
    title: String,
    loading: bool,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TabsSnapshot {
    tabs: Vec<TabInfo>,
    active_id: Option<String>,
}

#[derive(Default)]
struct Tabs {
    list: Vec<TabInfo>,
    active: Option<String>,
    next_id: u32,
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
    let _ = app.emit_to("ui", "tabs-changed", snapshot(app));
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

fn create_tab(app: &AppHandle, url: Url) -> Result<String, String> {
    let window = app.get_window("main").ok_or("main window not found")?;

    let id = {
        let state = app.state::<TabsState>();
        let mut tabs = state.lock().unwrap();
        tabs.next_id += 1;
        let id = format!("tab-{}", tabs.next_id);
        tabs.list.push(TabInfo {
            id: id.clone(),
            url: url.to_string(),
            title: String::new(),
            loading: true,
        });
        id
    };

    let builder = WebviewBuilder::new(&id, WebviewUrl::External(url))
        .initialization_script(COSMETIC_JS)
        .on_page_load(|webview, payload| {
            let url = payload.url().to_string();
            let loading = matches!(payload.event(), PageLoadEvent::Started);
            update_tab(webview.app_handle(), webview.label(), |t| {
                t.url = url;
                t.loading = loading;
            });
        })
        .on_document_title_changed(|webview, title| {
            update_tab(webview.app_handle(), webview.label(), |t| t.title = title);
        });

    let (pos, size) = content_bounds(&window);
    let webview = match window.add_child(builder, pos, size) {
        Ok(wv) => wv,
        Err(e) => {
            let state = app.state::<TabsState>();
            state.lock().unwrap().list.retain(|t| t.id != id);
            return Err(e.to_string());
        }
    };

    #[cfg(windows)]
    {
        native::install_shortcuts(&webview, app.clone());
        native::install_source_tracking(&webview, app.clone());
        native::install_adblock(&webview);
        native::install_cosmetic(&webview);
    }

    activate(app, &id);
    Ok(id)
}

fn activate(app: &AppHandle, id: &str) {
    let ids: Vec<String> = {
        let state = app.state::<TabsState>();
        let mut tabs = state.lock().unwrap();
        if !tabs.list.iter().any(|t| t.id == id) {
            return;
        }
        tabs.active = Some(id.to_string());
        let ids = tabs.list.iter().map(|t| t.id.clone()).collect();
        ids
    };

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
                tabs.list.remove(idx);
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
        app.exit(0);
        return;
    }
    match next {
        Some(n) => activate(app, &n),
        None => emit_tabs(app),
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
        let target = tabs.list[(current + delta).rem_euclid(len) as usize].id.clone();
        target
    };
    activate(app, &target);
}

fn focus_address(app: &AppHandle) {
    if let Some(ui) = app.get_webview("ui") {
        let _ = ui.set_focus();
    }
    let _ = app.emit_to("ui", "focus-address", ());
}

fn open_new_tab(app: &AppHandle) -> Result<(), String> {
    let url = Url::parse(HOME_URL).map_err(|e| e.to_string())?;
    create_tab(app, url)?;
    focus_address(app);
    Ok(())
}

// ---------- Shortcuts ----------

enum Shortcut {
    NewTab,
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

fn resolve_input(input: &str) -> Option<Url> {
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

    Url::parse_with_params(SEARCH_URL, &[("q", input)]).ok()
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
fn navigate(app: AppHandle, input: String) -> Result<(), String> {
    let url = resolve_input(&input).ok_or("empty input")?;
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

// ---------- App ----------

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .manage(TabsState::default())
        .invoke_handler(tauri::generate_handler![
            get_tabs,
            new_tab,
            close_tab,
            activate_tab,
            navigate,
            go_back,
            go_forward,
            reload,
            stop
        ])
        .setup(|app| {
            let handle = app.handle().clone();
            let (w, h) = (1280.0, 800.0);

            // Filter lists load in the background; the engine itself lives on the main thread.
            let filters_dir = app.path().app_data_dir()?.join("filters");
            let loader = handle.clone();
            std::thread::spawn(move || {
                let (set, loaded) = blocker::load_filters(filters_dir);
                let _ = loader.run_on_main_thread(move || {
                    blocker::install(set);
                    println!("[adblock] {loaded} filter lists loaded");
                });
            });

            let window = WindowBuilder::new(app, "main")
                .title("Browser")
                .inner_size(w, h)
                .min_inner_size(500.0, 300.0)
                .decorations(false)
                .build()?;

            let ui = window.add_child(
                WebviewBuilder::new("ui", WebviewUrl::App(Default::default())),
                LogicalPosition::new(0.0, 0.0),
                LogicalSize::new(w, UI_HEIGHT),
            )?;

            #[cfg(windows)]
            native::install_shortcuts(&ui, handle.clone());

            create_tab(&handle, Url::parse(HOME_URL)?)?;

            window.on_window_event(move |event| {
                if let WindowEvent::Resized(_) = event {
                    layout(&handle);
                }
            });

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
