// Light / dark / system toggle for the owner top bar and the customer pages.

import { icon, type IconName } from "./icons";
import { cycleTheme, savedTheme, type Theme } from "./theme";

const THEME_LABEL: Record<Theme, string> = {
  system: "Theme: system",
  light: "Theme: light",
  dark: "Theme: dark",
};
const THEME_ICON: Record<Theme, IconName> = { system: "system", light: "sun", dark: "moon" };

export function themeButton() {
  const b = document.createElement("button");
  b.className = "icon-button";
  b.type = "button";
  const show = (t: Theme) => {
    b.replaceChildren(icon(THEME_ICON[t]));
    b.setAttribute("aria-label", `${THEME_LABEL[t]}. Change theme`);
    b.title = THEME_LABEL[t];
  };
  show(savedTheme());
  b.addEventListener("click", () => show(cycleTheme()));
  return b;
}
