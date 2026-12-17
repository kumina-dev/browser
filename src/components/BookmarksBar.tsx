import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import type { Bookmark } from "../App";

function Globe() {
  return (
    <svg class="bookmark-icon" viewBox="0 0 16 16" fill="none" stroke="currentColor">
      <circle cx="8" cy="8" r="6.5" />
      <path d="M1.5 8h13M8 1.5c-2 2-2.8 4-2.8 6.5S6 12.5 8 14.5M8 1.5c2 2 2.8 4 2.8 6.5S10 12.5 8 14.5" />
    </svg>
  );
}

function Favicon({ src }: { src: string }) {
  const [failed, setFailed] = useState(false);
  if (!src || failed) return <Globe />;
  return <img class="bookmark-icon" src={src} alt="" onError={() => setFailed(true)} />;
}

const open = (url: string, background: boolean) =>
  invoke("open_bookmark", { url, background }).catch(console.error);

export function BookmarksBar({ bookmarks }: { bookmarks: Bookmark[] }) {
  const stripRef = useRef<HTMLDivElement>(null);

  // Fade whichever edge still has bookmarks scrolled out of view, like the tab strip.
  function updateFades() {
    const strip = stripRef.current;
    if (!strip) return;
    const max = strip.scrollWidth - strip.clientWidth;
    strip.classList.toggle("fade-left", strip.scrollLeft > 1);
    strip.classList.toggle("fade-right", strip.scrollLeft < max - 1);
  }

  useEffect(() => {
    const strip = stripRef.current;
    if (!strip) return;
    const observer = new ResizeObserver(updateFades);
    observer.observe(strip);
    return () => observer.disconnect();
  }, []);

  useLayoutEffect(updateFades, [bookmarks]);

  function onWheel(e: WheelEvent) {
    const strip = stripRef.current;
    if (!strip || strip.scrollWidth <= strip.clientWidth) return;
    e.preventDefault();
    strip.scrollLeft += Math.abs(e.deltaY) > Math.abs(e.deltaX) ? e.deltaY : e.deltaX;
  }

  return (
    <div class="bookmarks-bar" ref={stripRef} onScroll={updateFades} onWheel={onWheel}>
      {bookmarks.length === 0 && (
        <span class="bookmarks-empty">No bookmarks yet. Press Ctrl+D to bookmark a page.</span>
      )}
      {bookmarks.map((b) => (
        <button
          key={b.url}
          class="bookmark"
          title={b.title ? `${b.title}\n${b.url}` : b.url}
          onClick={(e) => open(b.url, e.ctrlKey)}
          // Middle button: no autoscroll, and auxclick opens it in the background.
          onMouseDown={(e) => {
            if (e.button === 1) e.preventDefault();
          }}
          onAuxClick={(e) => {
            if (e.button === 1) open(b.url, true);
          }}
        >
          <Favicon key={b.favicon} src={b.favicon} />
          <span class="bookmark-title">{b.title || b.url.replace(/^https?:\/\/(www\.)?/, "")}</span>
        </button>
      ))}
    </div>
  );
}
