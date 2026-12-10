use serde::Serialize;
use tauri::{
    webview::{PageLoadEvent, WebviewBuilder},
    window::WindowBuilder,
    AppHandle, Emitter, LogicalPosition, LogicalSize, Manager, PhysicalPosition, PhysicalSize,
    Url, Webview, WebviewUrl, WindowEvent,
};

const UI_HEIGHT: f64 = 76.0;
const ACTIVE_TAB: &str = "tab-1";
const SEARCH_URL: &str = "https://www.google.com/search";

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct TabUpdate {
    id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    url: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    loading: Option<bool>,
}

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

fn active_tab(app: &AppHandle) -> Result<Webview, String> {
    app.get_webview(ACTIVE_TAB)
        .ok_or_else(|| "active tab not found".to_string())
}

fn run_js(app: &AppHandle, js: &str) -> Result<(), String> {
    active_tab(app)?.eval(js).map_err(|e| e.to_string())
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

#[tauri::command]
fn active_tab_info(app: AppHandle) -> Result<TabUpdate, String> {
    let tab = active_tab(&app)?;
    let url = tab.url().map_err(|e| e.to_string())?;
    Ok(TabUpdate {
        id: ACTIVE_TAB.to_string(),
        url: Some(url.to_string()),
        title: None,
        loading: None,
    })
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            navigate,
            go_back,
            go_forward,
            reload,
            stop,
            active_tab_info
        ])
        .setup(|app| {
            let (w, h) = (1280.0, 800.0);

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

            let tab_builder = WebviewBuilder::new(
                ACTIVE_TAB,
                WebviewUrl::External("https://www.google.com".parse()?),
            )
            .on_page_load(|webview, payload| {
                let update = TabUpdate {
                    id: webview.label().to_string(),
                    url: Some(payload.url().to_string()),
                    title: None,
                    loading: Some(matches!(payload.event(), PageLoadEvent::Started)),
                };
                let _ = webview.emit_to("ui", "tab-updated", update);
            })
            .on_document_title_changed(|webview, title| {
                let update = TabUpdate {
                    id: webview.label().to_string(),
                    url: None,
                    title: Some(title),
                    loading: None,
                };
                let _ = webview.emit_to("ui", "tab-updated", update);
            });

            let tab = window.add_child(
                tab_builder,
                LogicalPosition::new(0.0, UI_HEIGHT),
                LogicalSize::new(w, h - UI_HEIGHT),
            )?;

            let win = window.clone();
            window.on_window_event(move |event| {
                if let WindowEvent::Resized(size) = event {
                    let scale = win.scale_factor().unwrap_or(1.0);
                    let ui_h = (UI_HEIGHT * scale) as u32;
                    let _ = ui.set_size(PhysicalSize::new(size.width, ui_h));
                    let _ = tab.set_position(PhysicalPosition::new(0, ui_h));
                    let _ = tab.set_size(PhysicalSize::new(
                        size.width,
                        size.height.saturating_sub(ui_h),
                    ));
                }
            });

            Ok(())
        })
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
