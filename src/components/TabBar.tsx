import { invoke } from "@tauri-apps/api/core";
import { useEffect, useLayoutEffect, useRef, useState } from "preact/hooks";
import appIcon from "../../icon.svg";
import type { TabState } from "../App";
import { WindowControls } from "./WindowControls";

type Props = { tabs: TabState[]; activeId: string | null };

const DRAG_THRESHOLD = 4;

const call = (cmd: string, args?: Record<string, unknown>) =>
  invoke(cmd, args).catch(console.error);

function tabLabel(tab: TabState) {
  if (tab.title) return tab.title;
  if (tab.url === "browser://newtab") return "New tab";
  try {
    return new URL(tab.url).hostname || "New tab";
  } catch {
    return "New tab";
  }
}

function Globe() {
  return (
    <svg class="tab-icon" viewBox="0 0 16 16" fill="none" stroke="currentColor">
      <circle cx="8" cy="8" r="6.5" />
      <path d="M1.5 8h13M8 1.5c-2 2-2.8 4-2.8 6.5S6 12.5 8 14.5M8 1.5c2 2 2.8 4 2.8 6.5S10 12.5 8 14.5" />
    </svg>
  );
}

/** Keyed by src by the caller, so a new favicon gets a fresh try after an error. */
function Favicon({ src }: { src: string }) {
  const [failed, setFailed] = useState(false);
  if (failed) return <Globe />;
  return (
    <img class="tab-icon" src={src} alt="" draggable={false} onError={() => setFailed(true)} />
  );
}

function TabIcon({ tab }: { tab: TabState }) {
  if (tab.loading) return <span class="tab-loading" />;
  if (tab.url.startsWith("browser://")) {
    return <img class="tab-icon" src={appIcon} alt="" draggable={false} />;
  }
  if (tab.favicon) return <Favicon key={tab.favicon} src={tab.favicon} />;
  return <Globe />;
}

type Drag = {
  id: string;
  from: number;
  to: number;
  startX: number;
  startScroll: number;
  started: boolean;
  els: HTMLElement[];
  centers: number[];
  shift: number;
};

export function TabBar({ tabs, activeId }: Props) {
  const stripRef = useRef<HTMLDivElement>(null);
  const drag = useRef<Drag | null>(null);
  const settling = useRef(false);

  const tabEls = () =>
    Array.from(stripRef.current?.querySelectorAll<HTMLElement>(".tab") ?? []);

  function clearTransforms() {
    const strip = stripRef.current;
    if (!strip) return;
    strip.classList.remove("dragging");
    const els = tabEls();
    for (const el of els) {
      el.classList.remove("drag");
      el.style.transition = "none";
      el.style.transform = "";
    }
    void strip.offsetWidth;
    for (const el of els) el.style.transition = "";
  }

  function update(clientX: number) {
    const d = drag.current;
    const strip = stripRef.current;
    if (!d || !strip) return;
    const dx = clientX - d.startX + (strip.scrollLeft - d.startScroll);

    if (!d.started) {
      if (Math.abs(dx) < DRAG_THRESHOLD) return;
      d.started = true;
      strip.classList.add("dragging");
      d.els[d.from].classList.add("drag");
    }

    const min = d.centers[0] - d.centers[d.from];
    const max = d.centers[d.centers.length - 1] - d.centers[d.from];
    const x = Math.max(min, Math.min(max, dx));
    d.els[d.from].style.transform = `translateX(${x}px)`;

    const center = d.centers[d.from] + x;
    let to = 0;
    d.centers.forEach((c, i) => {
      if (i !== d.from && c < center) to++;
    });
    d.to = to;

    d.els.forEach((el, i) => {
      if (i === d.from) return;
      let offset = 0;
      if (d.from < to && i > d.from && i <= to) offset = -d.shift;
      if (to < d.from && i >= to && i < d.from) offset = d.shift;
      el.style.transform = offset ? `translateX(${offset}px)` : "";
    });
  }

  function start(e: PointerEvent, index: number, id: string) {
    if (e.button !== 0 || drag.current) return;
    const strip = stripRef.current;
    if (!strip) return;
    const els = tabEls();
    const sr = strip.getBoundingClientRect();
    const rects = els.map((el) => el.getBoundingClientRect());
    const gap = rects.length > 1 ? rects[1].left - rects[0].right : 0;
    drag.current = {
      id,
      from: index,
      to: index,
      startX: e.clientX,
      startScroll: strip.scrollLeft,
      started: false,
      els,
      centers: rects.map((r) => r.left - sr.left + strip.scrollLeft + r.width / 2),
      shift: rects[index].width + gap,
    };
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }

  function end(commit: boolean) {
    const d = drag.current;
    if (!d) return;
    drag.current = null;
    call("activate_tab", { id: d.id });

    if (commit && d.started && d.to !== d.from) {
      // Keep transforms until Rust's new order renders, then clear before paint.
      settling.current = true;
      call("move_tab", { id: d.id, to: d.to }).then(() =>
        setTimeout(() => {
          if (settling.current) {
            settling.current = false;
            clearTransforms();
          }
        }, 300),
      );
    } else {
      clearTransforms();
    }
  }

  const order = tabs.map((t) => t.id).join(",");
  useLayoutEffect(() => {
    if (drag.current) end(false);
    if (settling.current) {
      settling.current = false;
      clearTransforms();
    }
  }, [order]);

  // Fade whichever edge still has tabs scrolled out of view.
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

  useLayoutEffect(updateFades, [tabs.length]);

  useLayoutEffect(() => {
    const el = stripRef.current?.querySelector<HTMLElement>(".tab.active");
    el?.scrollIntoView({ block: "nearest", inline: "nearest" });
  }, [activeId]);

  function onWheel(e: WheelEvent) {
    const strip = stripRef.current;
    if (!strip || strip.scrollWidth <= strip.clientWidth) return;
    e.preventDefault();
    strip.scrollLeft += Math.abs(e.deltaY) > Math.abs(e.deltaX) ? e.deltaY : e.deltaX;
  }

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.key === "Escape" && drag.current) end(false);
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, []);
  
  return (
    <div class="tabbar" data-tauri-drag-region>
      <div class="tabs" ref={stripRef} onScroll={updateFades} onWheel={onWheel}>
        {tabs.map((tab, i) => (
          <div
            key={tab.id}
            class={`tab ${tab.id === activeId ? "active" : ""}`}
            title={tab.title}
            onPointerDown={(e) => start(e, i, tab.id)}
            onPointerMove={(e) => update(e.clientX)}
            onPointerUp={() => end(true)}
            onPointerCancel={() => end(false)}
            onMouseDown={(e) => {
              if (e.button === 0) call("activate_tab", { id: tab.id });
              if (e.button === 1) e.preventDefault();
            }}
            onAuxClick={(e) => {
              if (e.button === 1) call("close_tab", { id: tab.id });
            }}
          >
            <TabIcon tab={tab} />
            <span class="tab-title">{tabLabel(tab)}</span>
            <button
              class="tab-close"
              aria-label="Close tab"
              onPointerDown={(e) => e.stopPropagation()}
              onClick={(e) => {
                e.stopPropagation();
                call("close_tab", { id: tab.id });
              }}
            >
              <svg width="8" height="8" viewBox="0 0 8 8">
                <path d="M0 0l8 8M8 0L0 8" stroke="currentColor" />
              </svg>
            </button>
          </div>
        ))}
      </div>
      <button class="tab-new" aria-label="New tab" onClick={() => call("new_tab")}>
        +
      </button>
      <div class="drag-fill" data-tauri-drag-region />
      <WindowControls />
    </div>
  );
}