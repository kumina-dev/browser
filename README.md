# Browser

A lightweight Windows browser with its own UI on top of WebView2.

- Tabs in the title bar, frameless window
- Built-in ad blocking (EasyList + EasyPrivacy via adblock-rust), network and cosmetic
- Settings: search engine, theme, accent color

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

Settings and cached filter lists live in `%APPDATA%\dev.kumina.browser`.
