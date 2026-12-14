import "../theme.css";
import "./settings.css";
import { useEffect, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { getVersion } from "@tauri-apps/api/app";
import { useSettings, type Settings } from "../theme";

const ENGINES = [
  { id: "google", label: "Google" },
  { id: "duckduckgo", label: "DuckDuckGo" },
  { id: "bing", label: "Bing" },
];

const STARTUP = [
  { restore: true, label: "Restore previous tabs" },
  { restore: false, label: "Open a new tab" },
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
  { id: "adblock", label: "Ad blocking" },
  { id: "about", label: "About" },
] as const;

type TabId = (typeof TABS)[number]["id"];
type SectionProps = { settings: Settings; update: (patch: Partial<Settings>) => void };
type FilterStatus = { lists: number; updatedAt: number | null };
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

function AdBlocking({ settings, update }: SectionProps) {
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
      <section>
        <div class="row">
          <div>
            <h2>Block ads and trackers</h2>
            <p class="hint">Takes effect when pages reload.</p>
          </div>
          <button
            role="switch"
            aria-checked={settings.adblock}
            aria-label="Block ads and trackers"
            class={`switch ${settings.adblock ? "on" : ""}`}
            onClick={() => update({ adblock: !settings.adblock })}
          />
        </div>
      </section>

      <section>
        <h2>Filter lists</h2>
        <p class="hint">
          EasyList and EasyPrivacy.{" "}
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
      {tab === "adblock" && <AdBlocking settings={settings} update={update} />}
      {tab === "about" && <About />}
    </main>
  );
}
