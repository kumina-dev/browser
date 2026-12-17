import { useEffect, useState } from "preact/hooks";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import { useSettings } from "../theme";
import { AdblockIcon } from "./AdblockIcon";

type Extension = { id: string; name: string; enabled: boolean; icon: string | null; popup: boolean };

/** Opens extension `id`'s popup under its button. */
function openPopup(id: string, button: Element) {
  const right = button.getBoundingClientRect().right;
  invoke("extension_popup", { id, right }).catch(console.error);
}

/** The site of `url` if it's a website. */
function host(url: string) {
  return /^https?:/.test(url) ? (URL.parse(url)?.hostname ?? null) : null;
}

/** Ad blocking's button, then one per enabled extension with a toolbar popup. A popup opens
 *  under its button. `url` is the active tab's, for whether ad blocking is on there. */
export function ExtensionButtons({ url }: { url: string }) {
  const [list, setList] = useState<Extension[]>([]);
  const [settings] = useSettings();
  const site = host(url);
  const blocking = !!settings?.adblock && !(site && settings.adblockOff.includes(site));

  useEffect(() => {
    const load = () => invoke<Extension[]>("extensions_list").then(setList).catch(console.error);
    load();
    const unlisten = listen("extensions-changed", load);
    // The extension's popup shortcut, pressed anywhere in the browser.
    const unlistenShortcut = listen<string>("extension-shortcut", ({ payload: id }) => {
      const button = document.querySelector(`[data-extension="${id}"]`);
      if (button) openPopup(id, button);
    });
    return () => {
      unlisten.then((f) => f());
      unlistenShortcut.then((f) => f());
    };
  }, []);

  return (
    <>
      <button
        data-extension="adblock"
        class={`nav-btn ext-btn ${blocking ? "" : "off"}`}
        title={blocking ? "Ad blocking" : "Ad blocking (off here)"}
        aria-label="Ad blocking"
        onClick={(ev) => openPopup("adblock", ev.currentTarget)}
      >
        <AdblockIcon />
      </button>
      {list
        .filter((e) => e.enabled && e.popup)
        .map((e) => (
          <button
            key={e.id}
            data-extension={e.id}
            class="nav-btn ext-btn"
            title={e.name}
            aria-label={e.name}
            onClick={(ev) => openPopup(e.id, ev.currentTarget)}
          >
            {e.icon ? <img src={e.icon} alt="" draggable={false} /> : <span>{e.name.charAt(0)}</span>}
          </button>
        ))}
    </>
  );
}
