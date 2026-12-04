//! A small PDF page builder for the quote and the tax invoice: Helvetica text with real
//! widths (so money can be right-aligned and long names wrapped), lines, filled boxes
//! and one image (the shop logo, JPEG or PNG). Hand-written PDF 1.4 with the 14 standard fonts,
//! so there is no font file and no PDF dependency.
//!
//! Coordinates are PDF points from the top-left of an A4 page (595 x 842); the builder
//! flips them to PDF's bottom-left origin.

pub const PAGE_W: f32 = 595.0;
pub const PAGE_H: f32 = 842.0;
pub const MARGIN: f32 = 40.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Font {
    Regular,
    Bold,
}

/// Grey level for fills and text: 0 black, 1 white.
pub type Grey = f32;

// Advance widths (1/1000 em) of Helvetica and Helvetica-Bold for ASCII 32..=126, from the
// Adobe font metrics of the standard 14 fonts.
const HELVETICA: [u16; 95] = [
    278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667,
    611, 778, 722, 278, 500, 667, 556, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556, 556, 222, 222, 500,
    222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];
const HELVETICA_BOLD: [u16; 95] = [
    278, 333, 474, 556, 556, 889, 722, 238, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556,
    556, 556, 556, 556, 556, 556, 556, 333, 333, 584, 584, 584, 611, 975, 722, 722, 722, 722, 667,
    611, 778, 722, 278, 556, 722, 611, 833, 722, 778, 667, 778, 722, 667, 611, 722, 667, 944, 667,
    667, 611, 333, 278, 333, 584, 556, 333, 556, 611, 556, 611, 556, 333, 611, 611, 278, 278, 556,
    278, 889, 611, 611, 611, 611, 389, 556, 333, 611, 556, 778, 556, 556, 500, 389, 280, 389, 584,
];

/// Only printable ASCII is drawn; anything else becomes `?` (Helvetica here is WinAnsi).
fn ascii(c: char) -> char {
    if (' '..='~').contains(&c) { c } else { '?' }
}

/// Width of `s` in points at `size`.
pub fn width(s: &str, font: Font, size: f32) -> f32 {
    let table = match font {
        Font::Regular => &HELVETICA,
        Font::Bold => &HELVETICA_BOLD,
    };
    let units: u32 = s.chars().map(|c| u32::from(table[ascii(c) as usize - 32])).sum();
    units as f32 * size / 1000.0
}

/// Break `s` into lines no wider than `max` points (words longer than a line are cut).
pub fn wrap(s: &str, font: Font, size: f32, max: f32) -> Vec<String> {
    let mut lines = Vec::new();
    let mut line = String::new();
    for word in s.split_whitespace() {
        let candidate = if line.is_empty() { word.to_owned() } else { format!("{line} {word}") };
        if width(&candidate, font, size) <= max {
            line = candidate;
            continue;
        }
        if !line.is_empty() {
            lines.push(std::mem::take(&mut line));
        }
        let mut piece = String::new();
        for c in word.chars() {
            if !piece.is_empty() && width(&format!("{piece}{c}"), font, size) > max {
                lines.push(std::mem::take(&mut piece));
            }
            piece.push(c);
        }
        line = piece;
    }
    if !line.is_empty() || lines.is_empty() {
        lines.push(line);
    }
    lines
}

