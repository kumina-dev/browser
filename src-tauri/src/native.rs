use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Manager, Webview};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, FaviconChangedEventHandler,
    FindActiveMatchIndexChangedEventHandler, FindMatchCountChangedEventHandler,
    FindStartCompletedHandler, HistoryChangedEventHandler, NavigationCompletedEventHandler,
    NavigationStartingEventHandler, NewWindowRequestedEventHandler, SourceChangedEventHandler,
    WebMessageReceivedEventHandler, WebResourceRequestedEventHandler,
    WebResourceResponseReceivedEventHandler, WindowCloseRequestedEventHandler,
    ZoomFactorChangedEventHandler, take_pwstr,
};
use windows::Win32::System::Com::IStream;
use windows::core::{HSTRING, Interface, PWSTR, w};

use crate::{
    Shortcut, activate, blocker, close_tab_inner, handle_shortcut, network, open_from_page,
    open_popup_tab, update_tab, zoom,
};

#[link(name = "user32")]
unsafe extern "system" {
    fn GetKeyState(vk: i32) -> i16;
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

pub fn install_shortcuts(webview: &Webview, app: AppHandle) {
    let _ = webview.with_webview(move |wv| unsafe {
        let handler = AcceleratorKeyPressedEventHandler::create(Box::new(move |_, args| {
            let Some(args) = args else {
                return Ok(());
            };

            let mut kind = COREWEBVIEW2_KEY_EVENT_KIND::default();
            args.KeyEventKind(&mut kind)?;
            if kind != COREWEBVIEW2_KEY_EVENT_KIND_KEY_DOWN || GetKeyState(VK_CONTROL) >= 0 {
                return Ok(());
            }

            let mut key = 0u32;
            args.VirtualKey(&mut key)?;
            let shift = GetKeyState(VK_SHIFT) < 0;

            let shortcut = match key {
                0x54 if shift => Shortcut::ReopenTab,
                0x54 => Shortcut::NewTab,
                0x57 => Shortcut::CloseTab,
                0x4C => Shortcut::FocusAddress,
                0x46 => Shortcut::Find,
                0x48 => Shortcut::History,
                VK_TAB if shift => Shortcut::PrevTab,
                VK_TAB => Shortcut::NextTab,
                _ => return Ok(()),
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

            if blocker::should_block(&uri, &source, kind) {
                let response =
                    env.CreateWebResourceResponse(None::<&IStream>, 403, w!("Blocked"), w!(""))?;
                args.SetResponse(&response)?;
            } else {
                network::started(&app, &id, uri);
            }
            Ok(())
        }));

        let mut token = Default::default();
        let _ = core.add_WebResourceRequested(&handler, &mut token);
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
    url: String,
}

/// Messages from links.js: Ctrl+click and middle-click open a background tab.
pub fn install_background_links(webview: &Webview, app: AppHandle) {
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
            let linkable =
                matches!(url.scheme(), "http" | "https") || url.as_str() == "about:blank";
            if !linkable {
                let handle = app.clone();
                let _ = app.run_on_main_thread(move || open_from_page(&handle, url, false));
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
                t.can_go_back = back.as_bool();
                t.can_go_forward = forward.as_bool();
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
