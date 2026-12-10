import type { TabState } from "../App";
import { WindowControls } from "./WindowControls";

type Props = { tabs: TabState[]; activeId: string };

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
          <div key={tab.id} class={`tab ${tab.id === activeId ? "active" : ""}`} title={tab.title}>
            {tab.loading && <span class="tab-loading" />}
            <span class="tab-title">{tabLabel(tab)}</span>
            <button class="tab-close" aria-label="Close tab">
              <svg width="8" height="8" viewBox="0 0 8 8">
                <path d="M0 0l8 8M8 0L0 8" stroke="currentColor" />
              </svg>
            </button>
          </div>
        ))}
        <button class="tab-new" aria-label="New tab">+</button>
      </div>
      <div class="drag-fill" data-tauri-drag-region />
      <WindowControls />
    </div>
  );
}