fn escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars().map(ascii) {
        if matches!(c, '\\' | '(' | ')') {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

/// Largest logo side accepted, in pixels, so a small file cannot unpack into a huge one.
const MAX_SIDE: u32 = 2000;

/// An image to place on the page: a JPEG embedded as it is, or a PNG decoded and stored
/// compressed, with any transparency blended onto white (a PDF image without a mask has
/// no transparency, and a browser's JPEG conversion turns it black).
#[derive(Clone)]
pub struct Image {
    /// The file as uploaded, for serving it back.
    pub bytes: Vec<u8>,
    pub content_type: &'static str,
    pub width: u32,
    pub height: u32,
    /// 1 grey, 3 RGB, 4 CMYK.
    pub components: u8,
    /// What goes in the PDF stream, and its filter.
    stream: Vec<u8>,
    filter: &'static str,
}

impl Image {
    /// A JPEG or PNG we can embed, or `None`.
    pub fn parse(bytes: Vec<u8>) -> Option<Image> {
        if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            Image::png(bytes)
        } else {
            Image::jpeg(bytes)
        }
    }

    /// Reads the size from the frame header.
    fn jpeg(bytes: Vec<u8>) -> Option<Image> {
        if !bytes.starts_with(&[0xFF, 0xD8]) {
            return None;
        }
        let mut i = 2;
        while i + 4 <= bytes.len() {
            if bytes[i] != 0xFF {
                return None;
            }
            let marker = bytes[i + 1];
            if marker == 0xFF {
                i += 1;
                continue;
            }
            let len = usize::from(u16::from_be_bytes([bytes[i + 2], bytes[i + 3]]));
            // SOF0..SOF2 (baseline, extended, progressive): precision, height, width, components.
            if matches!(marker, 0xC0..=0xC2) && i + 9 < bytes.len() {
                let height = u32::from(u16::from_be_bytes([bytes[i + 5], bytes[i + 6]]));
                let width = u32::from(u16::from_be_bytes([bytes[i + 7], bytes[i + 8]]));
                let components = bytes[i + 9];
                if width == 0 || height == 0 || !matches!(components, 1 | 3 | 4) {
                    return None;
                }
                return Some(Image {
                    stream: bytes.clone(),
                    bytes,
                    content_type: "image/jpeg",
                    width,
                    height,
                    components,
                    filter: "/DCTDecode",
                });
            }
            if marker == 0xD9 || marker == 0xDA {
                return None;
            }
            i += 2 + len;
        }
        None
    }

    /// Decodes to 8-bit grey or RGB, blends alpha onto white, then deflates the pixels.
    fn png(bytes: Vec<u8>) -> Option<Image> {
        use png::{BitDepth, ColorType, Transformations};
        use std::io::Write;

        let mut decoder = png::Decoder::new_with_limits(std::io::Cursor::new(&bytes), png::Limits { bytes: 32 << 20 });
        // Palette and low bit depths become 8-bit grey or RGB, tRNS becomes alpha.
        decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
        let mut reader = decoder.read_info().ok()?;
        let (width, height) = reader.info().size();
        if width == 0 || height == 0 || width > MAX_SIDE || height > MAX_SIDE {
            return None;
        }
        let mut buf = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut buf).ok()?;
        if frame.bit_depth != BitDepth::Eight {
            return None;
        }
        let px = &buf[..frame.buffer_size()];
        // Alpha over a white page: c * a + 255 * (1 - a), rounded.
        let over_white = |c: u8, a: u8| ((u32::from(c) * u32::from(a) + 255 * (255 - u32::from(a)) + 127) / 255) as u8;
        let (components, raw): (u8, Vec<u8>) = match frame.color_type {
            ColorType::Grayscale => (1, px.to_vec()),
            ColorType::Rgb => (3, px.to_vec()),
            ColorType::GrayscaleAlpha => (1, px.as_chunks::<2>().0.iter().map(|p| over_white(p[0], p[1])).collect()),
            ColorType::Rgba => (
                3,
                px.as_chunks::<4>()
                    .0
                    .iter()
                    .flat_map(|p| [over_white(p[0], p[3]), over_white(p[1], p[3]), over_white(p[2], p[3])])
                    .collect(),
            ),
            ColorType::Indexed => return None,
        };
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&raw).ok()?;
        let stream = z.finish().ok()?;
        Some(Image { bytes, content_type: "image/png", width, height, components, stream, filter: "/FlateDecode" })
    }
}

#[derive(Default)]
pub struct Doc {
    pages: Vec<String>,
    image: Option<Image>,
}

impl Doc {
    pub fn new() -> Self {
        Doc { pages: vec![String::new()], image: None }
    }

    pub fn page_count(&self) -> usize {
        self.pages.len()
    }

    pub fn new_page(&mut self) {
        self.pages.push(String::new());
    }

    fn ops(&mut self) -> &mut String {
        self.pages.last_mut().expect("a document always has a page")
    }

    /// Text with its baseline at `y`, left edge at `x`.
    pub fn text(&mut self, x: f32, y: f32, font: Font, size: f32, grey: Grey, s: &str) {
        let f = if font == Font::Bold { "F2" } else { "F1" };
        let op = format!(
            "BT {grey:.2} g /{f} {size:.1} Tf {x:.2} {:.2} Td ({}) Tj ET\n",
            PAGE_H - y,
            escape(s)
        );
        self.ops().push_str(&op);
    }

    /// Text whose right edge is at `right`.
    pub fn text_right(&mut self, right: f32, y: f32, font: Font, size: f32, grey: Grey, s: &str) {
        self.text(right - width(s, font, size), y, font, size, grey, s);
    }

