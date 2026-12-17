import { render } from "preact";
import { useEffect, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useSettings } from "../theme";
import { AdblockIcon } from "../components/AdblockIcon";
import "../theme.css";
import "./adblock.css";

/** From adblock_page_info, for the active tab. `host` is null on pages that aren't websites. */
type PageInfo = { tab: string; host: string | null; blocked: number; enabled: boolean; siteOff: boolean };
type Blocked = { tab: string; count: number };

/** Ad blocking's toolbar popup: what it blocked on this page, and its switch for this site. */
function Popup() {
  const [settings] = useSettings();
  const [info, setInfo] = useState<PageInfo | null>(null);
  const [busy, setBusy] = useState(false);

  // Again whenever the settings change: on/off and the sites list are in them.
  useEffect(() => {
    invoke<PageInfo>("adblock_page_info").then(setInfo).catch(console.error);
  }, [settings]);

  useEffect(() => {
    const unlisten = listen<Blocked>("adblock-blocked", ({ payload }) =>
      setInfo((info) => (info && info.tab === payload.tab ? { ...info, blocked: payload.count } : info)),
    );
    return () => {
      unlisten.then((fn) => fn());
    };
  }, []);

  const toggle = () => {
    if (!info?.host || busy) return;
    setBusy(true);
    invoke("adblock_set_site", { host: info.host, off: !info.siteOff })
      .catch(console.error)
      .finally(() => setBusy(false));
  };

  const on = !!info?.enabled && !info.siteOff;

  return (
    <div class="popup">
      <header>
        <span class={on ? "icon on" : "icon"}>
          <AdblockIcon size={18} />
        </span>
        <span class="name">Ad blocking</span>
      </header>

      {info && !info.enabled ? (
        <p class="message">
          Off everywhere. Turn it on in Settings → Extensions.
        </p>
      ) : info && !info.host ? (
        <p class="message">Nothing to block on this page.</p>
      ) : (
        <>
          <div class="count">
            <span class="number">{info ? info.blocked.toLocaleString("en") : "–"}</span>
            <span class="label">
              {info?.siteOff ? "Not blocking on this site" : "Blocked on this page"}
            </span>
          </div>
          <div class="site">
            <div class="site-text">
              <div class="host" title={info?.host ?? ""}>
                {info?.host ?? ""}
              </div>
            </div>
            <button
              role="switch"
              aria-checked={on}
              aria-label="Ad blocking on this site"
              class={`switch ${on ? "on" : ""}`}
              disabled={!info || busy}
              onClick={toggle}
            />
          </div>
        </>
      )}
    </div>
  );
}

render(<Popup />, document.getElementById("root")!);
