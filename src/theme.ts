import { useEffect, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";

export type Settings = {
  searchEngine: string;
  theme: "dark" | "light" | "system";
  accent: string;
  adblock: boolean;
  /** Hosts where ad blocking is off. */
  adblockOff: string[];
  restoreSession: boolean;
  /** Days of history to keep; 0 = forever. */
  historyDays: number;
  /** Ask the search engine for address bar suggestions. */
  searchSuggestions: boolean;
  /** Show the bookmarks bar under the toolbar. */
  bookmarksBar: boolean;
};

const media = window.matchMedia("(prefers-color-scheme: dark)");
let current: Settings | null = null;

export function applyTheme(s: Settings) {
  current = s;
  const mode = s.theme === "system" ? (media.matches ? "dark" : "light") : s.theme;
  document.documentElement.dataset.theme = mode;
  document.documentElement.style.setProperty("--accent", s.accent);
}

media.addEventListener("change", () => {
  if (current) applyTheme(current);
});

export function useSettings(): [Settings | null, (s: Settings) => void] {
  const [settings, setSettings] = useState<Settings | null>(null);

  useEffect(() => {
    const apply = (s: Settings) => {
      applyTheme(s);
      setSettings(s);
    };
    invoke<Settings>("get_settings").then(apply).catch(console.error);
    const unlisten = listen<Settings>("settings-changed", (e) => apply(e.payload));
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  const save = (s: Settings) => {
    applyTheme(s);
    setSettings(s);
    invoke("set_settings", { settings: s }).catch(console.error);
  };

  return [settings, save];
}
