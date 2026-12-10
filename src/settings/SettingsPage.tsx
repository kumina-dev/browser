import "../theme.css";
import "./settings.css";
import { useSettings, type Settings } from "../theme";

const ENGINES = [
  { id: "google", label: "Google" },
  { id: "duckduckgo", label: "DuckDuckGo" },
  { id: "bing", label: "Bing" },
];

const THEMES = [
  { id: "dark", label: "Dark" },
  { id: "light", label: "Light" },
  { id: "system", label: "System" },
] as const;

const ACCENTS = ["#7c9cff", "#5cc8a8", "#f0a05a", "#e76f8a", "#b48cf2", "#9aa0a6"];

export function SettingsPage() {
  const [settings, save] = useSettings();
  if (!settings) return null;

  const update = (patch: Partial<Settings>) => save({ ...settings, ...patch });

  return (
    <main class="settings">
      <h1>Settings</h1>

      <section>
        <h2>Search engine</h2>
        <p class="hint">Used for address bar searches and new tabs.</p>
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
    </main>
  );
}
