# Browser

A lightweight Windows browser with its own UI on top of WebView2.

- Tabs in the title bar, frameless window
- Tabs with favicons and a clear loading indicator; overflowing tabs scroll
- Popups and `target=_blank` open as tabs (login popups keep working); Ctrl/middle-click opens a background tab
- Network activity dot for pages fetching data in the background
- New tab page with clock and search
- Find in page (Ctrl+F), kept per tab
- Zoom (Ctrl+wheel, Ctrl+/−/0) remembered per site
- History (Ctrl+H) with search, kept for as long as you choose
- Address bar suggestions from history and your search engine (can be turned off)
- Chrome extensions from the Chrome Web Store, for your own password manager (tested with Proton Pass and Bitwarden): autofill, passkeys, toolbar popup and its shortcut, daily updates
- Built-in ad blocking (EasyList + EasyPrivacy via adblock-rust), network and cosmetic
- Settings: search engine, theme, accent color, history retention, extensions

## Stack

Tauri 2 (Rust) + Preact + TypeScript. Each tab is its own WebView2 instance; Rust owns tab state and the UI renders it.

## Development

Requires Rust, Node and Visual Studio Build Tools (C++).

```powershell
npm install
npm run tauri dev
```

## Release build

```powershell
npm run tauri build
```

The installer ends up in `src-tauri/target/release/bundle/nsis/`.

## Data

Settings, history, per-site zoom, extensions and cached filter lists live in `%APPDATA%\dev.kumina.browser`. Browsing data (cookies, extension storage) is in `%LOCALAPPDATA%\dev.kumina.browser`: `EBWebView` for websites and extensions, `UIWebView` for the browser's own pages.
