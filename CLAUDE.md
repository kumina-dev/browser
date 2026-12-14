# Browser

Lightweight Windows browser: Tauri 2 (Rust) + Preact + TypeScript on top of WebView2. Windows only — don't add cross-platform code paths.

## Commands

```powershell
npm run tauri dev          # run
cd src-tauri; cargo check  # quick Rust check
```

## Architecture

- One frameless window `main`. Inside it:
  - `ui` webview at the top (`UI_HEIGHT` = 76 px): tab bar + toolbar, rendered from `index.html` / `src/App.tsx`.
  - Each tab is its own child webview labelled `tab-N`. Only the active one is shown.
- **Rust owns tab state** (`TabsState` in `lib.rs`). The UI never keeps its own copy: it invokes commands (`new_tab`, `close_tab`, `activate_tab`, `move_tab`, `navigate`, …) and re-renders from the `tabs-changed` event.
- `activate()` moves keyboard focus into the tab webview. Anything in the UI that needs keys during an interaction (e.g. Esc while dragging a tab) must not activate until the interaction ends — that's why `TabBar` activates on pointerup.
- **Internal pages** are Vite multi-page entries: `index.html` (UI), `settings.html`, `newtab.html`. A new page must be added to `build.rollupOptions.input` in `vite.config.ts`. `internal_page()` maps `tauri.localhost/x.html` and `localhost:1420/x.html` to `browser://x`, which is what `TabInfo.url` stores and the address bar shows.
- **Settings**: `settings.rs`. Stored as JSON in `%APPDATA%\dev.kumina.browser\settings.json`. The struct uses `#[serde(default)]`, so new fields need a value in `Default` and old files keep loading. `set()` validates values. `set_settings` emits `settings-changed` to every webview; pages pick it up via `useSettings()` in `src/theme.ts`.
- **Ad blocking**: `blocker.rs` (adblock-rust). The `Engine` is `!Send` and lives in a thread_local on the **main thread** — build `FilterSet` on a worker thread, `install()` via `run_on_main_thread`. Lists live in `%APPDATA%\dev.kumina.browser\filters`. `ENABLED` atomic follows the `adblock` setting.
- **WebView2 specifics**: `native.rs` (COM via webview2-com): keyboard shortcuts, SPA URL tracking, request interception, cosmetic filtering. Hook new per-tab native behaviour into `create_tab`.
- **Theme**: CSS variables in `src/theme.css`. `page_background()` in `lib.rs` hardcodes `--bg-tab-active` for each theme to avoid a white flash — keep them in sync.
- **Updater**: `tauri-plugin-updater`, releases published to `kumina-dev/browser-releases`. Window size/position/maximized via `tauri-plugin-window-state` (`skip_initial_state("main")`, restored manually in `setup`; first launch maximizes).

## Releasing

1. `node scripts/bump-version.mjs X.Y.Z`
2. Commit "Version X.Y.Z", push to `main`
3. GitHub → Actions → Release → Run workflow with the same version

## Gotchas

- Working copy uses CRLF line endings. Regexes over repo files need `\r?\n`, not `\n`.
- `productName` stays `browser` until the browser gets a real name. It's installed on a few machines and changing it can make the NSIS updater install alongside the old version instead of over it.
- Tab strip is `overflow: hidden`; tabs shrink to 60 px and the rest are clipped. Known limitation, intentionally left for now.
- UI text is English.

## Working agreement

- Never write code before the plan is explicitly approved. A plan has: goal, scope (in/out), approach (key decisions with reasons), ordered small steps, concrete "done when" checks, and open questions — each with a recommendation plus the alternatives and how they differ. Then stop and wait for a yes.
- Ask for missing context instead of guessing.
- Keep code simple. No abstractions "just in case".
- Reply in the language the user writes in.
