use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Emitter, Manager, Webview};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, AddScriptToExecuteOnDocumentCreatedCompletedHandler,
    BrowserExtensionEnableCompletedHandler, ContentLoadingEventHandler,
    BrowserExtensionRemoveCompletedHandler, DOMContentLoadedEventHandler,
    ExecuteScriptCompletedHandler, FaviconChangedEventHandler,
    FindActiveMatchIndexChangedEventHandler, FindMatchCountChangedEventHandler,
    FindStartCompletedHandler, FocusChangedEventHandler, HistoryChangedEventHandler,
    NavigationCompletedEventHandler, NavigationStartingEventHandler,
    NewWindowRequestedEventHandler, ProfileAddBrowserExtensionCompletedHandler,
    ProfileGetBrowserExtensionsCompletedHandler, SourceChangedEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
    WebResourceResponseReceivedEventHandler, WindowCloseRequestedEventHandler,
    ZoomFactorChangedEventHandler, take_pwstr,
};
use windows::Win32::System::Com::IStream;
use windows::core::{HSTRING, Interface, PWSTR, w};

use crate::{
    Shortcut, activate, adopt_spare, blocker, close_tab_inner, handle_shortcut, network,
    open_from_page, open_popup_tab, prepare_spare, update_tab, zoom,
};

#[link(name = "user32")]
unsafe extern "system" {
    fn GetKeyState(vk: i32) -> i16;
    fn GetForegroundWindow() -> windows::Win32::Foundation::HWND;
    fn SetWindowPos(
        hwnd: windows::Win32::Foundation::HWND,
        after: windows::Win32::Foundation::HWND,
        x: i32,
        y: i32,
        cx: i32,
        cy: i32,
        flags: u32,
    ) -> i32;
}

const VK_TAB: u32 = 0x09;
const VK_SHIFT: i32 = 0x10;
const VK_CONTROL: i32 = 0x11;
const VK_MENU: i32 = 0x12;
const VK_LEFT: u32 = 0x25;
const VK_RIGHT: u32 = 0x27;
const VK_ESCAPE: u32 = 0x1B;

/// An extension's popup shortcut (after the browser's own, which win): the UI opens the
/// popup under its button (`extension-shortcut`).
unsafe fn extension_shortcut(
    app: &AppHandle,
    args: &ICoreWebView2AcceleratorKeyPressedEventArgs,
    key: u32,
) -> windows::core::Result<()> {
    let keys = crate::extensions::Keys {
        ctrl: unsafe { GetKeyState(VK_CONTROL) } < 0,
        alt: unsafe { GetKeyState(VK_MENU) } < 0,
        shift: unsafe { GetKeyState(VK_SHIFT) } < 0,
        key,
    };
    if !keys.ctrl && !keys.alt {
        return Ok(());
    }
    if let Some(id) = app
        .state::<crate::extensions::ExtensionStore>()
        .shortcut(keys)
    {
        unsafe { args.SetHandled(true)? };
        let _ = app.emit_to("ui", "extension-shortcut", id);
    }
    Ok(())
}

pub fn install_shortcuts(webview: &Webview, app: AppHandle) {
    let _ = webview.with_webview(move |wv| unsafe {
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };

            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            args.KeyEventKind(&mut kind)?;
            let mut key = 0u32;
            args.VirtualKey(&mut key)?;

            // Alt+Left/Right go through step_history, so they cross between internal
            // pages and websites like the toolbar buttons.
            if kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN
                && GetKeyState(VK_MENU) < 0
                && (key == VK_LEFT || key == VK_RIGHT)
            {
                args.SetHandled(true)?;
                let shortcut = if key == VK_LEFT {
                    Shortcut::Back
                } else {
                    Shortcut::Forward
                };
                let app = app.clone();
                std::thread::spawn(move || handle_shortcut(&app, shortcut));
                return Ok(());
            }

            let down = kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN
                || kind == COREWEBVIEW2_KEY_EVENT_KIND_SYSTEM_KEY_DOWN;
            if !down {
                return Ok(());
            }
            // The browser's own shortcuts are Ctrl and Ctrl+Shift ones; with Alt only
            // extensions' apply.
            if GetKeyState(VK_CONTROL) >= 0 || GetKeyState(VK_MENU) < 0 {
                return extension_shortcut(&app, &args, key);
            }
            let shift = GetKeyState(VK_SHIFT) < 0;

            let shortcut = match key {
                0x54 if shift => Shortcut::ReopenTab,
                0x54 => Shortcut::NewTab,
                0x57 => Shortcut::CloseTab,
                0x4C => Shortcut::FocusAddress,
                0x46 => Shortcut::Find,
                0x48 => Shortcut::History,
                0x44 => Shortcut::Bookmark,
                VK_TAB if shift => Shortcut::PrevTab,
                VK_TAB => Shortcut::NextTab,
                _ => return extension_shortcut(&app, &args, key),
            };

            args.SetHandled(true)?;
            let app = app.clone();
            std::thread::spawn(move || handle_shortcut(&app, shortcut));
            Ok(())
        }));

        let mut token = Default::default();
        let _ = wv
            .controller()
            .add_AcceleratorKeyPressed(&handler, &mut token);
    });
}

/// Catches URL changes that don't trigger a page load (YouTube, other SPAs).
pub fn install_source_tracking(webview: &Webview, app: AppHandle) {
    let id = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };

        let handler = SourceChangedEventHandler::create(Box::new(move |sender, _| {
            let Some(sender) = sender else {
                return Ok(());
            };
            let mut src = PWSTR::null();
            sender.Source(&mut src)?;
            let url = take_pwstr(src);
            crate::record_visit(&app, &id, &url);
            update_tab(&app, &id, |t| t.url = url);
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_SourceChanged(&handler, &mut token);
    });
}

