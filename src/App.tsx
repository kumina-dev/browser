import { useEffect, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./theme.css";
import "./App.css";
import { useSettings } from "./theme";
import { TabBar } from "./components/TabBar";
import { Toolbar } from "./components/Toolbar";
import { BookmarksBar } from "./components/BookmarksBar";

export type TabState = {
  id: string;
  url: string;
  title: string;
  loading: boolean;
  favicon: string;
  network: boolean;
  canGoBack: boolean;
  canGoForward: boolean;
  zoom: number;
};
type Snapshot = { tabs: TabState[]; activeId: string | null };
export type Bookmark = { url: string; title: string; favicon: string };

/** Mirrors history::same_page: addresses that differ only in the #fragment. */
const samePage = (a: string, b: string) => a.split("#")[0] === b.split("#")[0];

function displayUrl(url: string) {
  try {
    const u = new URL(url);
    const internal =
      u.protocol === "tauri:" ||
      u.hostname === "tauri.localhost" ||
      (u.hostname === "localhost" && u.port === "1420");
    if (internal) return "browser://" + u.pathname.replace(/^\//, "").replace(/\.html$/, "");
  } catch {
    // not a URL, show as is
  }
  return url;
}

export default function App() {
  const [settings] = useSettings();
  const [snap, setSnap] = useState<Snapshot>({ tabs: [], activeId: null });
  const [focusTick, setFocusTick] = useState(0);
  const [update, setUpdate] = useState<string | null>(null);
  const [bookmarks, setBookmarks] = useState<Bookmark[]>([]);

  useEffect(() => {
    invoke<Snapshot>("get_tabs").then(setSnap).catch(console.error);
    const unTabs = listen<Snapshot>("tabs-changed", (e) => setSnap(e.payload));
    const unFocus = listen("focus-address", () => setFocusTick((n) => n + 1));
    invoke<string | null>("get_update").then(setUpdate).catch(console.error);
    const unUpdate = listen<string>("update-available", (e) => setUpdate(e.payload));
    invoke<Bookmark[]>("bookmarks_list").then(setBookmarks).catch(console.error);
    const unBookmarks = listen<Bookmark[]>("bookmarks-changed", (e) => setBookmarks(e.payload));
    return () => {
      unTabs.then((fn) => fn());
      unFocus.then((fn) => fn());
      unUpdate.then((fn) => fn());
      unBookmarks.then((fn) => fn());
    };
  }, []);

  const active = snap.tabs.find((t) => t.id === snap.activeId);
  const pageUrl = active?.url ?? "";
  // Same rule as history::recordable, which bookmarks.rs uses.
  const canBookmark = /^https?:\/\//.test(pageUrl);
  const bookmarked = canBookmark && bookmarks.some((b) => samePage(b.url, pageUrl));

  return (
    <div class="chrome">
      <TabBar tabs={snap.tabs} activeId={snap.activeId} />
      <Toolbar
        url={displayUrl(active?.url ?? "")}
        loading={active?.loading ?? false}
        network={active?.network ?? false}
        canGoBack={active?.canGoBack ?? false}
        canGoForward={active?.canGoForward ?? false}
        zoom={active?.zoom ?? 1}
        focusTick={focusTick}
        update={update}
        canBookmark={canBookmark}
        bookmarked={bookmarked}
      />
      {settings?.bookmarksBar && <BookmarksBar bookmarks={bookmarks} />}
      {/* Along the bottom of the browser's UI: the top edge of the page. */}
      {active?.loading && <div class="page-progress" />}
    </div>
  );
}
