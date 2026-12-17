# Browser

Lightweight Windows browser: Tauri 2 (Rust) + Preact + TypeScript on top of WebView2. Windows only — don't add cross-platform code paths.

## Commands

```powershell
npm run tauri dev          # run
cd src-tauri; cargo check  # quick Rust check
cd src-tauri; cargo test   # unit tests (history.rs, suggest.rs, extensions.rs, bookmarks.rs, lib.rs)
```

## Architecture

- One frameless window `main`. Inside it:
  - `ui` webview at the top: tab bar + toolbar, plus the bookmarks bar when the `bookmarksBar` setting is on. Rendered from `index.html` / `src/App.tsx`. Its height comes from `ui_height()` (`UI_HEIGHT` 76 px + `BOOKMARKS_BAR_HEIGHT` 28 px, both mirrored in `App.css`); anything placed below the UI uses it, and `set_settings` re-runs `layout()` when the bar is switched.
  - Each tab is its own child webview labelled `tab-N`. Only the active one is shown.
  - `find` webview (`find.html`): the find box over the page's top-right corner. A page can't be drawn over by the `ui` webview — each webview is its own native window — so overlays need their own webview. `sync_find()` (called from `emit_tabs`) shows it for the active tab's open search and raises it with `native::raise()`, since tab webviews created later sit above it. `layout()` keeps it in the corner.
  - `suggest` webview (`suggest.html`): the address bar's suggestion list, same overlay pattern. The UI builds the rows (`src/components/useSuggestions.ts`) and sends them straight to it with `emitTo`; Rust only places it (`suggest_show` with the address bar's box) and hides it on tab switch, resize and `suggest_pick`.
  - `extpopup` webview: an extension's toolbar popup, made on each open (`extension_popup`) and closed again. See Extensions.