fn request_type(ctx: COREWEBVIEW2_WEB_RESOURCE_CONTEXT) -> Option<&'static str> {
    Some(match ctx {
        // Never block page navigations themselves.
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_DOCUMENT => return None,
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_STYLESHEET => "stylesheet",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_IMAGE => "image",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_MEDIA => "media",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FONT => "font",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_SCRIPT => "script",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_XML_HTTP_REQUEST => "xhr",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_FETCH => "fetch",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_WEBSOCKET => "websocket",
        COREWEBVIEW2_WEB_RESOURCE_CONTEXT_PING => "ping",
        _ => "other",
    })
}

/// Also counts the requests it lets through, for the network activity dot.
pub fn install_adblock(webview: &Webview, app: AppHandle) {
    let id = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };

        // Where the tab's navigation in progress goes (redirects included), for `request_page`,
        // with its id. Forgotten when it completes, cancelled ones (downloads) included; a
        // superseded navigation completing doesn't clear the newer one's.
        let navigating: Arc<Mutex<(u64, String)>> = Default::default();
        let target = navigating.clone();
        let starting = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let (mut nav, mut uri) = (0, PWSTR::null());
                args.NavigationId(&mut nav)?;
                args.Uri(&mut uri)?;
                *target.lock().unwrap() = (nav, take_pwstr(uri));
            }
            Ok(())
        }));
        let done = navigating.clone();
        let completed = NavigationCompletedEventHandler::create(Box::new(move |_, args| {
            if let Some(args) = args {
                let mut nav = 0;
                args.NavigationId(&mut nav)?;
                let mut target = done.lock().unwrap();
                if target.0 == nav {
                    target.1.clear();
                }
            }
            Ok(())
        }));
        let mut token = Default::default();
        let _ = core.add_NavigationStarting(&starting, &mut token);
        let _ = core.add_NavigationCompleted(&completed, &mut token);
        let Ok(env) = core.cast::<ICoreWebView2_2>().and_then(|c| c.Environment()) else {
            return;
        };

        // Intercept everything, including iframes and workers when supported.
        match core.cast::<ICoreWebView2_22>() {
            Ok(core22) => {
                let _ = core22.AddWebResourceRequestedFilterWithRequestSourceKinds(
                    w!("*"),
                    COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL,
                    COREWEBVIEW2_WEB_RESOURCE_REQUEST_SOURCE_KINDS_ALL,
                );
            }
            Err(_) => {
                let _ = core
                    .AddWebResourceRequestedFilter(w!("*"), COREWEBVIEW2_WEB_RESOURCE_CONTEXT_ALL);
            }
        }

        let handler = WebResourceRequestedEventHandler::create(Box::new(move |sender, args| {
            let (Some(sender), Some(args)) = (sender, args) else {
                return Ok(());
            };

            let mut ctx = COREWEBVIEW2_WEB_RESOURCE_CONTEXT::default();
            args.ResourceContext(&mut ctx)?;
            let Some(kind) = request_type(ctx) else {
                return Ok(());
            };

            let mut uri = PWSTR::null();
            args.Request()?.Uri(&mut uri)?;
            let uri = take_pwstr(uri);

            let mut src = PWSTR::null();
            sender.Source(&mut src)?;
            let source = take_pwstr(src);
            let page = {
                let navigating = navigating.lock().unwrap();
                blocker::request_page(&uri, kind, &navigating.1, &source).to_string()
            };

            if blocker::should_block(&uri, &page, kind) {
                let response =
                    env.CreateWebResourceResponse(None::<&IStream>, 403, w!("Blocked"), w!(""))?;
                args.SetResponse(&response)?;
                network::blocked(&app, &id);
            } else {
                network::started(&app, &id, uri);
            }
            Ok(())
        }));

        let _ = core.add_WebResourceRequested(&handler, &mut token);
    });
}

/// Runs the scriptlets for the page a navigation goes to at document start, before the
/// page's own scripts (YouTube's ads need that): registered when the navigation starts,
/// replacing the previous page's.
pub fn install_scriptlets(webview: &Webview) {
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };
        // The navigation count and the registered script's id. A registration that completes
        // after a newer navigation started is removed again.
        let state: Arc<Mutex<(u64, Option<String>)>> = Default::default();

        let handler = NavigationStartingEventHandler::create(Box::new(move |sender, args| {
            let (Some(sender), Some(args)) = (sender, args) else {
                return Ok(());
            };
            let navigation = {
                let mut state = state.lock().unwrap();
                state.0 += 1;
                if let Some(id) = state.1.take() {
                    let _ = sender.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id));
                }
                state.0
            };

            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            let Some(script) = blocker::page_script(&take_pwstr(uri)) else {
                return Ok(());
            };

            let (state, core) = (state.clone(), sender.clone());
            let done = AddScriptToExecuteOnDocumentCreatedCompletedHandler::create(Box::new(
                move |result, id| {
                    if result.is_err() {
                        return Ok(());
                    }
                    let mut state = state.lock().unwrap();
                    if state.0 == navigation {
                        state.1 = Some(id);
                    } else {
                        let _ = core.RemoveScriptToExecuteOnDocumentCreated(&HSTRING::from(id));
                    }
                    Ok(())
                },
            ));
            sender.AddScriptToExecuteOnDocumentCreated(&HSTRING::from(script), &done)?;
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_NavigationStarting(&handler, &mut token);
    });
}

