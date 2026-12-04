const statusEl = document.querySelector<HTMLSpanElement>("#status")!;

fetch("/api/health")
  .then((r) => (r.ok ? r.text() : Promise.reject(r.status)))
  .then((text) => (statusEl.textContent = text))
  .catch((err) => (statusEl.textContent = `unreachable (${err})`));
