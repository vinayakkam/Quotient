//! The look shared by the quotation and the tax invoice (P1/T37): shop logo and details
//! with the document title in the header, two party boxes, a ruled item table that
//! continues on new pages with its header repeated, and a totals block with the grand
//! total on a black band. Black and white only, like the app.

use crate::pdfdoc::{Doc, Font, Image, MARGIN, PAGE_H, PAGE_W, width, wrap};
use crate::settings::Shop;

pub const CONTENT_W: f32 = PAGE_W - 2.0 * MARGIN;
const RIGHT: f32 = PAGE_W - MARGIN;
/// Lowest baseline used for content; the footer sits below it.
const BOTTOM: f32 = PAGE_H - 64.0;

/// Indian digit grouping: 12345678 paise -> "1,23,456.78".
pub fn inr(paise: i64) -> String {
    let neg = paise < 0;
    let p = paise.abs();
    let (r, f) = (p / 100, p % 100);
    let digits = r.to_string();
    let grouped = if digits.len() <= 3 {
        digits
    } else {
        let (head, last3) = digits.split_at(digits.len() - 3);
        let mut parts: Vec<String> = Vec::new();
        let mut h = head.to_owned();
        while h.len() > 2 {
            let cut = h.len() - 2;
            parts.insert(0, h[cut..].to_owned());
            h.truncate(cut);
        }
        if !h.is_empty() {
            parts.insert(0, h);
        }
        format!("{},{last3}", parts.join(","))
    };
    format!("{}{grouped}.{f:02}", if neg { "-" } else { "" })
}

/// "Rs 1,23,456.78".
pub fn rs(paise: i64) -> String {
    format!("Rs {}", inr(paise))
}

/// Draws the page header and returns the y below it.
pub fn header(doc: &mut Doc, shop: &Shop, logo: Option<&Image>, title: &str, meta: &[(&str, String)]) -> f32 {
    let top = MARGIN;
    let mut x = MARGIN;
    if let Some(logo) = logo {
        let w = doc.image(logo, MARGIN, top, 120.0, 56.0);
        x += w + 14.0;
    }
    // Shop block on the left, wrapped so it never runs into the title.
    let shop_w = PAGE_W / 2.0 + 20.0 - x;
    let mut y = top + 15.0;
    for (i, line) in wrap(&shop.name, Font::Bold, 15.0, shop_w).iter().enumerate() {
        doc.text(x, y + i as f32 * 17.0, Font::Bold, 15.0, 0.0, line);
        y = top + 15.0 + i as f32 * 17.0;
    }
    y += 14.0;
    if let Some(a) = &shop.address {
        for line in wrap(a, Font::Regular, 8.5, shop_w) {
            doc.text(x, y, Font::Regular, 8.5, 0.3, &line);
            y += 11.0;
        }
    }
    match &shop.gstin {
        Some(g) => doc.text(x, y, Font::Bold, 8.5, 0.0, &format!("GSTIN {g}")),
        None => doc.text(x, y, Font::Regular, 8.5, 0.45, "GSTIN not registered"),
    }
    let left_bottom = (y + 6.0).max(top + 60.0);

    // Title and document details on the right.
    doc.text_right(RIGHT, top + 18.0, Font::Bold, 20.0, 0.0, title);
    let mut ry = top + 36.0;
    for (label, value) in meta {
        doc.text_right(RIGHT, ry, Font::Bold, 9.0, 0.0, value);
        doc.text_right(RIGHT - width(value, Font::Bold, 9.0) - 8.0, ry, Font::Regular, 8.0, 0.45, label);
        ry += 12.0;
    }
    let bottom = left_bottom.max(ry);
    doc.line(MARGIN, bottom + 4.0, RIGHT, bottom + 4.0, 2.0, 0.0);
    bottom + 18.0
}

/// Two side-by-side boxes, e.g. Bill to and Details. Returns the y below them.
pub fn parties(doc: &mut Doc, y: f32, left: (&str, Vec<String>), right: (&str, Vec<String>)) -> f32 {
    let gap = 12.0;
    let w = (CONTENT_W - gap) / 2.0;
    let rows = |lines: &Vec<String>| {
        lines.iter().map(|l| wrap(l, Font::Regular, 9.0, w - 20.0).len()).sum::<usize>()
    };
    let h = 30.0 + 12.0 * rows(&left.1).max(rows(&right.1)) as f32;
    for (i, (title, lines)) in [left, right].into_iter().enumerate() {
        let x = MARGIN + i as f32 * (w + gap);
        doc.fill(x, y, w, h, 0.95);
        doc.text(x + 10.0, y + 15.0, Font::Bold, 7.5, 0.4, &title.to_uppercase());
        let mut ly = y + 29.0;
        for (n, line) in lines.iter().enumerate() {
            let font = if n == 0 { Font::Bold } else { Font::Regular };
            for part in wrap(line, font, 9.0, w - 20.0) {
                doc.text(x + 10.0, ly, font, 9.0, 0.0, &part);
                ly += 12.0;
            }
        }
    }
    y + h + 16.0
}

pub struct Col {
    pub title: &'static str,
    pub width: f32,
    pub right: bool,
}

pub const fn col(title: &'static str, width: f32, right: bool) -> Col {
    Col { title, width, right }
}