#[derive(serde::Deserialize)]
struct CosmeticRequest {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    first: bool,
    #[serde(default)]
    classes: Vec<String>,
    #[serde(default)]
    ids: Vec<String>,
}

pub fn install_cosmetic(webview: &Webview) {
    let tab = webview.clone();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };

        let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };

            let mut raw = PWSTR::null();
            if args.TryGetWebMessageAsString(&mut raw).is_err() {
                return Ok(());
            }
            let Ok(msg) = serde_json::from_str::<CosmeticRequest>(&take_pwstr(raw)) else {
                return Ok(());
            };
            if msg.kind != "browser-cosmetic" {
                return Ok(());
            }

            let mut src = PWSTR::null();
            args.Source(&mut src)?;
            let url = take_pwstr(src);

            let selectors = blocker::cosmetic_selectors(&url, &msg.classes, &msg.ids, msg.first);
            if !selectors.is_empty() {
                if let Ok(json) = serde_json::to_string(&selectors) {
                    let _ = tab.eval(format!(
                        "window.__browserCosmeticHide && window.__browserCosmeticHide({json})"
                    ));
                }
            }
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_WebMessageReceived(&handler, &mut token);
    });
}

#[derive(serde::Deserialize)]
struct OpenRequest {
    kind: String,
    #[serde(default)]
    url: String,
    /// "browser-history": the mouse's back (true) or forward button.
    #[serde(default)]
    back: bool,
}

/// Messages from links.js: Ctrl+click and middle-click open a background tab.
pub fn install_background_links(webview: &Webview, app: AppHandle) {
    let id = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };

        let handler = WebMessageReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };

            let mut raw = PWSTR::null();
            if args.TryGetWebMessageAsString(&mut raw).is_err() {
                return Ok(());
            }
            let Ok(msg) = serde_json::from_str::<OpenRequest>(&take_pwstr(raw)) else {
                return Ok(());
            };
            if msg.kind == "browser-history" {
                // WebView2 handles the button within the webview; this only crosses
                // when its own history has run out. A thread: crossing makes a webview.
                let (handle, id) = (app.clone(), id.clone());
                std::thread::spawn(move || crate::cross_history(&handle, &id, msg.back));
                return Ok(());
            }
            if msg.kind != "browser-open-background" {
                return Ok(());
            }
            let Ok(url) = tauri::Url::parse(&msg.url) else {
                return Ok(());
            };

            // Queued: creating a webview inside WebView2's own event handler isn't safe.
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || open_from_page(&handle, url, true));
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_WebMessageReceived(&handler, &mut token);
    });
}

/// Keeps the tab's favicon URL in step with the page.
pub fn install_favicon(webview: &Webview, app: AppHandle) {
    let id = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };
        let Ok(core) = core.cast::<ICoreWebView2_15>() else {
            return;
        };

        let handler = FaviconChangedEventHandler::create(Box::new(move |sender, _| {
            let Some(sender) = sender else {
                return Ok(());
            };
            let sender: ICoreWebView2_15 = sender.cast()?;
            let mut uri = PWSTR::null();
            sender.FaviconUri(&mut uri)?;
            let favicon = take_pwstr(uri);
            crate::record_favicon(&app, &id, &favicon);
            update_tab(&app, &id, |t| t.favicon = favicon);
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_FaviconChanged(&handler, &mut token);
    });
}

/// Drives the tab's `loading` flag from the moment a navigation starts, not when content arrives.
pub fn install_loading(webview: &Webview, app: AppHandle) {
    let id = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };
        // A superseded navigation completes after the new one started; only the latest may clear it.
        let current = Arc::new(AtomicU64::new(0));

        let (start_app, start_id, start_current) = (app.clone(), id.clone(), current.clone());
        let starting = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let mut nav = 0;
            args.NavigationId(&mut nav)?;
            start_current.store(nav, Ordering::Relaxed);
            update_tab(&start_app, &start_id, |t| t.loading = true);
            network::reset(&start_app, &start_id);
            Ok(())
        }));

        let loading_id = id.clone();
        let content = ContentLoadingEventHandler::create(Box::new(move |_, _| {
            network::new_page(&loading_id);
            Ok(())
        }));

        let completed = NavigationCompletedEventHandler::create(Box::new(move |sender, args| {
            let (Some(sender), Some(args)) = (sender, args) else {
                return Ok(());
            };
            let mut nav = 0;
            args.NavigationId(&mut nav)?;
            if nav == current.load(Ordering::Relaxed) {
                update_tab(&app, &id, |t| t.loading = false);
                // A new page: search it again if the tab's find box is open.
                if let Some(term) = crate::find_term(&app, &id) {
                    let _ = start_find(&sender, &term);
                }
            }
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_NavigationStarting(&starting, &mut token);
        let _ = core.add_ContentLoading(&content, &mut token);
        let _ = core.add_NavigationCompleted(&completed, &mut token);
    });
}

/// COM objects carried to a later turn of the main thread's event loop. They never
/// leave the main thread: they're created in a WebView2 event and used from
/// run_on_main_thread or with_webview, which both run there.
struct OnMainThread<T>(T);
unsafe impl<T> Send for OnMainThread<T> {}
impl<T> OnMainThread<T> {
    // A method, so closures capture the whole wrapper and not its non-Send field.
    fn into_inner(self) -> T {
        self.0
    }
}

// ---------- Extension popup ----------

