(() => {
  if (window.top !== window || !window.chrome || !window.chrome.webview) return;

  const seenClasses = new Set();
  const seenIds = new Set();
  let first = true;
  let queue = [];
  let pending = false;
  let sheet = null;

  const hide = (selectors) => {
    const target = document.head || document.documentElement;
    if (!target) {
      document.addEventListener("readystatechange", () => hide(selectors), { once: true });
      return;
    }
    if (!sheet || !sheet.ownerNode || !sheet.ownerNode.isConnected) {
      const style = document.createElement("style");
      target.appendChild(style);
      sheet = style.sheet;
    }
    for (const sel of selectors) {
      try {
        sheet.insertRule(`${sel}{display:none!important}`, sheet.cssRules.length);
      } catch {
        // invalid selector for this engine, skip
      }
    }
  };

  Object.defineProperty(window, "__browserCosmeticHide", { value: hide });

  const visit = (el, classes, ids) => {
    if (el.id && !seenIds.has(el.id)) {
      seenIds.add(el.id);
      ids.push(el.id);
    }
    if (el.classList) {
      for (const c of el.classList) {
        if (!seenClasses.has(c)) {
          seenClasses.add(c);
          classes.push(c);
        }
      }
    }
  };

  const send = (classes, ids) => {
    window.chrome.webview.postMessage(
      JSON.stringify({ kind: "browser-cosmetic", first, classes, ids })
    );
    first = false;
  };

  const flush = () => {
    pending = false;
    const classes = [];
    const ids = [];
    for (const { node, deep } of queue) {
      if (!node.isConnected) continue;
      visit(node, classes, ids);
      if (deep && node.querySelectorAll) {
        node.querySelectorAll("[class],[id]").forEach((el) => visit(el, classes, ids));
      }
    }
    queue = [];
    if (classes.length || ids.length) send(classes, ids);
  };

  const schedule = (node, deep) => {
    queue.push({ node, deep });
    if (!pending) {
      pending = true;
      setTimeout(flush, 50);
    }
  };

  // Ask for site-specific rules right away, before the DOM exists.
  send([], []);

  const start = () => {
    schedule(document.documentElement, true);
    new MutationObserver((mutations) => {
      for (const m of mutations) {
        if (m.type === "attributes") {
          if (m.target.nodeType === 1) schedule(m.target, false);
        } else {
          for (const n of m.addedNodes) if (n.nodeType === 1) schedule(n, true);
        }
      }
    }).observe(document.documentElement, {
      childList: true,
      subtree: true,
      attributes: true,
      attributeFilter: ["class", "id"],
    });
  };

  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", start, { once: true });
  } else {
    start();
  }
})();
