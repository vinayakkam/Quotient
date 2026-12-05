// The Quotient mark: a geometric Q (thick ring, square-cut tail) in theme colours, so it
// flips with dark mode. login.html and portal.html carry the same SVG inline.

const MARK = '<svg class="q-mark" viewBox="0 0 48 48" aria-hidden="true"><rect width="48" height="48" rx="11"/><circle class="fg" cx="22.5" cy="22.5" r="11"/><path class="cut" d="M27.5 27.5 38 38"/><path class="fg tail" d="M27.5 27.5 38 38"/></svg>';

export function brandMark(): Element {
  const t = document.createElement("template");
  t.innerHTML = MARK;
  return t.content.firstElementChild!;
}