/// Closes the extension popup on window.close() or Esc.
pub fn install_ext_popup(webview: &Webview, app: AppHandle) {
    let _ = webview.with_webview(move |wv| unsafe {
        let controller = wv.controller();
        let Ok(core) = controller.CoreWebView2() else {
            return;
        };
        // All queued: closing a webview inside its own event isn't safe.
        let close = move |app: &AppHandle, refocus: bool| {
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || crate::close_ext_popup(&handle, refocus));
        };

        let handle = app.clone();
        let window_close = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
            close(&handle, true);
            Ok(())
        }));
        let mut token = Default::default();
        let _ = core.add_WindowCloseRequested(&window_close, &mut token);

        let keys = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            args.KeyEventKind(&mut kind)?;
            let mut key = 0u32;
            args.VirtualKey(&mut key)?;
            if kind == COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN && key == VK_ESCAPE {
                args.SetHandled(true)?;
                close(&app, true);
            }
            Ok(())
        }));
        let _ = controller.add_AcceleratorKeyPressed(&keys, &mut token);
    });
}

/// Whether the browser's window is the one in front.
pub fn in_front(app: &AppHandle) -> bool {
    let Some(hwnd) = app.get_window("main").and_then(|w| w.hwnd().ok()) else {
        return false;
    };
    unsafe { GetForegroundWindow() }.0 == hwnd.0
}

/// A click anywhere else in the browser closes the extension popup: installed on every
/// other webview. (The popup's own LostFocus can't be used: it fires as soon as the popup
/// is focused, without any of our webviews taking the focus.)
pub fn focus_closes_ext_popup(webview: &Webview, app: AppHandle) {
    let _ = webview.with_webview(move |wv| unsafe {
        let got = FocusChangedEventHandler::create(Box::new(move |_, _| {
            // Queued: closing a webview inside a WebView2 event isn't safe.
            let handle = app.clone();
            let _ = app.run_on_main_thread(move || crate::close_ext_popup(&handle, false));
            Ok(())
        }));
        let mut token = Default::default();
        let _ = wv.controller().add_GotFocus(&got, &mut token);
    });
}

/// Called once with a measured page size, from wherever measuring ends.
type Measured = Arc<Mutex<Option<Box<dyn FnOnce(Option<(f64, f64)>) + Send>>>>;

fn measured(done: impl FnOnce(Option<(f64, f64)>) + Send + 'static) -> Measured {
    Arc::new(Mutex::new(Some(Box::new(done))))
}

fn finish(done: &Measured, size: Option<(f64, f64)>) {
    if let Some(done) = done.lock().unwrap().take() {
        done(size);
    }
}

/// The width and height (CSS pixels) the page's content takes.
unsafe fn measure_core(core: &ICoreWebView2, done: Measured) {
    const SCRIPT: &str = r#"(() => {
        const d = document.documentElement, b = document.body;
        return [Math.max(d.scrollWidth, b ? b.scrollWidth : 0),
                Math.max(d.scrollHeight, b ? b.scrollHeight : 0)];
    })()"#;
    let failed = done.clone();
    let handler = ExecuteScriptCompletedHandler::create(Box::new(move |_, json| {
        let size = serde_json::from_str::<Option<(f64, f64)>>(&json)
            .ok()
            .flatten();
        finish(&done, size);
        Ok(())
    }));
    if unsafe { core.ExecuteScript(&HSTRING::from(SCRIPT), &handler) }.is_err() {
        finish(&failed, None);
    }
}

/// The page's content size now.
pub fn measure_page(webview: &Webview, done: impl FnOnce(Option<(f64, f64)>) + Send + 'static) {
    let done = measured(done);
    let failed = done.clone();
    let queued = webview.with_webview(move |wv| unsafe {
        match wv.controller().CoreWebView2() {
            Ok(core) => measure_core(&core, done),
            Err(_) => finish(&done, None),
        }
    });
    if queued.is_err() {
        finish(&failed, None);
    }
}

/// The page's content size as soon as its HTML and styles are in (DOMContentLoaded),
/// before its scripts adapt it to the window. Some popups (Proton Pass) size themselves to
/// whatever window they get, so measuring later only gives back the window's own size.
pub fn measure_when_loaded(
    webview: &Webview,
    done: impl FnOnce(Option<(f64, f64)>) + Send + 'static,
) {
    let done = measured(done);
    let failed = done.clone();
    let queued = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return finish(&done, None);
        };
        let Ok(core2) = core.cast::<ICoreWebView2_2>() else {
            return finish(&done, None);
        };
        let handler = DOMContentLoadedEventHandler::create(Box::new(move |sender, _| {
            if let Some(sender) = sender {
                measure_core(&sender, done.clone());
            }
            Ok(())
        }));
        let mut token = Default::default();
        let _ = core2.add_DOMContentLoaded(&handler, &mut token);
    });
    if queued.is_err() {
        finish(&failed, None);
    }
}

// ---------- Spare tab for new windows ----------

/// The environment every web tab is created with, so the spare fits any page's new window.
static SHARED_ENV: Mutex<Option<OnMainThread<ICoreWebView2Environment>>> = Mutex::new(None);

/// A spare that was handed over and may still be holding its request open: its label.
static ADOPTED: Mutex<Option<String>> = Mutex::new(None);

thread_local! {
    /// The ready spare: its label and its CoreWebView2. Main thread only.
    static SPARE: std::cell::RefCell<Option<(String, ICoreWebView2)>> =
        const { std::cell::RefCell::new(None) };
}

pub fn shared_environment() -> Option<ICoreWebView2Environment> {
    SHARED_ENV.lock().unwrap().as_ref().map(|e| e.0.clone())
}

/// The first web tab's environment becomes the shared one, and the first spare is made from it.
pub fn share_environment(webview: &Webview, app: AppHandle) {
    if SHARED_ENV.lock().unwrap().is_some() {
        return;
    }
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };
        let Ok(env) = core.cast::<ICoreWebView2_2>().and_then(|c| c.Environment()) else {
            return;
        };
        {
            let mut shared = SHARED_ENV.lock().unwrap();
            if shared.is_some() {
                return;
            }
            *shared = Some(OnMainThread(env));
        }
        std::thread::spawn(move || prepare_spare(&app));
    });
}