    pub fn line(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, w: f32, grey: Grey) {
        let op = format!(
            "{grey:.2} G {w:.2} w {x1:.2} {:.2} m {x2:.2} {:.2} l S\n",
            PAGE_H - y1,
            PAGE_H - y2
        );
        self.ops().push_str(&op);
    }

    /// Filled rectangle, top-left at (`x`, `y`).
    pub fn fill(&mut self, x: f32, y: f32, w: f32, h: f32, grey: Grey) {
        let op = format!("{grey:.2} g {x:.2} {:.2} {w:.2} {h:.2} re f\n", PAGE_H - y - h);
        self.ops().push_str(&op);
    }

    /// Outlined rectangle, top-left at (`x`, `y`).
    pub fn stroke_rect(&mut self, x: f32, y: f32, w: f32, h: f32, lw: f32, grey: Grey) {
        let op = format!("{grey:.2} G {lw:.2} w {x:.2} {:.2} {w:.2} {h:.2} re S\n", PAGE_H - y - h);
        self.ops().push_str(&op);
    }

    /// Draw the document's image (the logo) fitted inside the box, keeping its proportions.
    /// Returns the drawn width. Only one image per document.
    pub fn image(&mut self, img: &Image, x: f32, y: f32, max_w: f32, max_h: f32) -> f32 {
        let scale = (max_w / img.width as f32).min(max_h / img.height as f32);
        let (w, h) = (img.width as f32 * scale, img.height as f32 * scale);
        self.image = Some(img.clone());
        let op = format!("q {w:.2} 0 0 {h:.2} {x:.2} {:.2} cm /Im1 Do Q\n", PAGE_H - y - h);
        self.ops().push_str(&op);
        w
    }

