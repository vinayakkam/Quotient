// Product pictures: the owner's uploaded photo, else a generic line icon chosen from the
// product's name and category. Photos load through the owner token (an <img src> could
// not send it from another device), then show from a local blob URL.

import { authFetch } from "./auth";

const SVG_NS = "http://www.w3.org/2000/svg";

// 24x24 line drawings, stroke = currentColor.
const ART: Record<string, string> = {
  pipe: "M2 9h13v6H2zM15 7.5h3v9h-3zM18 10h4v4h-4M5 9v6M10 9v6",
  elbow: "M4 3h6v7a4 4 0 0 0 4 4h7v6h-7A10 10 0 0 1 4 10zM4 6h6M18 14v6",
  tap: "M4 10h9a3 3 0 0 1 3 3v2h3v-2a6 6 0 0 0-6-6h-1V4h2M9 4h4M4 7v6M18 18v1.5M18 21v.5",
  bulb: "M9 18h6M10 21h4M12 3a6 6 0 0 0-3.5 10.9c.6.5 1 1.2 1 2V16h5v-.1c0-.8.4-1.5 1-2A6 6 0 0 0 12 3z",
  wire: "M12 4a8 8 0 1 0 8 8M12 8a4 4 0 1 0 4 4M12 12h10",
  switch: "M5 3h14v18H5zM9 8h6v8H9zM12 10v4",
  bolt: "M13 2L4 14h7l-1 8 9-12h-7z",
  paint: "M4 3h13v5H4zM17 5h3v6h-8v3M10 14h4v7h-4z",
  brush: "M18 3l3 3-9 9-3-3zM9 12l-3 1c-2 1-2 4-4 5 3 1 6 0 7-2l1-3",
  wrench: "M14.7 6.3a4 4 0 0 0-5.4 5.4L3 18l3 3 6.3-6.3a4 4 0 0 0 5.4-5.4l-2.5 2.5-2.4-.6-.6-2.4z",
  hammer: "M14 4l6 6-3 3-6-6zM11 7L3 15l3 3 8-8",
  screw: "M8 3h8v3H8zM10 6h4v13l-2 2-2-2zM10 9l4 1.5M10 12l4 1.5M10 15l4 1.5",
  brick: "M3 5h18v14H3zM3 9.7h18M3 14.3h18M9 5v4.7M15 5v4.7M6 9.7v4.6M12 9.7v4.6M18 9.7v4.6M9 14.3V19M15 14.3V19",
  bag: "M5 7h14l-1 14H6zM9 7V5a3 3 0 0 1 6 0v2",
  rod: "M3 15L15 3M9 21L21 9M6 18L18 6M5 13l1.5 1.5M9 9l1.5 1.5M13 5l1.5 1.5",
  box: "M21 8l-9-5-9 5v8l9 5 9-5zM3 8l9 5 9-5M12 13v8",
};

// First match wins: product name keywords, then the category.
const BY_NAME: [RegExp, string][] = [
  [/bulb|led|lamp|tube ?light/i, "bulb"],
  [/binding wire/i, "rod"],
  [/wire|cable|coil/i, "wire"],
  [/switch|socket|mcb|plug/i, "switch"],
  [/elbow|tee|coupler|socket|bend|union|reducer/i, "elbow"],
  [/tap|valve|cock|faucet/i, "tap"],
  [/pipe|hose/i, "pipe"],
  [/brush|roller/i, "brush"],
  [/paint|primer|putty|enamel|emulsion/i, "paint"],
  [/screw|bolt|nut|nail|anchor/i, "screw"],
  [/hammer/i, "hammer"],
  [/wrench|spanner|plier|driver/i, "wrench"],
  [/cement|sand|mortar/i, "bag"],
  [/tmt|\bbar\b|rod|rebar|binding/i, "rod"],
  [/brick|block|tile/i, "brick"],
];
const BY_CATEGORY: Record<string, string> = {
  pipes: "pipe",
  fittings: "elbow",
  electrical: "bolt",
  paint: "paint",
  tools: "wrench",
  building: "brick",
};

export function artFor(name: string, category: string): string {
  return BY_NAME.find(([re]) => re.test(name))?.[1] ?? BY_CATEGORY[category.toLowerCase()] ?? "box";
}

/// The generic line picture for a product.
export function productIcon(name: string, category: string, size = 28): SVGSVGElement {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", "0 0 24 24");
  svg.setAttribute("width", String(size));
  svg.setAttribute("height", String(size));
  svg.setAttribute("fill", "none");
  svg.setAttribute("stroke", "currentColor");
  svg.setAttribute("stroke-width", "1.6");
  svg.setAttribute("stroke-linecap", "round");
  svg.setAttribute("stroke-linejoin", "round");
  svg.setAttribute("aria-hidden", "true");
  const path = document.createElementNS(SVG_NS, "path");
  path.setAttribute("d", ART[artFor(name, category)]);
  svg.append(path);
  return svg;
}

const blobs = new Map<string, Promise<string | null>>();

/// Object URL for a product photo, cached per version.
function photoUrl(productId: number, version: string): Promise<string | null> {
  const key = `${productId}@${version}`;
  let url = blobs.get(key);
  if (!url) {
    url = authFetch(`/api/products/${productId}/image?v=${encodeURIComponent(version)}`)
      .then((r) => (r.ok ? r.blob() : null))
      .then((b) => (b ? URL.createObjectURL(b) : null))
      .catch(() => null);
    blobs.set(key, url);
  }
  return url;
}

/// A square thumbnail: the photo when there is one (`version` = its updated_at), else the icon.
export function thumb(p: { id: number; name: string; category: string }, version: string | null, size = 48): HTMLElement {
  const box = document.createElement("span");
  box.className = "thumb";
  box.style.width = box.style.height = `${size}px`;
  box.append(productIcon(p.name, p.category, Math.round(size * 0.58)));
  if (version) {
    photoUrl(p.id, version).then((url) => {
      if (!url) return;
      const img = document.createElement("img");
      img.src = url;
      img.alt = `Photo of ${p.name}`;
      box.replaceChildren(img);
      box.classList.add("has-photo");
    });
  }
  return box;
}

/// Shrink a picked photo to at most `max` px on the long side and re-encode it (WebP,
/// else JPEG), so uploads stay small even from a phone camera.
export async function shrink(file: File, max = 800): Promise<Blob> {
  const bitmap = await createImageBitmap(file);
  const scale = Math.min(1, max / Math.max(bitmap.width, bitmap.height));
  const canvas = document.createElement("canvas");
  canvas.width = Math.round(bitmap.width * scale);
  canvas.height = Math.round(bitmap.height * scale);
  canvas.getContext("2d")!.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
  bitmap.close();
  const encode = (type: string) => new Promise<Blob | null>((ok) => canvas.toBlob(ok, type, 0.85));
  const webp = await encode("image/webp");
  // Some browsers silently return PNG for an unsupported type; accept only what we asked for.
  if (webp && webp.type === "image/webp") return webp;
  const jpeg = await encode("image/jpeg");
  if (!jpeg) throw new Error("this photo could not be read");
  return jpeg;
}