/// Keeps a freshly made spare ready to be handed over.
pub fn keep_spare(webview: &Webview, app: AppHandle) {
    let label = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };
        // Once handed over, its first loaded page means the request that took it is done.
        let mine = label.clone();
        let handler = NavigationCompletedEventHandler::create(Box::new(move |_, _| {
            spare_settled(&app, &mine);
            Ok(())
        }));
        let mut token = Default::default();
        let _ = core.add_NavigationCompleted(&handler, &mut token);
        SPARE.with(|s| *s.borrow_mut() = Some((label, core)));
    });
}

/// Gives the ready spare to a new-window request. None if there's none or WebView2 refuses it.
unsafe fn hand_over_spare(args: &ICoreWebView2NewWindowRequestedEventArgs) -> Option<String> {
    let (label, core) = SPARE.with(|s| s.borrow_mut().take())?;
    match unsafe { args.SetNewWindow(&core) } {
        Ok(()) => {
            *ADOPTED.lock().unwrap() = Some(label.clone());
            Some(label)
        }
        Err(e) => {
            eprintln!("[tabs] spare refused: {e}");
            SPARE.with(|s| *s.borrow_mut() = Some((label, core)));
            None
        }
    }
}

/// The handed-over spare `id` loaded its first page, or went away: make the next one. Not
/// earlier, because creating a webview while its request is open never finishes.
pub fn spare_settled(app: &AppHandle, id: &str) {
    {
        let mut adopted = ADOPTED.lock().unwrap();
        if adopted.as_deref() != Some(id) {
            return;
        }
        *adopted = None;
    }
    let handle = app.clone();
    std::thread::spawn(move || prepare_spare(&handle));
}

/// window.open and target=_blank open a tab that stays linked to the page that opened
/// it, so login popups can report back and close themselves.
pub fn install_popups(webview: &Webview, app: AppHandle) {
    let opener = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };

        let handler = NewWindowRequestedEventHandler::create(Box::new(move |sender, args| {
            let (Some(sender), Some(args)) = (sender, args) else {
                return Ok(());
            };
            // No WebView2 popup window, whatever happens below.
            args.SetHandled(true)?;

            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            let Ok(url) = tauri::Url::parse(&take_pwstr(uri)) else {
                return Ok(());
            };
            let linkable = matches!(url.scheme(), "http" | "https" | "chrome-extension")
                || url.as_str() == "about:blank";
            if !linkable {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || open_from_page(&handle, url, false));
                return Ok(());
            }

            // The spare made in advance takes the window at once. Extensions need this: their
            // tabs.create blocks creating any webview until the window exists.
            if let Some(label) = hand_over_spare(&args) {
                let (handle, opener) = (app.clone(), opener.clone());
                let _ = app.run_on_main_thread(move || {
                    adopt_spare(&handle, &label);
                    if let Some(tab) = handle.get_webview(&label) {
                        install_window_close(&tab, handle.clone(), opener);
                    }
                });
                return Ok(());
            }

            // Creating a webview inside WebView2's own event handler deadlocks: hold the
            // request open with a deferral and finish it on the next turn of the loop.
            let environment = sender.cast::<ICoreWebView2_2>()?.Environment()?;
            let deferral = args.GetDeferral()?;
            let pending = OnMainThread((args.clone(), deferral, environment));
            let (handle, opener) = (app.clone(), opener.clone());
            let _ = app.run_on_main_thread(move || {
                let (args, deferral, environment) = pending.into_inner();
                let tab = match open_popup_tab(&handle, environment) {
                    Ok(tab) => tab,
                    Err(e) => {
                        eprintln!("[tabs] could not open popup: {e}");
                        let _ = deferral.Complete();
                        return;
                    }
                };
                install_window_close(&tab, handle, opener);
                let pending = OnMainThread((args, deferral));
                let _ = tab.with_webview(move |wv| {
                    let (args, deferral) = pending.into_inner();
                    if let Ok(core) = wv.controller().CoreWebView2() {
                        let _ = args.SetNewWindow(&core);
                    }
                    let _ = deferral.Complete();
                });
            });
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_NewWindowRequested(&handler, &mut token);
    });
}

/// A popup's window.close() closes its tab and goes back to the tab that opened it.
fn install_window_close(webview: &Webview, app: AppHandle, opener: String) {
    let id = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };

        let handler = WindowCloseRequestedEventHandler::create(Box::new(move |_, _| {
            // Queued: closing the webview from inside its own event isn't safe.
            let (handle, id, opener) = (app.clone(), id.clone(), opener.clone());
            let _ = app.run_on_main_thread(move || {
                close_tab_inner(&handle, &id);
                activate(&handle, &opener);
            });
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_WindowCloseRequested(&handler, &mut token);
    });
}

/// Responses for the network activity dot; requests are counted in install_adblock.
pub fn install_network(webview: &Webview, app: AppHandle) {
    let id = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };
        let Ok(core) = core.cast::<ICoreWebView2_2>() else {
            return;
        };

        let handler = WebResourceResponseReceivedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let mut uri = PWSTR::null();
            args.Request()?.Uri(&mut uri)?;
            network::finished(&app, &id, &take_pwstr(uri));
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_WebResourceResponseReceived(&handler, &mut token);
    });
}

