import { useEffect, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import "./App.css";
import { TabBar } from "./components/TabBar";
import { Toolbar } from "./components/Toolbar";

export type TabState = { id: string; url: string; title: string; loading: boolean };
type TabUpdate = { id: string; url?: string; title?: string; loading?: boolean };

export default function App() {
  const [tab, setTab] = useState<TabState>({ id: "tab-1", url: "", title: "", loading: true });

  useEffect(() => {
    const apply = (update: TabUpdate) => setTab((t) => ({ ...t, ...update }));
    invoke<TabUpdate>("active_tab_info").then(apply).catch(console.error);
    const unlisten = listen<TabUpdate>("tab-updated", (e) => apply(e.payload));
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);
  
  return (
    <div class="chrome">
      <TabBar tabs={[tab]} activeId={tab.id} />
      <Toolbar url={tab.url} loading={tab.loading} />
    </div>
  );
}
