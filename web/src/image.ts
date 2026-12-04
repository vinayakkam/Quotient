// Pictures for printing, at most `max` px on the long side.

const MAX_PNG_BYTES = 1024 * 1024;

function draw(bitmap: ImageBitmap, max: number, onWhite: boolean): HTMLCanvasElement {
  const scale = Math.min(1, max / Math.max(bitmap.width, bitmap.height));
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(bitmap.width * scale));
  canvas.height = Math.max(1, Math.round(bitmap.height * scale));
  const ctx = canvas.getContext("2d")!;
  if (onWhite) {
    ctx.fillStyle = "#ffffff";
    ctx.fillRect(0, 0, canvas.width, canvas.height);
  }
  ctx.drawImage(bitmap, 0, 0, canvas.width, canvas.height);
  return canvas;
}

function encode(canvas: HTMLCanvasElement, type: "image/png" | "image/jpeg"): Promise<Blob> {
  return new Promise((ok, fail) =>
    canvas.toBlob((b) => (b ? ok(b) : fail(new Error("this picture could not be read"))), type, 0.9),
  );
}

/// A shop logo (P2/T31). A picture that can be transparent (PNG, WebP, GIF, SVG) stays a
/// PNG with its transparent background, which the quote and invoice PDFs print on white.
/// A photo, or a PNG over 1 MB, becomes a JPEG on white.
export async function toLogo(file: File, max = 600): Promise<Blob> {
  const bitmap = await createImageBitmap(file);
  try {
    if (file.type !== "image/jpeg") {
      const png = await encode(draw(bitmap, max, false), "image/png");
      if (png.size <= MAX_PNG_BYTES) return png;
    }
    return await encode(draw(bitmap, max, true), "image/jpeg");
  } finally {
    bitmap.close();
  }
}
