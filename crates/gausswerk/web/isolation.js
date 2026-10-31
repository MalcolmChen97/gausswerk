// The threaded web build shares wasm memory between workers, which browsers
// allow only in cross-origin isolated pages (COOP/COEP headers). Hosts that
// can't send the headers get them from a service worker (isolation-sw.js)
// after one reload. Where that can't work either (no service workers, plain
// http), the single-threaded build is opened instead if it was shipped in
// `single-thread/` next to this one.
(() => {
  if (window.crossOriginIsolated) {
    return;
  }
  const reloaded = "gausswerk-isolation-reload";
  const storage = (f) => {
    try {
      return f(window.sessionStorage);
    } catch {
      return null; // Storage can be blocked.
    }
  };
  const fallBack = () => {
    storage((s) => s.removeItem(reloaded));
    fetch("single-thread/index.html", { method: "HEAD" })
      .then((response) => response.ok)
      .catch(() => false)
      .then((found) => {
        if (found) {
          location.replace("single-thread/");
        } else {
          document.body.textContent =
            "Gausswerk's threaded build needs a cross-origin isolated page: serve it " +
            "with the headers Cross-Origin-Opener-Policy: same-origin and " +
            "Cross-Origin-Embedder-Policy: require-corp, over https or on localhost.";
          document.body.style.color = "#ddd";
          document.body.style.font = "16px sans-serif";
          document.body.style.padding = "2em";
        }
      });
  };
  // A reload that didn't make the page isolated won't the second time.
  if (!window.isSecureContext || !("serviceWorker" in navigator) || storage((s) => s.getItem(reloaded))) {
    fallBack();
    return;
  }
  navigator.serviceWorker.register("isolation-sw.js").then(() => {
    storage((s) => s.setItem(reloaded, "1"));
    if (navigator.serviceWorker.controller) {
      location.reload();
    } else {
      navigator.serviceWorker.addEventListener("controllerchange", () => location.reload());
    }
  }, fallBack);
})();
