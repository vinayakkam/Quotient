// Installable web app (docs/ui.md §3): registers the service worker and offers an
// "Install app" button where the browser supports it.

type InstallEvent = Event & { prompt(): Promise<void>; userChoice: Promise<{ outcome: string }> };

let deferred: InstallEvent | null = null;
const buttons: HTMLButtonElement[] = [];

function sync() {
  for (const b of buttons) b.hidden = !deferred;
}

window.addEventListener("beforeinstallprompt", (e) => {
  e.preventDefault();
  deferred = e as InstallEvent;
  sync();
});
window.addEventListener("appinstalled", () => {
  deferred = null;
  sync();
});

/// A button that shows the browser's install dialog. Hidden until the browser allows it
/// (Chrome, Edge, Samsung Internet on Android and desktop).
export function installButton(label = "Install app"): HTMLButtonElement {
  const b = document.createElement("button");
  b.type = "button";
  b.className = "install";
  b.textContent = label;
  b.addEventListener("click", async () => {
    if (!deferred) return;
    await deferred.prompt();
    await deferred.userChoice;
    deferred = null;
    sync();
  });
  buttons.push(b);
  sync();
  return b;
}

/// True when already running as an installed app.
export function isInstalled(): boolean {
  return window.matchMedia("(display-mode: standalone)").matches;
}

/// iPhone and iPad have no install prompt: Safari's Share menu has "Add to Home Screen".
export function isIos(): boolean {
  return /iphone|ipad|ipod/i.test(navigator.userAgent);
}

/// Point the page at another manifest (the customer's own chat app).
export function useManifest(href: string) {
  let link = document.querySelector<HTMLLinkElement>('link[rel="manifest"]');
  if (!link) {
    link = document.createElement("link");
    link.rel = "manifest";
    document.head.append(link);
  }
  link.href = href;
}

// Only in the production build: in `vite dev` a cached shell would hide code changes.
if (import.meta.env.PROD && "serviceWorker" in navigator) {
  window.addEventListener("load", () => {
    navigator.serviceWorker.register("/sw.js").catch(() => {
      // No offline shell; the app still works online.
    });
  });
}
