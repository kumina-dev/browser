import { useEffect, useRef, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { looksLikeAddress, pickArgs } from "../suggest/rows";
import { useSuggestions } from "./useSuggestions";
import { ExtensionButtons } from "./ExtensionButtons";

type Props = {
  url: string;
  loading: boolean;
  network: boolean;
  canGoBack: boolean;
  canGoForward: boolean;
  zoom: number;
  focusTick: number;
  update: string | null;
  canBookmark: boolean;
  bookmarked: boolean;
};

const call = (cmd: string, args?: Record<string, unknown>) =>
  invoke(cmd, args).catch(console.error);

export function Toolbar({
  url,
  loading,
  network,
  canGoBack,
  canGoForward,
  zoom,
  focusTick,
  update,
  canBookmark,
  bookmarked,
}: Props) {
  const shown = url === "browser://newtab" ? "" : url;
  
  const zoomed = Math.abs(zoom - 1) > 0.001;

  const [installing, setInstalling] = useState(false);
  const [text, setText] = useState(shown);
  const [editing, setEditing] = useState(false);
  const inputRef = useRef<HTMLInputElement>(null);
  const suggest = useSuggestions(inputRef);

  useEffect(() => {
    if (!editing) setText(shown);
  }, [shown, editing]);

  useEffect(() => {
    if (focusTick > 0) inputRef.current?.focus();
  }, [focusTick]);

  // Enter: the highlighted suggestion, or what's typed (which may be newer than the list).
  const submit = (e: Event) => {
    e.preventDefault();
    const row = suggest.picked() ?? { kind: "input", text, isAddress: looksLikeAddress(text) };
    suggest.hide();
    setEditing(false);
    inputRef.current?.blur();
    call("suggest_pick", pickArgs(row));
  };

  return (
    <div class="toolbar">
      <button class="nav-btn" disabled={!canGoBack} onClick={() => call("go_back")} aria-label="Back">
        <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
          <path d="M9 2L4 7l5 5" stroke="currentColor" stroke-width="1.5" />
        </svg>
      </button>
      {canGoForward && (
        <button class="nav-btn" onClick={() => call("go_forward")} aria-label="Forward">
          <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
            <path d="M5 2l5 5-5 5" stroke="currentColor" stroke-width="1.5" />
          </svg>
        </button>
      )}
      {loading ? (
        <button class="nav-btn" onClick={() => call("stop")} aria-label="Stop">
          <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
            <path d="M3 3l8 8M11 3l-8 8" stroke="currentColor" stroke-width="1.5" />
          </svg>
        </button>
      ) : (
        <button class="nav-btn" onClick={() => call("reload")} aria-label="Reload">
          <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
            <path d="M12 7a5 5 0 1 1-1.5-3.5M12 1.5v3h-3" stroke="currentColor" stroke-width="1.5" />
          </svg>
        </button>
      )}
      <form class="address-form" onSubmit={submit}>
        <input
          ref={inputRef}
          class={zoomed ? "address zoomed" : "address"}
          type="text"
          placeholder="Search or enter address"
          spellcheck={false}
          value={text}
          onInput={(e) => {
            setText(e.currentTarget.value);
            suggest.onInput(e.currentTarget.value);
          }}
          onFocus={(e) => {
            setEditing(true);
            e.currentTarget.select();
          }}
          onBlur={() => {
            setEditing(false);
            // Not at once: a click in the list blurs the address bar before it lands.
            window.setTimeout(suggest.hide, 150);
          }}
          onKeyDown={(e) => {
            if (e.key === "ArrowDown" && suggest.move(1)) e.preventDefault();
            if (e.key === "ArrowUp" && suggest.move(-1)) e.preventDefault();
            if (e.key === "Escape") {
              // First Esc closes the list, the next one gives up editing.
              if (suggest.open) return suggest.hide();
              setText(shown);
              e.currentTarget.blur();
            }
          }}
        />
        {zoomed && (
          <button
            type="button"
            class="zoom-badge"
            title="Reset zoom to 100%"
            onClick={() => call("reset_zoom")}
          >
            {Math.round(zoom * 100)}%
          </button>
        )}
        {/* While a page loads the progress bar already says so. */}
        <span class={network && !loading ? "net-dot on" : "net-dot"} />
        {canBookmark && (
          <button
            type="button"
            class={bookmarked ? "star-btn on" : "star-btn"}
            title={bookmarked ? "Remove bookmark (Ctrl+D)" : "Bookmark this page (Ctrl+D)"}
            aria-label={bookmarked ? "Remove bookmark" : "Bookmark this page"}
            aria-pressed={bookmarked}
            onClick={() => call("bookmark_active")}
          >
            <svg width="14" height="14" viewBox="0 0 14 14">
              <path
                d="M7 1.5l1.7 3.5 3.8.5-2.8 2.6.7 3.8L7 10.1l-3.4 1.8.7-3.8-2.8-2.6 3.8-.5z"
                stroke="currentColor"
                stroke-width="1.2"
                stroke-linejoin="round"
              />
            </svg>
          </button>
        )}
      </form>
      <ExtensionButtons url={url} />
      {update && (
        <button
          class="nav-btn update-btn"
          disabled={installing}
          title={installing ? `Updating to ${update}…` : `Update to ${update} and restart`}
          aria-label={`Update to ${update}`}
          onClick={() => {
            setInstalling(true);
            invoke("install_update").catch((e) => {
              console.error(e);
              setInstalling(false);
            });
          }}
        >
          <span class={installing ? "update-dot installing" : "update-dot"} />
        </button>
      )}
      <button class="nav-btn" onClick={() => call("open_settings")} aria-label="Settings">
        <svg width="14" height="14" viewBox="0 0 14 14" fill="none">
          <path d="M1.5 4h11M1.5 10h11" stroke="currentColor" stroke-width="1.5" />
          <circle cx="5" cy="4" r="1.8" stroke="currentColor" stroke-width="1.5" style={{ fill: "var(--bg-tab-active)" }} />
          <circle cx="9" cy="10" r="1.8" stroke="currentColor" stroke-width="1.5" style={{ fill: "var(--bg-tab-active)" }} />
        </svg>
      </button>
    </div>
  );
}