fn table_head(doc: &mut Doc, y: f32, cols: &[Col], size: f32) -> f32 {
    doc.fill(MARGIN, y, CONTENT_W, 20.0, 0.0);
    let mut x = MARGIN;
    for c in cols {
        let t = c.title.to_uppercase();
        if c.right {
            doc.text_right(x + c.width - 6.0, y + 13.5, Font::Bold, size - 0.5, 1.0, &t);
        } else {
            doc.text(x + 6.0, y + 13.5, Font::Bold, size - 0.5, 1.0, &t);
        }
        x += c.width;
    }
    y + 20.0
}

/// Item table. Text in left-aligned columns wraps; rows move to a new page (with the
/// header again) when they do not fit. Returns the y below the table.
pub fn table(doc: &mut Doc, mut y: f32, cols: &[Col], rows: &[Vec<String>], size: f32) -> f32 {
    y = table_head(doc, y, cols, size);
    for (i, row) in rows.iter().enumerate() {
        let cells: Vec<Vec<String>> = cols
            .iter()
            .zip(row)
            .map(|(c, v)| if c.right { vec![v.clone()] } else { wrap(v, Font::Regular, size, c.width - 12.0) })
            .collect();
        let lines = cells.iter().map(Vec::len).max().unwrap_or(1);
        let h = 10.0 + lines as f32 * (size + 3.0);
        if y + h > BOTTOM {
            doc.new_page();
            y = table_head(doc, MARGIN, cols, size);
        }
        if i % 2 == 1 {
            doc.fill(MARGIN, y, CONTENT_W, h, 0.965);
        }
        let mut x = MARGIN;
        for (c, cell) in cols.iter().zip(&cells) {
            for (n, line) in cell.iter().enumerate() {
                let by = y + 6.0 + size + n as f32 * (size + 3.0);
                if c.right {
                    doc.text_right(x + c.width - 6.0, by, Font::Regular, size, 0.0, line);
                } else {
                    doc.text(x + 6.0, by, Font::Regular, size, 0.0, line);
                }
            }
            x += c.width;
        }
        y += h;
        doc.line(MARGIN, y, RIGHT, y, 0.5, 0.8);
    }
    doc.line(MARGIN, y, RIGHT, y, 1.2, 0.0);
    y + 14.0
}

/// Make sure `needed` points fit below `y`, else start a new page.
pub fn room(doc: &mut Doc, y: f32, needed: f32) -> f32 {
    if y + needed > BOTTOM {
        doc.new_page();
        MARGIN
    } else {
        y
    }
}

/// Totals on the right; the last row is the grand total on a black band.
pub fn totals(doc: &mut Doc, y: f32, rows: &[(String, i64)]) -> f32 {
    let mut y = room(doc, y, 18.0 * rows.len() as f32 + 30.0);
    let w = 230.0;
    let x = RIGHT - w;
    let (last, rest) = rows.split_last().expect("at least the total");
    for (label, paise) in rest {
        doc.text(x + 8.0, y + 11.0, Font::Regular, 9.0, 0.3, label);
        doc.text_right(RIGHT - 8.0, y + 11.0, Font::Regular, 9.0, 0.0, &rs(*paise));
        y += 17.0;
    }
    doc.fill(x, y + 2.0, w, 26.0, 0.0);
    doc.text(x + 8.0, y + 19.5, Font::Bold, 10.5, 1.0, &last.0);
    doc.text_right(RIGHT - 8.0, y + 19.5, Font::Bold, 12.0, 1.0, &rs(last.1));
    y + 44.0
}

/// A small titled block of text lines across the page (notes, terms).
pub fn notes(doc: &mut Doc, y: f32, title: &str, lines: &[String]) -> f32 {
    let wrapped: Vec<String> = lines.iter().flat_map(|l| wrap(l, Font::Regular, 8.5, CONTENT_W)).collect();
    let mut y = room(doc, y, 18.0 + 11.0 * wrapped.len() as f32);
    doc.text(MARGIN, y + 8.0, Font::Bold, 7.5, 0.4, &title.to_uppercase());
    y += 20.0;
    for l in wrapped {
        doc.text(MARGIN, y, Font::Regular, 8.5, 0.15, &l);
        y += 11.0;
    }
    y + 8.0
}

/// "2026-12-04 10:22:31" or "2026-12-04" -> "4 Dec 2026".
pub fn nice_date(date: &str) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let y = date.get(..4);
    let m: Option<usize> = date.get(5..7).and_then(|m| m.parse().ok());
    let d: Option<u32> = date.get(8..10).and_then(|d| d.parse().ok());
    match (y, m, d) {
        (Some(y), Some(m @ 1..=12), Some(d)) => format!("{d} {} {y}", MONTHS[m - 1]),
        _ => date.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn indian_grouping_and_dates() {
        assert_eq!(inr(5), "0.05");
        assert_eq!(inr(99_900), "999.00");
        assert_eq!(inr(453_120), "4,531.20");
        assert_eq!(inr(12_345_678), "1,23,456.78");
        assert_eq!(inr(1_234_567_890), "1,23,45,678.90");
        assert_eq!(rs(110_880), "Rs 1,108.80");
        assert_eq!(nice_date("2026-12-04 10:22:31"), "4 Dec 2026");
        assert_eq!(nice_date("bad"), "bad");
    }
}
