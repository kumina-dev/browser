import { invoke } from "@tauri-apps/api/core";
import type { TabState } from "../App";
import { WindowControls } from "./WindowControls";

type Props = { tabs: TabState[]; activeId: string | null };

const call = (cmd: string, args?: Record<string, unknown>) =>
  invoke(cmd, args).catch(console.error);

function tabLabel(tab: TabState) {
  if (tab.title) return tab.title;
  try {
    return new URL(tab.url).hostname || "New tab";
  } catch {
    return "New tab";
  }
}

export function TabBar({ tabs, activeId }: Props) {
  return (
    <div class="tabbar" data-tauri-drag-region>
      <div class="tabs">
        {tabs.map((tab) => (
          <div
            key={tab.id}
            class={`tab ${tab.id === activeId ? "active" : ""}`}
            title={tab.title}
            onMouseDown={(e) => {
              if (e.button === 0) call("activate_tab", { id: tab.id });
              if (e.button === 1) e.preventDefault();
            }}
            onAuxClick={(e) => {
              if (e.button === 1) call("close_tab", { id: tab.id });
            }}
          >
            {tab.loading && <span class="tab-loading" />}
            <span class="tab-title">{tabLabel(tab)}</span>
            <button
              class="tab-close"
              aria-label="Close tab"
              onMouseDown={(e) => e.stopPropagation()}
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
        <button class="tab-new" aria-label="New tab" onClick={() => call("new_tab")}>
          +
        </button>
      </div>
      <div class="drag-fill" data-tauri-drag-region />
      <WindowControls />
    </div>
  );
}