- **Two WebView2 data folders.** The `ui`, `find` and `suggest` webviews and internal pages in tabs use `%LOCALAPPDATA%\dev.kumina.browser\UIWebView` (`ui_data_dir`), with extensions off. Web tabs, the spare tab and `extpopup` use the default `EBWebView` folder with `browser_extensions_enabled(true)`. Extensions are per data folder and every webview on one folder must use the same setting. Keeping our pages out of the tabs' folder stops extensions reading them and their calls to Rust (they see `ipc.localhost` requests).
- **Crossing**: a tab switches webview kind when it goes between an internal page and a website. `native::install_crossing` cancels the navigation and `cross()` closes the webview and creates the other kind under the same label (on its own thread, see deadlocks below). `TabInfo.cross` (`Crossing`) remembers the address on the other side, so back/forward (`step_history`: toolbar, Alt+Left/Right, mouse buttons via `links.js`) can cross back when the webview's own history runs out. A website linking to `tauri.localhost/x.html` gets the real internal page.
- **Rust owns tab state** (`TabsState` in `lib.rs`). The UI never keeps its own copy: it invokes commands (`new_tab`, `close_tab`, `activate_tab`, `move_tab`, `navigate`, …) and re-renders from the `tabs-changed` event.
- `activate()` moves keyboard focus into the tab webview. Anything in the UI that needs keys during an interaction (e.g. Esc while dragging a tab) must not activate until the interaction ends — that's why `TabBar` activates on pointerup.
- **Internal pages** are Vite multi-page entries: `index.html` (UI), `settings.html`, `newtab.html`, `find.html`, `history.html`, `suggest.html`. A new page must be added to `build.rollupOptions.input` in `vite.config.ts`. `internal_page()` maps `tauri.localhost/x.html` and `localhost:1420/x.html` to `browser://x`, which is what `TabInfo.url` stores and the address bar shows.
- **Settings**: `settings.rs`. Stored as JSON in `%APPDATA%\dev.kumina.browser\settings.json`. The struct uses `#[serde(default)]`, so new fields need a value in `Default` and old files keep loading. `set()` validates values. `set_settings` emits `settings-changed` to every webview; pages pick it up via `useSettings()` in `src/theme.ts`.
- **Ad blocking**: `blocker.rs` (adblock-rust). The `Engine` is `!Send` and lives in a thread_local on the **main thread** — build `FilterSet` on a worker thread, `install()` via `run_on_main_thread`. Lists live in `%APPDATA%\dev.kumina.browser\filters`. `ENABLED` atomic follows the `adblock` setting.
- **WebView2 specifics**: `native.rs` (COM via webview2-com): keyboard shortcuts, SPA URL tracking, request interception, cosmetic filtering, favicons, loading (`NavigationStarting`/`Completed`), back/forward state, popups, find (WebView2's Find API, default dialog suppressed), zoom, crossing, extensions, the extension popup, the spare tab. Hook new per-tab native behaviour into `create_webview` (web-only behaviour under `!internal`). Page-side helpers are init scripts there: `cosmetic.js`, `links.js` (Ctrl/middle-click → background tab).
- **Never create or close a webview inside a WebView2 event handler** — it deadlocks. Queue it with `run_on_main_thread`; if the event needs the result, take a deferral first (see `install_popups`). COM objects carried across use the `OnMainThread` wrapper. Creating a webview on the main thread right after closing one also deadlocks: do that from another thread (`cross`).
- **New windows**: `window.open` / `target=_blank` / an extension's `tabs.create` become a foreground tab linked to its opener (`install_popups`), so login popups can report back and `window.close()` closes the tab. The window is a **spare tab** made in advance (`prepare_spare`: hidden, `about:blank`, not in the tab list) and handed over with `SetNewWindow`, then listed and shown (`adopt_spare`). An extension's `tabs.create` blocks creating any webview until its window exists, so the next spare is only made once the adopted tab has loaded its first page, closed or crossed (`spare_settled`). Without a ready spare, a web popup falls back to `open_popup_tab` under a deferral. All web webviews share the first one's environment (`native::shared_environment`), which `SetNewWindow` needs. `mailto:`/`tel:` go to `tauri-plugin-opener`; other schemes are dropped.
- **Tab webviews** use `disable_drag_drop_handler()`, otherwise Tauri swallows HTML5 drag-and-drop on pages.
- **Network dot**: `network.rs` counts requests let through by `install_adblock` until their response arrives; unanswered ones expire after 10 s (a sweeper thread). Only busy/idle changes reach the UI (`TabInfo.network`).
- **Find in page**: per tab in `TabInfo.find` (term, match count, active match). Commands `find_start`/`find_next`/`find_previous`/`find_close`; Ctrl+F is `Shortcut::Find`. The search reruns when the tab finishes a navigation.
- **Zoom**: per host in `zoom.rs` (`%APPDATA%\dev.kumina.browser\zoom.json`, 100 % isn't stored). `native::install_zoom` applies the host's level when a tab changes host and saves + spreads a user change to the host's other tabs. Tab webviews need `zoom_hotkeys_enabled(true)` (wry turns zoom keys off by default; the `ui` webview keeps them off).
- **History**: SQLite via `rusqlite` (bundled) in `history.rs`, `%APPDATA%\dev.kumina.browser\history.db`, one row per visit. Recorded from `SourceChanged` (`record_visit`, skips internal pages and same-page repeats); title and favicon fill in the tab's latest visit (`TabInfo.visit`). Pruned to the `historyDays` setting at startup and when it changes; `clear()` also VACUUMs. Schema changes: add the column in `CREATE TABLE` and an `ALTER TABLE` for older files in `init()` (see `favicon`). `browser://history` and `browser://settings` reuse an open tab (`open_internal_tab`); Ctrl+H opens history.
- **Suggestions**: `suggest_history` (SQLite, host-prefix matches first, then visits weighted by recency) and `suggest_search` (`suggest.rs`, the engine's suggestion service via `ureq`, 1 s timeout, off with the `searchSuggestions` setting). Bing's OpenSearch endpoint is retired (204), so Bing uses `qsonhs.aspx` with its own format. `suggest_pick` always searches for search-suggestion rows, even ones that look like addresses. `suggest_history` also puts up to 3 matching bookmarks first (`bookmarks::with_bookmarks`, `Match.bookmark` draws a star) and drops their history duplicates.
- **Bookmarks**: `bookmarks.rs`, a flat list in `%APPDATA%\dev.kumina.browser\bookmarks.json` (not in `history.db`, so clearing or a broken database can't lose them). Only http(s) pages; addresses differing only in the `#fragment` are the same bookmark (`history::same_page`). The address bar's star and Ctrl+D (`Shortcut::Bookmark`) both call `toggle_bookmark`, which takes the active tab's address, title and favicon from `TabInfo`. Changes emit `bookmarks-changed` with the whole list; the UI derives the star from it. `BookmarksBar.tsx`: click → `open_bookmark` in the active tab, Ctrl/middle-click → background tab. No folders, renaming or removing other than toggling.
- **Extensions**: Chrome extensions from the Web Store, mainly so people's own password managers work. `extensions.rs`: parses a store link or ID, downloads the CRX3 from `clients2.google.com`, keeps the public key whose ID the store signed (`parse_crx`), unpacks to `%APPDATA%\dev.kumina.browser\extensions\<id>` and writes the key into the manifest so the unpacked extension keeps its store ID (sites like Proton's sign-in only talk to that ID). The list and on/off live in `extensions/extensions.json`. `native::install_extensions` loads them into the tabs' profile when the first web webview appears. Loading over an installed extension (`AddBrowserExtension` again) keeps its data; removing deletes it, which signs the user out — updates never remove first. Commands: `extensions_list`, `extension_install`, `extension_remove`, `extension_set_enabled`; changes emit `extensions-changed`. Settings → Extensions is the UI.
  - **Toolbar popup**: `ExtensionButtons.tsx` shows a button per enabled extension with `action.default_popup`. `extension_popup` creates `extpopup` hidden at 25×25 and sizes it to the page (`fit_ext_popup`, capped 800×600). The first size is measured at `DOMContentLoaded` (`measure_when_loaded`): some popups (Proton Pass) resize themselves to whatever window they get, so later measurements only echo the window. It closes on `window.close()`, Esc, another of our webviews gaining focus (`focus_closes_ext_popup`; the popup's own `LostFocus` fires as soon as it's focused, so it can't be used), another app coming to the front, `layout()`. A click on its button within 300 ms of closing it doesn't reopen it.
  - **Popup shortcut**: the manifest's `_execute_action` (`_execute_browser_action`) suggested key, cached per change in `ExtensionStore::shortcut`. `install_shortcuts` checks it after the browser's own shortcuts and emits `extension-shortcut` to the UI, which opens the popup at the button.
  - **Updates**: 10 s after start, at most once a day (`extensions/last-update-check`), `update_extensions` asks the store's `response=updatecheck` service per extension and reinstalls newer versions via `install_from_store`.
- **Theme**: CSS variables in `src/theme.css`. `page_background()` in `lib.rs` hardcodes `--bg-tab-active` for each theme to avoid a white flash — keep them in sync.
- **Updater**: `tauri-plugin-updater`, releases published to `kumina-dev/browser-releases`. Window size/position/maximized via `tauri-plugin-window-state` (`skip_initial_state("main")`, restored manually in `setup`; first launch maximizes).

## Releasing

1. `node scripts/bump-version.mjs X.Y.Z`
2. Commit "Version X.Y.Z", push to `main`
3. GitHub → Actions → Release → Run workflow with the same version

## Gotchas

- Working copy uses CRLF line endings. Regexes over repo files need `\r?\n`, not `\n`.
- `productName` stays `browser` until the browser gets a real name. It's installed on a few machines and changing it can make the NSIS updater install alongside the old version instead of over it.
- Tab strip scrolls horizontally (wheel, hidden scrollbar) with an edge fade where tabs are hidden; tabs shrink to 40 px and go icon-only via a container query. No auto-scroll while dragging a tab to the edge.
- `TabInfo` fields that shouldn't persist (`loading`, `network`, `can_go_back`, `zoom`, `find`, `cross`, …) stay out of `SessionTab`; new `SessionTab` fields need `#[serde(default)]`.
- `WindowEvent::Focused(false)` also fires when one of our own child webviews takes the focus; check `native::in_front` before treating it as the user leaving the app.
- Debugging the UI: `WEBVIEW2_ADDITIONAL_BROWSER_ARGUMENTS=--remote-debugging-port=9333` binds to the UI data folder's browser process only (UI and internal pages). Web tabs and extensions run in the other one, and extension APIs aren't visible to CDP there.
- UI text is English.

## Working agreement

- Never write code before the plan is explicitly approved. A plan has: goal, scope (in/out), approach (key decisions with reasons), ordered small steps, concrete "done when" checks, and open questions — each with a recommendation plus the alternatives and how they differ. Then stop and wait for a yes.
- Ask for missing context instead of guessing.
- Keep code simple. No abstractions "just in case".
- Reply in the language the user writes in.
