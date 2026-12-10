import { useEffect, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./App.css";
import { TabBar } from "./components/TabBar";
import { Toolbar } from "./components/Toolbar";

export type TabState = { id: string; url: string; title: string; loading: boolean };
type Snapshot = { tabs: TabState[]; activeId: string | null };

export default function App() {
  const [snap, setSnap] = useState<Snapshot>({ tabs: [], activeId: null });
  const [focusTick, setFocusTick] = useState(0);

  useEffect(() => {
    invoke<Snapshot>("get_tabs").then(setSnap).catch(console.error);
    const unTabs = listen<Snapshot>("tabs-changed", (e) => setSnap(e.payload));
    const unFocus = listen("focus-address", () => setFocusTick((n) => n + 1));
    return () => {
      unTabs.then((fn) => fn());
      unFocus.then((fn) => fn());
    };
  }, []);

  const active = snap.tabs.find((t) => t.id === snap.activeId);
  
  return (
    <div class="chrome">
      <TabBar tabs={snap.tabs} activeId={snap.activeId} />
      <Toolbar url={active?.url ?? ""} loading={active?.loading ?? false} focusTick={focusTick} />
    </div>
  );
}
