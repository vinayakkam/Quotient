// Metrics: all-time totals as stat tiles, then one small bar chart per measure
// for each shop day. Monochrome (docs/ui.md): one series per chart, so no legend; the
// title names it. Every bar shows its value on hover or keyboard focus, and the same
// numbers are in a table below.

import "./theme.css";
import "./theme";
import "./shell";
import { api, el, rupees, say } from "./ui";

type Metrics = {
  time: { enquiries: number; quoted: number; avg_ms: number; median_ms: number; baseline_minutes: number; saved_minutes: number };
  actions: { automatic: number; needed_approval: number; approved: number; edited: number; rejected: number; pending: number };
  recovered: { total: number };
  orders: { total: number; paid: number; paid_paise: number; unpaid_paise: number };
};
type Day = { date: string; enquiries: number; quotes_sent: number; orders_paid: number; paid_paise: number; saved_minutes: number };

type Measure = { key: keyof Omit<Day, "date">; title: string; fmt: (n: number) => string };
const MEASURES: Measure[] = [
  { key: "enquiries", title: "Enquiries", fmt: String },
  { key: "quotes_sent", title: "Quotes sent", fmt: String },
  { key: "orders_paid", title: "Orders paid", fmt: String },
  { key: "paid_paise", title: "Money in", fmt: rupees },
  { key: "saved_minutes", title: "Owner time saved", fmt: minutes },
];

const flash = document.querySelector<HTMLParagraphElement>("#flash")!;
const tilesEl = document.querySelector<HTMLDivElement>("#tiles")!;
const chartsEl = document.querySelector<HTMLDivElement>("#charts")!;
const tableEl = document.querySelector<HTMLTableElement>("#table")!;
const tabs = [...document.querySelectorAll<HTMLButtonElement>('[role="tab"][data-days]')];
let days = Number(new URLSearchParams(location.search).get("days")) || 14;
let series: Day[] = [];
const SVG = "http://www.w3.org/2000/svg";

function minutes(m: number): string {
  if (m < 60) return `${Math.round(m)} min`;
  const h = Math.floor(m / 60);
  return `${h} h ${Math.round(m - h * 60)} min`;
}

function seconds(ms: number): string {
  return ms < 60_000 ? `${Math.round(ms / 1000)} s` : minutes(ms / 60_000);
}

/// "2026-12-04" -> "4 Dec"
function shortDate(d: string): string {
  const [y, m, day] = d.split("-").map(Number);
  return new Date(y, m - 1, day).toLocaleDateString("en-IN", { day: "numeric", month: "short" });
}

function tile(label: string, value: string, sub: string) {
  const t = el("div", "tile");
  t.append(el("div", "meta", label), el("div", "v", value), el("div", "sub", sub));
  return t;
}

function renderTiles(m: Metrics) {
  const a = m.actions;
  const decided = a.automatic + a.needed_approval;
  tilesEl.replaceChildren(
    tile("Owner time saved", minutes(m.time.saved_minutes), `vs ${m.time.baseline_minutes} min by hand per enquiry`),
    tile("Handled by assistant", String(m.time.enquiries), `${m.time.quoted} quoted`),
    tile("Median time to quote", m.time.quoted ? seconds(m.time.median_ms) : "–", m.time.quoted ? `average ${seconds(m.time.avg_ms)}` : "No quotes yet"),
    tile("Sent without asking you", decided ? `${Math.round((a.automatic / decided) * 100)}%` : "–", `${a.automatic} automatic · ${a.needed_approval} needed approval`),
    tile("Money in", rupees(m.orders.paid_paise), `${m.orders.paid} of ${m.orders.total} orders paid`),
    tile("To collect", rupees(m.orders.unpaid_paise), "Open unpaid orders"),
    tile("Problems handled", String(m.recovered.total), "Out of stock, unclear or failed steps"),
  );
}

/// A rounded top for a bar anchored to the baseline: 4px radius on the data end only.
function barPath(x: number, y: number, w: number, h: number): string {
  const r = Math.min(4, w / 2, h);
  return `M${x},${y + h}V${y + r}Q${x},${y} ${x + r},${y}H${x + w - r}Q${x + w},${y} ${x + w},${y + r}V${y + h}Z`;
}

function niceMax(v: number): number {
  if (v <= 0) return 1;
  const p = 10 ** Math.floor(Math.log10(v));
  return [1, 2, 2.5, 5, 10].map((s) => s * p).find((s) => s >= v) ?? v;
}

