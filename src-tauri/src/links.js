// Ctrl+click and middle-click on links open a background tab.
// Other new-window requests (target=_blank, window.open) are handled in Rust by on_new_window.
(() => {
  if (window.top !== window || !window.chrome || !window.chrome.webview) return;

  const open = (e) => {
    // Bubble phase on window: the page had its chance to handle the click.
    if (e.defaultPrevented || !(e.target instanceof Element)) return;
    const a = e.target.closest("a[href]");
    if (!a || typeof a.href !== "string" || !/^https?:/i.test(a.href)) return;
    e.preventDefault();
    window.chrome.webview.postMessage(
      JSON.stringify({ kind: "browser-open-background", url: a.href })
    );
  };

  window.addEventListener("click", (e) => {
    if (e.button === 0 && e.ctrlKey && !e.shiftKey) open(e);
  });
  window.addEventListener("auxclick", (e) => {
    if (e.button === 1) open(e);
  });

  // The mouse's back/forward buttons: WebView2 handles them within this webview, Rust
  // only when the tab's history crosses between an internal page and a website.
  window.addEventListener("mouseup", (e) => {
    if (e.button !== 3 && e.button !== 4) return;
    window.chrome.webview.postMessage(
      JSON.stringify({ kind: "browser-history", back: e.button === 3 })
    );
  });
})();