    /// Serialize with a correct cross-reference table. `footer` gets (page, of) and is
    /// drawn at the bottom of every page.
    pub fn finish(mut self, footer: impl Fn(usize, usize) -> String) -> Vec<u8> {
        let n = self.pages.len();
        for (i, page) in self.pages.iter_mut().enumerate() {
            let label = footer(i + 1, n);
            let x = PAGE_W - MARGIN - width(&label, Font::Regular, 8.0);
            page.push_str(&format!(
                "BT 0.45 g /F1 8.0 Tf {x:.2} {:.2} Td ({}) Tj ET\n",
                MARGIN - 18.0,
                escape(&label)
            ));
        }
        // Objects: 1 catalog, 2 pages, 3 Helvetica, 4 Helvetica-Bold, 5 image (or a
        // placeholder null), then (page, content) pairs.
        let page_ids: Vec<usize> = (0..n).map(|i| 6 + 2 * i).collect();
        let mut objects: Vec<Vec<u8>> = vec![
            b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
            format!(
                "<< /Type /Pages /Kids [{}] /Count {n} >>",
                page_ids.iter().map(|id| format!("{id} 0 R")).collect::<Vec<_>>().join(" ")
            )
            .into_bytes(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec(),
            b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica-Bold /Encoding /WinAnsiEncoding >>".to_vec(),
        ];
        match &self.image {
            Some(img) => {
                let space = match img.components {
                    1 => "/DeviceGray",
                    4 => "/DeviceCMYK",
                    _ => "/DeviceRGB",
                };
                // Adobe CMYK JPEGs are stored inverted.
                let decode = if img.components == 4 { " /Decode [1 0 1 0 1 0 1 0]" } else { "" };
                let mut obj = format!(
                    "<< /Type /XObject /Subtype /Image /Width {} /Height {} /ColorSpace {space} /BitsPerComponent 8 /Filter {}{decode} /Length {} >>\nstream\n",
                    img.width,
                    img.height,
                    img.filter,
                    img.stream.len()
                )
                .into_bytes();
                obj.extend_from_slice(&img.stream);
                obj.extend_from_slice(b"\nendstream");
                objects.push(obj);
            }
            None => objects.push(b"null".to_vec()),
        }
        let xobject = if self.image.is_some() { " /XObject << /Im1 5 0 R >>" } else { "" };
        for (i, stream) in self.pages.iter().enumerate() {
            objects.push(
                format!(
                    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 {PAGE_W} {PAGE_H}] \
                     /Resources << /Font << /F1 3 0 R /F2 4 0 R >>{xobject} >> /Contents {} 0 R >>",
                    page_ids[i] + 1
                )
                .into_bytes(),
            );
            objects.push(
                format!("<< /Length {} >>\nstream\n{stream}\nendstream", stream.len()).into_bytes(),
            );
        }

        let mut out = b"%PDF-1.4\n%\xE2\xE3\xCF\xD3\n".to_vec();
        let mut offsets = Vec::with_capacity(objects.len());
        for (i, obj) in objects.iter().enumerate() {
            offsets.push(out.len());
            out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
            out.extend_from_slice(obj);
            out.extend_from_slice(b"\nendobj\n");
        }
        let xref = out.len();
        out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objects.len() + 1).as_bytes(),
        );
        out
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn widths_and_wrapping() {
        // "Rs 1,234.50": R 722 + s 500 + space 278 + 6 digits x 556 + comma 278 + period 278
        assert!((width("Rs 1,234.50", Font::Regular, 10.0) - 53.92).abs() < 0.01);
        assert!(width("Total", Font::Bold, 10.0) > width("Total", Font::Regular, 10.0));
        let lines = wrap("Copper Wire 1.5 sq mm, 90 m coil, red insulation", Font::Regular, 9.0, 100.0);
        assert!(lines.len() > 1);
        assert!(lines.iter().all(|l| width(l, Font::Regular, 9.0) <= 100.0));
        assert_eq!(wrap("", Font::Regular, 9.0, 50.0), vec![String::new()]);
    }

    #[test]
    fn reads_jpeg_size() {
        // SOI, APP0 (len 4), SOF0: len 11, precision 8, height 2, width 3, 3 components.
        let mut j = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x04, 0x00, 0x00];
        j.extend([0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x02, 0x00, 0x03, 0x03, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0]);
        j.extend([0xFF, 0xD9]);
        let p = Image::parse(j).unwrap();
        assert_eq!((p.width, p.height, p.components, p.content_type), (3, 2, 3, "image/jpeg"));
        assert!(Image::parse(b"\x89PNG".to_vec()).is_none());
    }

    /// A 2x1 RGBA PNG: one opaque red pixel, one fully transparent black pixel.
    pub(crate) fn transparent_png() -> Vec<u8> {
        let mut out = Vec::new();
        {
            let mut enc = png::Encoder::new(&mut out, 2, 1);
            enc.set_color(png::ColorType::Rgba);
            enc.set_depth(png::BitDepth::Eight);
            let mut w = enc.write_header().unwrap();
            w.write_image_data(&[255, 0, 0, 255, 0, 0, 0, 0]).unwrap();
        }
        out
    }

    #[test]
    fn transparent_png_prints_on_white() {
        use std::io::Read;
        let img = Image::parse(transparent_png()).unwrap();
        assert_eq!((img.width, img.height, img.components, img.content_type, img.filter), (2, 1, 3, "image/png", "/FlateDecode"));
        let mut raw = Vec::new();
        flate2::read::ZlibDecoder::new(&img.stream[..]).read_to_end(&mut raw).unwrap();
        // Red stays red; the transparent pixel is white, not black.
        assert_eq!(raw, [255, 0, 0, 255, 255, 255]);
        let mut d = Doc::new();
        d.image(&img, 40.0, 40.0, 100.0, 50.0);
        let pdf = d.finish(|p, n| format!("{p}/{n}"));
        assert!(String::from_utf8_lossy(&pdf).contains("/Filter /FlateDecode /Length"));
        // Broken or oversized PNGs are refused, not half-drawn.
        let mut broken = transparent_png();
        broken.truncate(30);
        assert!(Image::parse(broken).is_none());
    }

    #[test]
    fn xref_offsets_point_at_objects() {
        let mut d = Doc::new();
        d.text(40.0, 60.0, Font::Bold, 12.0, 0.0, "Hello (world)");
        d.new_page();
        d.fill(40.0, 80.0, 100.0, 20.0, 0.9);
        let pdf = d.finish(|p, n| format!("Page {p} of {n}"));
        let text = String::from_utf8_lossy(&pdf).into_owned();
        let start: usize = text.rsplit("startxref\n").next().unwrap().lines().next().unwrap().parse().unwrap();
        assert!(pdf[start..].starts_with(b"xref\n"));
        let entries: Vec<&str> = text[start..].lines().skip(3).take_while(|l| l.ends_with(" n ")).collect();
        for (i, e) in entries.iter().enumerate() {
            let off: usize = e[..10].parse().unwrap();
            assert!(pdf[off..].starts_with(format!("{} 0 obj\n", i + 1).as_bytes()), "object {}", i + 1);
        }
        assert!(text.contains("/Count 2") && text.contains("Hello \\(world\\)") && text.contains("Page 2 of 2"));
    }
}
