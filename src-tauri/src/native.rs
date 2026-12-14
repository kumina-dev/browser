use tauri::{AppHandle, Webview};
use webview2_com::Microsoft::Web::WebView2::Win32::*;
use webview2_com::{
    AcceleratorKeyPressedEventHandler, SourceChangedEventHandler, WebMessageReceivedEventHandler,
    WebResourceRequestedEventHandler, take_pwstr,
};
use windows::Win32::System::Com::IStream;
use windows::core::{Interface, PWSTR, w};

use crate::{Shortcut, blocker, handle_shortcut, update_tab};

#[link(name = "user32")]
unsafe extern "system" {
    fn GetKeyState(vk: i32) -> i16;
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

pub fn install_adblock(webview: &Webview) {
    let _ = webview.with_webview(|wv| unsafe {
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
