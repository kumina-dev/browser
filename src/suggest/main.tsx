import { render } from "preact";
import { useEffect, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useSettings } from "../theme";
import { pickArgs, type Row, type RowsPayload } from "./rows";
import "../theme.css";
import "./suggest.css";

function SearchIcon() {
  return (
    <svg class="icon" viewBox="0 0 16 16" fill="none" stroke="currentColor" stroke-width="1.5">
      <circle cx="7" cy="7" r="4.5" />
      <path d="M10.5 10.5L14 14" />
    </svg>
  );
}

function Globe() {
  return (
    <svg class="icon" viewBox="0 0 16 16" fill="none" stroke="currentColor">
      <circle cx="8" cy="8" r="6.5" />
      <path d="M1.5 8h13M8 1.5c-2 2-2.8 4-2.8 6.5S6 12.5 8 14.5M8 1.5c2 2 2.8 4 2.8 6.5S10 12.5 8 14.5" />
    </svg>
  );
}

function Star() {
  return (
    <svg class="star" viewBox="0 0 14 14" aria-label="Bookmark">
      <path d="M7 1.5l1.7 3.5 3.8.5-2.8 2.6.7 3.8L7 10.1l-3.4 1.8.7-3.8-2.8-2.6 3.8-.5z" />
    </svg>
  );
}

function Favicon({ src }: { src: string }) {
  const [failed, setFailed] = useState(false);
  if (!src || failed) return <Globe />;
  return <img class="icon" src={src} alt="" onError={() => setFailed(true)} />;
}

function bare(url: string) {
  return url.replace(/^https?:\/\/(www\.)?/, "").replace(/\/$/, "");
}

function RowView({ row }: { row: Row }) {
  switch (row.kind) {
    case "input":
      return (
        <>
          {row.isAddress ? <Globe /> : <SearchIcon />}
          <span class="main">{row.text}</span>
          <span class="secondary">{row.isAddress ? "Go to address" : "Search"}</span>
        </>
      );
    case "history":
      return (
        <>
          <Favicon key={row.favicon} src={row.favicon} />
          <span class="main">{row.title || bare(row.url)}</span>
          {row.bookmark && <Star />}
          <span class="secondary">{bare(row.url)}</span>
        </>
      );
    case "search":
      return (
        <>
          <SearchIcon />
          <span class="main">{row.text}</span>
        </>
      );
  }
}

function Suggestions() {
  useSettings();
  const [data, setData] = useState<RowsPayload>({ rows: [], selected: 0 });

  useEffect(() => {
    const un = listen<RowsPayload>("suggest-rows", (e) => setData(e.payload));
    return () => {
      un.then((fn) => fn());
    };
  }, []);

  return (
    <ul class="rows">
      {data.rows.map((row, i) => (
        <li
          key={i}
          class={i === data.selected ? "row selected" : "row"}
          // Pointer-down, not click: the address bar loses focus as soon as this webview is pressed.
          onPointerDown={(e) => {
            if (e.button !== 0) return;
            e.preventDefault();
            invoke("suggest_pick", pickArgs(row)).catch(console.error);
          }}
        >
          <RowView row={row} />
        </li>
      ))}
    </ul>
  );
}

render(<Suggestions />, document.getElementById("root")!);