/// Back/forward availability for the toolbar buttons.
pub fn install_history(webview: &Webview, app: AppHandle) {
    let id = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };

        let handler = HistoryChangedEventHandler::create(Box::new(move |sender, _| {
            let Some(sender) = sender else {
                return Ok(());
            };
            let (mut back, mut forward) = (false.into(), false.into());
            sender.CanGoBack(&mut back)?;
            sender.CanGoForward(&mut forward)?;
            update_tab(&app, &id, |t| {
                t.cross.can_go_back = back.as_bool();
                t.cross.can_go_forward = forward.as_bool();
                t.refresh_history();
            });
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_HistoryChanged(&handler, &mut token);
    });
}

fn set_zoom(controller: &ICoreWebView2Controller, level: f64) -> windows::core::Result<()> {
    let mut current = 1.0;
    unsafe {
        controller.ZoomFactor(&mut current)?;
        if (current - level).abs() > 0.001 {
            controller.SetZoomFactor(level)?;
        }
    }
    Ok(())
}

/// Per-site zoom: a tab that moves to another host gets that host's saved level; a zoom
/// change is saved for the tab's host and applied to the host's other open tabs.
pub fn install_zoom(webview: &Webview, app: AppHandle) {
    let id = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let controller = wv.controller();
        let Ok(core) = controller.CoreWebView2() else {
            return;
        };

        let last_host: Arc<Mutex<Option<String>>> = Default::default();
        let (src_app, src_id, src_controller) = (app.clone(), id.clone(), controller.clone());
        let source = SourceChangedEventHandler::create(Box::new(move |sender, _| {
            let Some(sender) = sender else {
                return Ok(());
            };
            let mut src = PWSTR::null();
            sender.Source(&mut src)?;
            let host = zoom::host(&take_pwstr(src));
            {
                let mut last = last_host.lock().unwrap();
                if *last == host {
                    return Ok(());
                }
                *last = host.clone();
            }
            let level = host.map_or(1.0, |h| src_app.state::<zoom::ZoomStore>().get(&h));
            set_zoom(&src_controller, level)?;
            update_tab(&src_app, &src_id, |t| t.zoom = level);
            Ok(())
        }));

        let page = core.clone();
        let changed = ZoomFactorChangedEventHandler::create(Box::new(move |sender, _| {
            let Some(sender) = sender else {
                return Ok(());
            };
            let mut level = 1.0;
            sender.ZoomFactor(&mut level)?;
            update_tab(&app, &id, |t| t.zoom = level);

            let mut src = PWSTR::null();
            page.Source(&mut src)?;
            let Some(host) = zoom::host(&take_pwstr(src)) else {
                return Ok(());
            };
            // Unchanged means this tab is following a level set elsewhere: don't spread it again.
            if app.state::<zoom::ZoomStore>().set(&host, level) {
                spread_zoom(&app, &id, &host, level);
            }
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_SourceChanged(&source, &mut token);
        let _ = controller.add_ZoomFactorChanged(&changed, &mut token);
    });
}

/// Applies a host's new zoom level to its other open tabs.
fn spread_zoom(app: &AppHandle, from: &str, host: &str, level: f64) {
    let ids: Vec<String> = {
        let state = app.state::<crate::TabsState>();
        let tabs = state.lock().unwrap();
        tabs.list
            .iter()
            .filter(|t| t.id != from && zoom::host(&t.url).as_deref() == Some(host))
            .map(|t| t.id.clone())
            .collect()
    };
    for id in ids {
        if let Some(webview) = app.get_webview(&id) {
            let _ = webview.with_webview(move |wv| {
                let _ = set_zoom(&wv.controller(), level);
            });
        }
    }
}

// ---------- Find in page ----------

fn tab_find(core: &ICoreWebView2) -> windows::core::Result<ICoreWebView2Find> {
    unsafe { core.cast::<ICoreWebView2_28>()?.Find() }
}

/// Starts (or replaces) the tab's find session. An empty term just clears the highlights.
fn start_find(core: &ICoreWebView2, term: &str) -> windows::core::Result<()> {
    let find = tab_find(core)?;
    unsafe {
        if term.is_empty() {
            return find.Stop();
        }
        let env = core
            .cast::<ICoreWebView2_2>()?
            .Environment()?
            .cast::<ICoreWebView2Environment15>()?;
        let options = env.CreateFindOptions()?;
        options.SetFindTerm(&HSTRING::from(term))?;
        options.SetSuppressDefaultFindDialog(true)?;
        options.SetShouldHighlightAllMatches(true)?;
        let done = FindStartCompletedHandler::create(Box::new(|_| Ok(())));
        find.Start(&options, &done)
    }
}

pub fn find_start(webview: &Webview, term: String) {
    let _ = webview.with_webview(move |wv| {
        if let Ok(core) = unsafe { wv.controller().CoreWebView2() } {
            let _ = start_find(&core, &term);
        }
    });
}

pub fn find_step(webview: &Webview, forward: bool) {
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(find) = wv.controller().CoreWebView2().and_then(|c| tab_find(&c)) else {
            return;
        };
        let _ = if forward {
            find.FindNext()
        } else {
            find.FindPrevious()
        };
    });
}

pub fn find_stop(webview: &Webview) {
    let _ = webview.with_webview(|wv| unsafe {
        if let Ok(find) = wv.controller().CoreWebView2().and_then(|c| tab_find(&c)) {
            let _ = find.Stop();
        }
    });
}

