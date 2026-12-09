use tauri::{
    webview::WebviewBuilder, window::WindowBuilder, LogicalPosition, LogicalSize,
    PhysicalPosition, PhysicalSize, WebviewUrl, WindowEvent,
};

const UI_HEIGHT: f64 = 76.0;

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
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

            let tab = window.add_child(
                WebviewBuilder::new(
                    "tab-1",
                    WebviewUrl::External("https://www.google.com".parse()?),
                ),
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
