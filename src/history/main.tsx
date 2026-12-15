import { render } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { useSettings } from "../theme";
import "../theme.css";
import "./history.css";

type Visit = { id: number; url: string; title: string; favicon: string; time: number };

/** Matches HISTORY_PAGE in lib.rs: a shorter page means there's nothing older. */
const PAGE = 100;

function dayLabel(time: number) {
  const day = new Date(time).toDateString();
  const today = new Date();
  if (day === today.toDateString()) return "Today";
  today.setDate(today.getDate() - 1);
  if (day === today.toDateString()) return "Yesterday";
  return new Date(time).toLocaleDateString("en-GB", {
    weekday: "long",
    day: "numeric",
    month: "long",
    year: "numeric",
  });
}

function host(url: string) {
  try {
    return new URL(url).hostname;
  } catch {
    return url;
  }
}

function Icon({ src }: { src: string }) {
  const [failed, setFailed] = useState(false);
  if (!src || failed) return <span class="icon blank" />;
  return <img class="icon" src={src} alt="" onError={() => setFailed(true)} />;
}

function HistoryPage() {
  useSettings();
  const [query, setQuery] = useState("");
  const [visits, setVisits] = useState<Visit[]>([]);
  const [done, setDone] = useState(false);
  const [confirmClear, setConfirmClear] = useState(false);
  const loading = useRef(false);
  const generation = useRef(0);
  const sentinel = useRef<HTMLDivElement>(null);

  // Loads the next page; a new search bumps `generation` so late pages of the old one are dropped.
  const load = async (reset: boolean) => {
    if (loading.current && !reset) return;
    loading.current = true;
    const gen = reset ? ++generation.current : generation.current;
    const before = reset ? null : visits[visits.length - 1]?.id ?? null;
    try {
      const page = await invoke<Visit[]>("history_list", { query, before });
      if (gen !== generation.current) return;
      setVisits((old) => (reset ? page : [...old, ...page]));
      setDone(page.length < PAGE);
    } catch (e) {
      console.error(e);
    } finally {
      if (gen === generation.current) loading.current = false;
    }
  };

  useEffect(() => {
    const timer = setTimeout(() => load(true), 200);
    return () => clearTimeout(timer);
  }, [query]);

  useEffect(() => {
    const el = sentinel.current;
    if (!el || done) return;
    const observer = new IntersectionObserver((entries) => {
      if (entries[0].isIntersecting) load(false);
    });
    observer.observe(el);
    return () => observer.disconnect();
  }, [visits, done]);

  useEffect(() => {
    if (!confirmClear) return;
    const timer = setTimeout(() => setConfirmClear(false), 3000);
    return () => clearTimeout(timer);
  }, [confirmClear]);

  const remove = (id: number) => {
    invoke("history_delete", { id }).catch(console.error);
    setVisits((old) => old.filter((v) => v.id !== id));
  };

  const clear = () => {
    if (!confirmClear) {
      setConfirmClear(true);
      return;
    }
    setConfirmClear(false);
    invoke("history_clear")
      .then(() => {
        generation.current++;
        setVisits([]);
        setDone(true);
      })
      .catch(console.error);
  };

  const groups: { label: string; visits: Visit[] }[] = [];
  for (const visit of visits) {
    const label = dayLabel(visit.time);
    let group = groups[groups.length - 1];
    if (group?.label !== label) {
      group = { label, visits: [] };
      groups.push(group);
    }
    group.visits.push(visit);
  }

  return (
    <main class="history">
      <header>
        <h1>History</h1>
        <button class={confirmClear ? "clear confirm" : "clear"} onClick={clear}>
          {confirmClear ? "Click again to clear" : "Clear history"}
        </button>
      </header>
      <input
        class="search"
        type="search"
        placeholder="Search history"
        spellcheck={false}
        value={query}
        onInput={(e) => setQuery(e.currentTarget.value)}
      />

      {groups.map((group) => (
        <section key={group.label}>
          <h2>{group.label}</h2>
          {group.visits.map((visit) => (
            <div class="visit" key={visit.id}>
              <span class="time">
                {new Date(visit.time).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}
              </span>
              <Icon key={visit.favicon} src={visit.favicon} />
              <a class="title" href={visit.url} title={visit.url}>
                {visit.title || visit.url}
              </a>
              <span class="host">{host(visit.url)}</span>
              <button class="remove" aria-label="Remove from history" onClick={() => remove(visit.id)}>
                <svg width="8" height="8" viewBox="0 0 8 8">
                  <path d="M0 0l8 8M8 0L0 8" stroke="currentColor" />
                </svg>
              </button>
            </div>
          ))}
        </section>
      ))}

      {done && visits.length === 0 && (
        <p class="empty">{query ? "No matching history" : "No history yet"}</p>
      )}
      <div ref={sentinel} />
    </main>
  );
}

render(<HistoryPage />, document.getElementById("root")!);
