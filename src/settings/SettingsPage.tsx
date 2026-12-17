import "../theme.css";
import "./settings.css";
import { useEffect, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { getVersion } from "@tauri-apps/api/app";
import { useSettings, type Settings } from "../theme";
import { AdblockIcon } from "../components/AdblockIcon";
import changelog from "../../CHANGELOG.md?raw";

type Release = { version: string; date: string; changes: string[] };

// CHANGELOG.md: "## X.Y.Z (date)" headings, each followed by "- " lines.
const RELEASES = changelog.split(/\r?\n/).reduce<Release[]>((releases, line) => {
  const heading = line.match(/^## (\S+)(?: \((.+)\))?/);
  if (heading) releases.push({ version: heading[1], date: heading[2] ?? "", changes: [] });
  else if (line.startsWith("- ") && releases.length) releases[releases.length - 1].changes.push(line.slice(2));
  return releases;
}, []);

const ENGINES = [
  { id: "google", label: "Google" },
  { id: "duckduckgo", label: "DuckDuckGo" },
  { id: "bing", label: "Bing" },
];

const STARTUP = [
  { restore: true, label: "Restore previous tabs" },
  { restore: false, label: "Open a new tab" },
];

const RETENTION = [
  { days: 7, label: "7 days" },
  { days: 30, label: "30 days" },
  { days: 90, label: "90 days" },
  { days: 365, label: "1 year" },
  { days: 0, label: "Forever" },
];

const THEMES = [
  { id: "dark", label: "Dark" },
  { id: "light", label: "Light" },
  { id: "system", label: "System" },
] as const;

const ACCENTS = ["#7c9cff", "#5cc8a8", "#f0a05a", "#e76f8a", "#b48cf2", "#9aa0a6"];

const TABS = [
  { id: "general", label: "General" },
  { id: "appearance", label: "Appearance" },
  { id: "history", label: "History" },
  { id: "extensions", label: "Extensions" },
  { id: "about", label: "About" },
] as const;

type TabId = (typeof TABS)[number]["id"];
type SectionProps = { settings: Settings; update: (patch: Partial<Settings>) => void };
type FilterStatus = { lists: number; updatedAt: number | null };
type ExtensionInfo = {
  id: string;
  name: string;
  version: string;
  enabled: boolean;
  icon: string | null;
};
type UpdateState =
  | { kind: "idle" }
  | { kind: "checking" }
  | { kind: "latest" }
  | { kind: "available"; version: string }
  | { kind: "installing"; version: string }
  | { kind: "error"; message: string };

const rtf = new Intl.RelativeTimeFormat("en", { numeric: "auto" });

function relative(ms: number) {
  const sec = (ms - Date.now()) / 1000;
  const units: [Intl.RelativeTimeFormatUnit, number][] = [
    ["day", 86400],
    ["hour", 3600],
    ["minute", 60],
  ];
  for (const [unit, size] of units) {
    if (Math.abs(sec) >= size) return rtf.format(Math.round(sec / size), unit);
  }
  return "just now";
}

function General({ settings, update }: SectionProps) {
  return (
    <>
      <section>
        <h2>Search engine</h2>
        <p class="hint">Used for address bar searches.</p>
        <div class="options">
          {ENGINES.map((e) => (
            <button
              key={e.id}
              class={`option ${settings.searchEngine === e.id ? "selected" : ""}`}
              onClick={() => update({ searchEngine: e.id })}
            >
              {e.label}
            </button>
          ))}
        </div>
      </section>

      <section>
        <div class="row">
          <div>
            <h2>Search suggestions</h2>
            <p class="hint">
              Suggests searches while you type in the address bar. What you type is sent to{" "}
              {ENGINES.find((e) => e.id === settings.searchEngine)?.label ?? "the search engine"}.
            </p>
          </div>
          <button
            role="switch"
            aria-checked={settings.searchSuggestions}
            aria-label="Search suggestions"
            class={`switch ${settings.searchSuggestions ? "on" : ""}`}
            onClick={() => update({ searchSuggestions: !settings.searchSuggestions })}
          />
        </div>
      </section>

      <section>
        <div class="row">
          <div>
            <h2>Bookmarks bar</h2>
            <p class="hint">Shows your bookmarks under the address bar. Ctrl+D bookmarks a page.</p>
          </div>
          <button
            role="switch"
            aria-checked={settings.bookmarksBar}
            aria-label="Bookmarks bar"
            class={`switch ${settings.bookmarksBar ? "on" : ""}`}
            onClick={() => update({ bookmarksBar: !settings.bookmarksBar })}
          />
        </div>
      </section>

      <section>
        <h2>On startup</h2>
        <div class="options">
          {STARTUP.map((s) => (
            <button
              key={s.label}
              class={`option ${settings.restoreSession === s.restore ? "selected" : ""}`}
              onClick={() => update({ restoreSession: s.restore })}
            >
              {s.label}
            </button>
          ))}
        </div>
      </section>
    </>
  );
}

function Appearance({ settings, update }: SectionProps) {
  return (
    <>
      <section>
        <h2>Theme</h2>
        <p class="hint">System follows your Windows setting.</p>
        <div class="options">
          {THEMES.map((t) => (
            <button
              key={t.id}
              class={`option ${settings.theme === t.id ? "selected" : ""}`}
              onClick={() => update({ theme: t.id })}
            >
              {t.label}
            </button>
          ))}
        </div>
      </section>

      <section>
        <h2>Accent color</h2>
        <div class="swatches">
          {ACCENTS.map((c) => (
            <button
              key={c}
              class={`swatch ${settings.accent === c ? "selected" : ""}`}
              style={{ background: c }}
              aria-label={c}
              onClick={() => update({ accent: c })}
            />
          ))}
        </div>
      </section>
    </>
  );
}

function History({ settings, update }: SectionProps) {
  const [confirm, setConfirm] = useState(false);
  const [cleared, setCleared] = useState(false);

  useEffect(() => {
    if (!confirm) return;
    const timer = setTimeout(() => setConfirm(false), 3000);
    return () => clearTimeout(timer);
  }, [confirm]);

  const clear = () => {
    if (!confirm) {
      setConfirm(true);
      return;
    }
    setConfirm(false);
    invoke("history_clear")
      .then(() => setCleared(true))
      .catch(console.error);
  };

  return (
    <>
      <section>
        <h2>Keep history for</h2>
        <p class="hint">Older visits are deleted. Shortening this deletes them right away.</p>
        <div class="options">
          {RETENTION.map((r) => (
            <button
              key={r.days}
              class={`option ${settings.historyDays === r.days ? "selected" : ""}`}
              onClick={() => update({ historyDays: r.days })}
            >
              {r.label}
            </button>
          ))}
        </div>
      </section>

      <section>
        <h2>Browsing history</h2>
        <p class="hint">{cleared ? "History cleared." : "Every page you've visited, by day."}</p>
        <div class="options">
          <button class="option" onClick={() => invoke("navigate", { input: "browser://history" })}>
            Open history
          </button>
          <button class={`option ${confirm ? "danger" : ""}`} onClick={clear}>
            {confirm ? "Click again to clear" : "Clear history"}
          </button>
        </div>
      </section>
    </>
  );
}

function Extensions({ settings, update }: SectionProps) {
  const [list, setList] = useState<ExtensionInfo[]>([]);
  const [adblockOptions, setAdblockOptions] = useState(false);
  const [input, setInput] = useState("");
  const [installing, setInstalling] = useState(false);
  const [error, setError] = useState<string | null>(null);
  // Removing deletes the extension's data too (sign-ins), so it takes a second click.
  const [confirm, setConfirm] = useState<string | null>(null);

  const load = () => invoke<ExtensionInfo[]>("extensions_list").then(setList).catch(console.error);

  useEffect(() => {
    load();
    const unlisten = listen("extensions-changed", load);
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  useEffect(() => {
    if (!confirm) return;
    const timer = setTimeout(() => setConfirm(null), 3000);
    return () => clearTimeout(timer);
  }, [confirm]);

  const install = (e: Event) => {
    e.preventDefault();
    if (!input.trim() || installing) return;
    setInstalling(true);
    setError(null);
    invoke("extension_install", { input })
      .then(() => setInput(""))
      .catch((e) => setError(String(e)))
      .finally(() => setInstalling(false));
  };

  const remove = (id: string) => {
    if (confirm !== id) return setConfirm(id);
    setConfirm(null);
    setError(null);
    invoke("extension_remove", { id }).catch((e) => setError(String(e)));
  };

  const toggle = (ext: ExtensionInfo) => {
    setError(null);
    invoke("extension_set_enabled", { id: ext.id, enabled: !ext.enabled }).catch((e) => {
      setError(String(e));
      load();
    });
  };

  if (adblockOptions) {
    return (
      <AdblockOptions settings={settings} close={() => setAdblockOptions(false)} />
    );
  }

  return (
    <>
      <section>
        <h2>Add an extension</h2>
        <p class="hint">
          Paste its Chrome Web Store link, for example your password manager's. Extensions run in
          web pages, never in the browser's own pages.
        </p>
        <form class="options" onSubmit={install}>
          <input
            class="text"
            type="text"
            placeholder="https://chromewebstore.google.com/detail/…"
            spellcheck={false}
            value={input}
            disabled={installing}
            onInput={(e) => setInput(e.currentTarget.value)}
          />
          <button class="option" type="submit" disabled={installing || !input.trim()}>
            {installing ? "Adding…" : "Add"}
          </button>
        </form>
        {error && <p class="error">{error}</p>}
      </section>

      <section>
        <h2>Installed</h2>
        <ul class="extensions">
          <li class="extension">
            <span class="ext-icon builtin">
              <AdblockIcon size={20} />
            </span>
            <div class="ext-text">
              <div class="ext-name">Ad blocking</div>
              <p class="hint">Built in. Blocks ads and trackers.</p>
            </div>
            <button class="option" onClick={() => setAdblockOptions(true)}>
              Options
            </button>
            <button
              role="switch"
              aria-checked={settings.adblock}
              aria-label="Ad blocking on"
              class={`switch ${settings.adblock ? "on" : ""}`}
              onClick={() => update({ adblock: !settings.adblock })}
            />
          </li>
          {list.map((ext) => (
            <li key={ext.id} class="extension">
              {ext.icon ? (
                <img class="ext-icon" src={ext.icon} alt="" />
              ) : (
                <span class="ext-icon placeholder">{ext.name.slice(0, 1)}</span>
              )}
              <div class="ext-text">
                <div class="ext-name" title={ext.name}>
                  {ext.name}
                </div>
                <p class="hint">Version {ext.version}</p>
              </div>
              <button
                class={`option ${confirm === ext.id ? "danger" : ""}`}
                onClick={() => remove(ext.id)}
              >
                {confirm === ext.id ? "Remove with its data?" : "Remove"}
              </button>
              <button
                role="switch"
                aria-checked={ext.enabled}
                aria-label={`${ext.name} on`}
                class={`switch ${ext.enabled ? "on" : ""}`}
                onClick={() => toggle(ext)}
              />
            </li>
          ))}
        </ul>
      </section>
    </>
  );
}

/** Ad blocking's options view, opened from its row in Extensions. */
function AdblockOptions({ settings, close }: { settings: Settings; close: () => void }) {
  const [status, setStatus] = useState<FilterStatus | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);

  const loadStatus = () =>
    invoke<FilterStatus>("get_filter_status").then(setStatus).catch(console.error);

  useEffect(() => {
    loadStatus();
  }, []);

  const refresh = () => {
    setBusy(true);
    setError(null);
    invoke<FilterStatus>("update_filters")
      .then(setStatus)
      .catch((e) => {
        setError(String(e));
        loadStatus();
      })
      .finally(() => setBusy(false));
  };

  return (
    <>
      <button class="back" onClick={close}>
        ← Extensions
      </button>
      <section>
        <div class="extension">
          <span class="ext-icon builtin">
            <AdblockIcon size={20} />
          </span>
          <div class="ext-text">
            <div class="ext-name">Ad blocking</div>
            <p class="hint">Built in. Changes take effect when pages reload.</p>
          </div>
        </div>
      </section>

      <section>
        <h2>Filter lists</h2>
        <p class="hint">
          EasyList, EasyPrivacy and uBlock Origin's lists.{" "}
          {status?.updatedAt ? (
            <span title={new Date(status.updatedAt).toLocaleString()}>
              Updated {relative(status.updatedAt)}.
            </span>
          ) : (
            "Not downloaded yet."
          )}
        </p>
        <div class="options">
          <button class="option" disabled={busy} onClick={refresh}>
            {busy ? "Updating…" : "Update now"}
          </button>
        </div>
        {error && <p class="error">{error}</p>}
      </section>

      <section>
        <h2>Turned off on</h2>
        {settings.adblockOff.length === 0 ? (
          <p class="hint">No sites. Turn it off for a site from its toolbar button.</p>
        ) : (
          <ul class="sites">
            {settings.adblockOff.map((host) => (
              <li key={host} class="row">
                <span class="site">{host}</span>
                <button
                  class="option"
                  // Also reloads the site's open tabs.
                  onClick={() => invoke("adblock_set_site", { host, off: false }).catch(console.error)}
                >
                  Turn back on
                </button>
              </li>
            ))}
          </ul>
        )}
      </section>
    </>
  );
}

function About() {
  const [version, setVersion] = useState("");
  const [state, setState] = useState<UpdateState>({ kind: "idle" });

  useEffect(() => {
    getVersion().then(setVersion).catch(console.error);
    invoke<string | null>("get_update")
      .then((v) => v && setState({ kind: "available", version: v }))
      .catch(console.error);
  }, []);

  const check = () => {
    setState({ kind: "checking" });
    invoke<string | null>("check_update")
      .then((v) => setState(v ? { kind: "available", version: v } : { kind: "latest" }))
      .catch((e) => setState({ kind: "error", message: String(e) }));
  };

  const install = (v: string) => {
    setState({ kind: "installing", version: v });
    invoke("install_update").catch((e) => setState({ kind: "error", message: String(e) }));
  };

  return (
    <>
      <section>
        <h2>Browser {version}</h2>
        <p class="hint">
          {state.kind === "checking" && "Checking for updates…"}
          {state.kind === "latest" && "You're up to date."}
          {state.kind === "available" && `Version ${state.version} is available.`}
          {state.kind === "installing" && `Installing ${state.version}, the browser will restart…`}
          {state.kind === "idle" && "Updates are checked on every start."}
        </p>
        <div class="options">
          {state.kind === "available" ? (
            <button class="option" onClick={() => install(state.version)}>
              Install and restart
            </button>
          ) : (
            <button
              class="option"
              disabled={state.kind === "checking" || state.kind === "installing"}
              onClick={check}
            >
              Check for updates
            </button>
          )}
        </div>
        {state.kind === "error" && <p class="error">{state.message}</p>}
      </section>
      <section>
        <h2>Changelog</h2>
        {RELEASES.map((r) => (
          <div class="release" key={r.version}>
            <h3>
              {r.version} <span class="release-date">{r.date}</span>
            </h3>
            <ul>
              {r.changes.map((c) => (
                <li>{c}</li>
              ))}
            </ul>
          </div>
        ))}
      </section>
    </>
  );
}

export function SettingsPage() {
  const [settings, save] = useSettings();
  const [tab, setTab] = useState<TabId>("general");
  if (!settings) return null;

  const update = (patch: Partial<Settings>) => save({ ...settings, ...patch });

  return (
    <main class="settings">
      <h1>Settings</h1>

      <nav class="section-tabs">
        {TABS.map((t) => (
          <button
            key={t.id}
            class={tab === t.id ? "selected" : ""}
            onClick={() => setTab(t.id)}
          >
            {t.label}
          </button>
        ))}
      </nav>

      {tab === "general" && <General settings={settings} update={update} />}
      {tab === "appearance" && <Appearance settings={settings} update={update} />}
      {tab === "history" && <History settings={settings} update={update} />}
      {tab === "extensions" && <Extensions settings={settings} update={update} />}
      {tab === "about" && <About />}
    </main>
  );
}
