// Light / dark / system theme per device (docs/ui.md §2). Importing this module applies
// the saved choice; the app shell's toggle calls `cycleTheme`.

export type Theme = "light" | "dark" | "system";

const KEY = "quotient_theme";

export function savedTheme(): Theme {
  try {
    const t = localStorage.getItem(KEY);
    return t === "light" || t === "dark" ? t : "system";
  } catch {
    return "system";
  }
}

export function applyTheme(t: Theme) {
  if (t === "system") delete document.documentElement.dataset.theme;
  else document.documentElement.dataset.theme = t;
  try {
    if (t === "system") localStorage.removeItem(KEY);
    else localStorage.setItem(KEY, t);
  } catch {
    // Storage blocked (private mode): the choice lasts for this page only.
  }
}

/// system -> light -> dark -> system. Returns the new choice.
export function cycleTheme(): Theme {
  const next: Theme = { system: "light", light: "dark", dark: "system" }[savedTheme()] as Theme;
  applyTheme(next);
  return next;
}

applyTheme(savedTheme());