/// Match count and current match go to the tab's find state for the find box.
pub fn install_find(webview: &Webview, app: AppHandle) {
    let id = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(find) = wv.controller().CoreWebView2().and_then(|c| tab_find(&c)) else {
            return;
        };

        let report = move |find: &ICoreWebView2Find| -> windows::core::Result<()> {
            let (mut matches, mut active) = (0, -1);
            find.MatchCount(&mut matches)?;
            find.ActiveMatchIndex(&mut active)?;
            update_tab(&app, &id, |t| {
                if let Some(state) = &mut t.find {
                    state.matches = matches;
                    state.active = active;
                }
            });
            Ok(())
        };
        let report_count = report.clone();

        let count = FindMatchCountChangedEventHandler::create(Box::new(move |sender, _| {
            sender.map_or(Ok(()), |f| report_count(&f))
        }));
        let index = FindActiveMatchIndexChangedEventHandler::create(Box::new(move |sender, _| {
            sender.map_or(Ok(()), |f| report(&f))
        }));

        let mut token = Default::default();
        let _ = find.add_MatchCountChanged(&count, &mut token);
        let _ = find.add_ActiveMatchIndexChanged(&index, &mut token);
    });
}

/// Puts a child webview above its siblings (later webviews are created on top).
pub fn raise(webview: &Webview) {
    const SWP_NOSIZE: u32 = 0x1;
    const SWP_NOMOVE: u32 = 0x2;
    const SWP_NOACTIVATE: u32 = 0x10;
    let _ = webview.with_webview(|wv| unsafe {
        let mut hwnd = windows::Win32::Foundation::HWND::default();
        if wv.controller().ParentWindow(&mut hwnd).is_ok() {
            // HWND_TOP is a null handle.
            SetWindowPos(
                hwnd,
                Default::default(),
                0,
                0,
                0,
                0,
                SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE,
            );
        }
    });
}

/// Internal pages and websites live in different webviews (see crate::cross). A navigation
/// over that line is cancelled here and done again in a webview of the other kind.
pub fn install_crossing(webview: &Webview, app: AppHandle, internal: bool) {
    let id = webview.label().to_string();
    let _ = webview.with_webview(move |wv| unsafe {
        let Ok(core) = wv.controller().CoreWebView2() else {
            return;
        };

        let handler = NavigationStartingEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };
            let mut uri = PWSTR::null();
            args.Uri(&mut uri)?;
            let target = take_pwstr(uri);
            let page = crate::internal_page(&target);

            if page.is_some() != internal {
                args.SetCancel(true)?;
                let url = match page {
                    Some(page) => format!("browser://{page}"),
                    None => target,
                };
                // Off this handler: closing and creating webviews inside a WebView2 event
                // deadlocks, and so does creating one on the main thread right after a close.
                let (handle, id) = (app.clone(), id.clone());
                std::thread::spawn(move || crate::cross_to(&handle, &id, url));
                return Ok(());
            }

            if let Ok(args) = args.cast::<ICoreWebView2NavigationStartingEventArgs3>() {
                let mut kind = COREWEBVIEW2_NAVIGATION_KIND::default();
                args.NavigationKind(&mut kind)?;
                if kind == COREWEBVIEW2_NAVIGATION_KIND_NEW_DOCUMENT {
                    crate::new_document(&app, &id);
                }
            }
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_NavigationStarting(&handler, &mut token);
    });
}

// ---------- Extensions ----------

thread_local! {
    /// The tabs' WebView2 profile, picked up from the first web tab. Main thread only.
    static PROFILE: std::cell::RefCell<Option<ICoreWebView2Profile7>> =
        const { std::cell::RefCell::new(None) };
}

/// Called back with the result of an extension change.
pub type Done = Box<dyn FnOnce(Result<(), String>) + Send>;

type Installed = Vec<(String, bool, ICoreWebView2BrowserExtension)>;

/// The first web tab brings the tabs' profile: the installed extensions (extensions.rs)
/// are loaded into it, and later changes go straight to it.
pub fn install_extensions(webview: &Webview, app: AppHandle) {
    let _ = webview.with_webview(move |wv| unsafe {
        if PROFILE.with(|p| p.borrow().is_some()) {
            return;
        }
        let profile = match wv
            .controller()
            .CoreWebView2()
            .and_then(|c| c.cast::<ICoreWebView2_13>())
            .and_then(|c| c.Profile())
            .and_then(|p| p.cast::<ICoreWebView2Profile7>())
        {
            Ok(profile) => profile,
            Err(e) => return eprintln!("[ext] no extension support: {e}"),
        };
        PROFILE.with(|p| *p.borrow_mut() = Some(profile.clone()));

        let store = app.state::<crate::extensions::ExtensionStore>();
        let wanted: Vec<_> = store
            .list()
            .into_iter()
            .map(|e| (store.folder(&e.id), e))
            .collect();
        let added = profile.clone();
        with_installed(&profile, move |installed| {
            let installed = match installed {
                Ok(installed) => installed,
                Err(e) => return eprintln!("[ext] {e}"),
            };
            for (folder, ext) in wanted {
                let log = |what: &'static str, id: String| -> Done {
                    Box::new(move |r| {
                        if let Err(e) = r {
                            eprintln!("[ext] could not {what} {id}: {e}");
                        }
                    })
                };
                match installed.iter().find(|(id, ..)| *id == ext.id) {
                    None => add_extension(&added, &folder, ext.enabled, log("load", ext.id)),
                    Some((_, on, handle)) if *on != ext.enabled => {
                        set_extension_enabled(handle, ext.enabled, log("switch", ext.id))
                    }
                    Some(_) => {}
                }
            }
        });
    });
}

