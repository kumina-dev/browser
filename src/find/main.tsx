import { render } from "preact";
import { useEffect, useRef, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useSettings } from "../theme";
import "../theme.css";
import "./find.css";

/** The active tab's search, sent by Rust's sync_find; null when its find box is closed. */
type FindState = { tabId: string; term: string; matches: number; active: number } | null;

const call = (cmd: string, args?: Record<string, unknown>) =>
  invoke(cmd, args).catch(console.error);

function Find() {
  useSettings();
  const [state, setState] = useState<FindState>(null);
  const [text, setText] = useState("");
  const inputRef = useRef<HTMLInputElement>(null);
  const tabRef = useRef<string | null>(null);

  useEffect(() => {
    const unState = listen<FindState>("find-state", (e) => {
      const next = e.payload;
      // Another tab's search: show its term. Same tab: keep what's being typed.
      if (next && next.tabId !== tabRef.current) setText(next.term);
      tabRef.current = next?.tabId ?? null;
      setState(next);
    });
    const unFocus = listen("find-focus", () => {
      inputRef.current?.focus();
      inputRef.current?.select();
    });
    return () => {
      unState.then((fn) => fn());
      unFocus.then((fn) => fn());
    };
  }, []);

  const searched = text !== "" && state !== null;
  const none = searched && state.matches === 0;

  return (
    <div class="find">
      <input
        ref={inputRef}
        class={none ? "none" : ""}
        type="text"
        placeholder="Find in page"
        spellcheck={false}
        value={text}
        onInput={(e) => {
          setText(e.currentTarget.value);
          call("find_start", { term: e.currentTarget.value });
        }}
        onKeyDown={(e) => {
          if (e.key === "Enter") call(e.shiftKey ? "find_previous" : "find_next");
          if (e.key === "Escape") call("find_close");
        }}
      />
      <span class={none ? "count none" : "count"}>
        {searched && `${Math.max(state.active, 0)}/${state.matches}`}
      </span>
      <button aria-label="Previous match" title="Previous (Shift+Enter)" onClick={() => call("find_previous")}>
        <svg width="12" height="12" viewBox="0 0 12 12" fill="none">
          <path d="M2 8l4-4 4 4" stroke="currentColor" stroke-width="1.5" />
        </svg>
      </button>
      <button aria-label="Next match" title="Next (Enter)" onClick={() => call("find_next")}>
        <svg width="12" height="12" viewBox="0 0 12 12" fill="none">
          <path d="M2 4l4 4 4-4" stroke="currentColor" stroke-width="1.5" />
        </svg>
      </button>
      <button aria-label="Close" title="Close (Esc)" onClick={() => call("find_close")}>
        <svg width="10" height="10" viewBox="0 0 8 8">
          <path d="M0 0l8 8M8 0L0 8" stroke="currentColor" />
        </svg>
      </button>
    </div>
  );
}

render(<Find />, document.getElementById("root")!);
