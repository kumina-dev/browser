import { useState } from "preact/hooks";
import { WindowControls } from "./WindowControls";

type Tab = { id: number; title: string };

let nextId = 3;

export function TabBar() {
  const [tabs, setTabs] = useState<Tab[]>([
    { id: 1, title: "Google" },
    { id: 2, title: "GitHub" },
  ]);
  const [activeId, setActiveId] = useState(1);

  const closeTab = (id: number, e: MouseEvent) => {
    e.stopPropagation();
    const rest = tabs.filter((t) => t.id !== id);
    setTabs(rest);
    if (id === activeId && rest.length > 0) setActiveId(rest[rest.length - 1].id);
  };

  const newTab = () => {
    const tab = { id: nextId++, title: "New tab" };
    setTabs([...tabs, tab]);
    setActiveId(tab.id);
  };

  return (
    <div class="tabbar" data-tauri-drag-region>
      <div class="tabs">
        {tabs.map((tab) => (
          <div
            key={tab.id}
            class={`tab ${tab.id === activeId ? "active" : ""}`}
            onMouseDown={() => setActiveId(tab.id)}
          >
            <span class="tab-title">{tab.title}</span>
            <button class="tab-close" onMouseDown={(e) => closeTab(tab.id, e)} aria-label="Close tab">
              <svg width="8" height="8" viewBox="0 0 8 8">
                <path d="M0 0l8 8M8 0L0 8" stroke="currentColor" />
              </svg>
            </button>
          </div>
        ))}
        <button class="tab-new" onClick={newTab} aria-label="New tab">+</button>
      </div>
      <div class="drag-fill" data-tauri-drag-region />
      <WindowControls />
    </div>
  );
}