/// Loads an extension into the tabs' profile. Adding one that's already there loads it again
/// from `folder` and keeps its data (sign-ins, settings); removing it first would delete them.
/// Without a web tab yet, install_extensions loads it with the first one.
pub fn extension_load(app: &AppHandle, folder: std::path::PathBuf, enabled: bool, done: Done) {
    let _ = app.run_on_main_thread(move || unsafe {
        match PROFILE.with(|p| p.borrow().clone()) {
            Some(profile) => add_extension(&profile, &folder, enabled, done),
            None => done(Ok(())),
        }
    });
}

/// Takes an extension out of the tabs' profile, if it's loaded.
pub fn extension_unload(app: &AppHandle, id: String, done: Done) {
    with_loaded(app, id, done, |ext, done| unsafe {
        remove_extension(ext, done)
    });
}

pub fn extension_set_enabled(app: &AppHandle, id: String, enabled: bool, done: Done) {
    with_loaded(app, id, done, move |ext, done| unsafe {
        set_extension_enabled(ext, enabled, done)
    });
}

/// Runs `f` on the loaded extension with this ID; Ok if there's none (or no profile yet).
fn with_loaded(
    app: &AppHandle,
    id: String,
    done: Done,
    f: impl FnOnce(&ICoreWebView2BrowserExtension, Done) + Send + 'static,
) {
    let _ = app.run_on_main_thread(move || unsafe {
        let Some(profile) = PROFILE.with(|p| p.borrow().clone()) else {
            return done(Ok(()));
        };
        with_installed(&profile, move |installed| match installed {
            Ok(list) => match list.iter().find(|(i, ..)| *i == id) {
                Some((_, _, ext)) => f(ext, done),
                None => done(Ok(())),
            },
            Err(e) => done(Err(e)),
        });
    });
}

/// Calls `f` once with the profile's extensions: ID, whether it's on, and the handle.
unsafe fn with_installed(
    profile: &ICoreWebView2Profile7,
    f: impl FnOnce(Result<Installed, String>) + 'static,
) {
    let f = std::rc::Rc::new(std::cell::RefCell::new(Some(f)));
    let callback = f.clone();
    let handler =
        ProfileGetBrowserExtensionsCompletedHandler::create(Box::new(move |result, list| {
            let installed = match (result, list) {
                (Ok(()), Some(list)) => {
                    unsafe { read_extensions(&list) }.map_err(|e| e.to_string())
                }
                (r, _) => Err(format!("could not list extensions: {r:?}")),
            };
            if let Some(f) = callback.borrow_mut().take() {
                f(installed);
            }
            Ok(())
        }));
    if let Err(e) = unsafe { profile.GetBrowserExtensions(&handler) } {
        if let Some(f) = f.borrow_mut().take() {
            f(Err(format!("could not list extensions: {e}")));
        }
    }
}

unsafe fn read_extensions(
    list: &ICoreWebView2BrowserExtensionList,
) -> windows::core::Result<Installed> {
    let mut count = 0;
    unsafe { list.Count(&mut count)? };
    let mut out = Vec::new();
    for i in 0..count {
        let ext = unsafe { list.GetValueAtIndex(i)? };
        let mut id = PWSTR::null();
        let mut enabled = windows::core::BOOL::default();
        unsafe {
            ext.Id(&mut id)?;
            ext.IsEnabled(&mut enabled)?;
        }
        out.push((take_pwstr(id), enabled.as_bool(), ext));
    }
    Ok(out)
}

unsafe fn add_extension(
    profile: &ICoreWebView2Profile7,
    folder: &std::path::Path,
    enabled: bool,
    done: Done,
) {
    let done = std::rc::Rc::new(std::cell::RefCell::new(Some(done)));
    let callback = done.clone();
    let handler =
        ProfileAddBrowserExtensionCompletedHandler::create(Box::new(move |result, ext| {
            let Some(done) = callback.borrow_mut().take() else {
                return Ok(());
            };
            match (result, ext) {
                (Ok(()), Some(ext)) if !enabled => unsafe {
                    set_extension_enabled(&ext, false, done)
                },
                (Ok(()), _) => done(Ok(())),
                (Err(e), _) => done(Err(e.to_string())),
            }
            Ok(())
        }));
    let path = HSTRING::from(folder);
    if let Err(e) = unsafe { profile.AddBrowserExtension(&path, &handler) } {
        if let Some(done) = done.borrow_mut().take() {
            done(Err(e.to_string()));
        }
    }
}

unsafe fn remove_extension(
    ext: &ICoreWebView2BrowserExtension,
    done: impl FnOnce(Result<(), String>) + 'static,
) {
    let done = std::rc::Rc::new(std::cell::RefCell::new(Some(done)));
    let callback = done.clone();
    let handler = BrowserExtensionRemoveCompletedHandler::create(Box::new(move |result| {
        if let Some(done) = callback.borrow_mut().take() {
            done(result.map_err(|e| e.to_string()));
        }
        Ok(())
    }));
    if let Err(e) = unsafe { ext.Remove(&handler) } {
        if let Some(done) = done.borrow_mut().take() {
            done(Err(e.to_string()));
        }
    }
}

unsafe fn set_extension_enabled(
    ext: &ICoreWebView2BrowserExtension,
    enabled: bool,
    done: impl FnOnce(Result<(), String>) + 'static,
) {
    let done = std::rc::Rc::new(std::cell::RefCell::new(Some(done)));
    let callback = done.clone();
    let handler = BrowserExtensionEnableCompletedHandler::create(Box::new(move |result| {
        if let Some(done) = callback.borrow_mut().take() {
            done(result.map_err(|e| e.to_string()));
        }
        Ok(())
    }));
    if let Err(e) = unsafe { ext.Enable(enabled, &handler) } {
        if let Some(done) = done.borrow_mut().take() {
            done(Err(e.to_string()));
        }
    }
}