/// Draws into `box`, already on the page, so the chart is sized in real pixels and its
/// text is never scaled down.
function chart(m: Measure, box: HTMLElement) {
  const values = series.map((d) => d[m.key]);
  const total = values.reduce((s, v) => s + v, 0);
  const h = el("h3", undefined, m.title);
  h.id = `c-${m.key}`;
  box.append(h, el("div", "total", `${m.fmt(m.key === "saved_minutes" ? Math.round(total * 10) / 10 : total)} in ${series.length} days`));

  const pad = parseFloat(getComputedStyle(box).paddingLeft) + parseFloat(getComputedStyle(box).paddingRight);
  const width = Math.max(200, box.clientWidth - pad);
  const height = 150;
  const top = 8;
  const bottom = 20;
  const plotH = height - top - bottom;
  const max = niceMax(Math.max(...values));
  const slot = width / Math.max(values.length, 1);
  const gap = 2;
  const barW = Math.max(2, Math.min(16, slot - gap));

  const svg = document.createElementNS(SVG, "svg");
  svg.setAttribute("viewBox", `0 0 ${width} ${height}`);
  svg.setAttribute("role", "group");
  svg.setAttribute("aria-labelledby", h.id);
  const axis = document.createElementNS(SVG, "line");
  axis.setAttribute("class", "axis");
  axis.setAttribute("x1", "0");
  axis.setAttribute("x2", String(width));
  axis.setAttribute("y1", String(top + plotH));
  axis.setAttribute("y2", String(top + plotH));
  svg.append(axis);

  const tip = el("div", "tip");
  tip.hidden = true;
  const show = (g: SVGGElement, i: number) => {
    for (const other of svg.querySelectorAll("g.on")) other.classList.remove("on");
    g.classList.add("on");
    tip.textContent = `${shortDate(series[i].date)}: ${m.fmt(values[i])}`;
    const cx = (i + 0.5) * slot;
    const y = top + plotH - (values[i] / max) * plotH;
    const r = svg.getBoundingClientRect();
    const b = box.getBoundingClientRect();
    const scale = r.width / width || 1;
    tip.style.left = `${r.left - b.left + cx * scale}px`;
    tip.style.top = `${r.top - b.top + y * scale - 6}px`;
    tip.hidden = false;
  };
  const hide = (g: SVGGElement) => {
    g.classList.remove("on");
    tip.hidden = true;
  };

  values.forEach((v, i) => {
    const g = document.createElementNS(SVG, "g");
    const x = i * slot + (slot - barW) / 2;
    const bh = (v / max) * plotH;
    if (bh > 0) {
      const bar = document.createElementNS(SVG, "path");
      bar.setAttribute("class", "bar");
      bar.setAttribute("d", barPath(x, top + plotH - bh, barW, Math.max(bh, 1)));
      g.append(bar);
    }
    // The hit area is the whole column, wider and taller than the bar.
    const hit = document.createElementNS(SVG, "rect");
    hit.setAttribute("class", "hit");
    hit.setAttribute("x", String(i * slot));
    hit.setAttribute("y", "0");
    hit.setAttribute("width", String(slot));
    hit.setAttribute("height", String(top + plotH));
    hit.setAttribute("tabindex", "0");
    hit.setAttribute("aria-label", `${shortDate(series[i].date)}: ${m.fmt(v)}`);
    g.append(hit);
    g.addEventListener("pointerenter", () => show(g, i));
    g.addEventListener("pointerleave", () => hide(g));
    hit.addEventListener("focus", () => show(g, i));
    hit.addEventListener("blur", () => hide(g));
    svg.append(g);
  });

  // First, middle and last dates only: enough to place the bars in time.
  const ticks = [...new Set([0, Math.floor((values.length - 1) / 2), values.length - 1])];
  for (const i of ticks) {
    if (i < 0) continue;
    const t = document.createElementNS(SVG, "text");
    t.setAttribute("class", "tick");
    t.setAttribute("x", String((i + 0.5) * slot));
    t.setAttribute("y", String(height - 4));
    t.setAttribute("text-anchor", i === 0 ? "start" : i === values.length - 1 ? "end" : "middle");
    if (i === 0) t.setAttribute("x", String(i * slot + (slot - barW) / 2));
    if (i === values.length - 1) t.setAttribute("x", String(i * slot + (slot + barW) / 2));
    t.textContent = shortDate(series[i].date);
    svg.append(t);
  }
  const maxLabel = document.createElementNS(SVG, "text");
  maxLabel.setAttribute("class", "tick");
  maxLabel.setAttribute("x", "0");
  maxLabel.setAttribute("y", String(top - 1));
  maxLabel.textContent = Math.max(...values) > 0 ? `max ${m.fmt(Math.max(...values))}` : "";
  svg.append(maxLabel);

  svg.setAttribute("width", String(width));
  svg.setAttribute("height", String(height));
  box.append(svg, tip);
}

function renderCharts() {
  const boxes = MEASURES.map(() => el("section", "chart"));
  chartsEl.replaceChildren(...boxes);
  MEASURES.forEach((m, i) => chart(m, boxes[i]));
  const head = el("tr");
  head.append(el("th", undefined, "Day"), ...MEASURES.map((m) => el("th", undefined, m.title)));
  const rows = [...series].reverse().map((d) => {
    const tr = el("tr");
    tr.append(el("td", undefined, shortDate(d.date)), ...MEASURES.map((m) => el("td", undefined, m.fmt(d[m.key]))));
    return tr;
  });
  const thead = el("thead");
  thead.append(head);
  const tbody = el("tbody");
  tbody.append(...rows);
  tableEl.replaceChildren(thead, tbody);
}

async function load() {
  // The browser's offset in minutes east of UTC, so days match the owner's clock.
  const tz = -new Date().getTimezoneOffset();
  try {
    const [m, d] = await Promise.all([
      api<Metrics>("/api/metrics"),
      api<Day[]>(`/api/metrics/daily?days=${days}&tz_offset_minutes=${tz}`),
    ]);
    renderTiles(m);
    series = d;
    renderCharts();
  } catch (e) {
    say(flash, `Cannot load metrics: ${(e as Error).message}`, "error");
  }
}

function select(next: number) {
  days = next;
  for (const t of tabs) t.setAttribute("aria-selected", String(Number(t.dataset.days) === next));
  history.replaceState(null, "", next === 14 ? location.pathname : `?days=${next}`);
  load();
}

for (const t of tabs) t.addEventListener("click", () => select(Number(t.dataset.days)));
let width = chartsEl.clientWidth;
new ResizeObserver(() => {
  if (series.length && Math.abs(chartsEl.clientWidth - width) > 20) {
    width = chartsEl.clientWidth;
    renderCharts();
  }
}).observe(chartsEl);
select(days);
setInterval(() => {
  if (!document.hidden) load();
}, 60_000);
