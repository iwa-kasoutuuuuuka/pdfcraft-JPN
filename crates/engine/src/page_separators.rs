//! Organize pages ▸ Blank pages and separator sheets: find the blank pages of a scanned batch and
//! the QR separator sheets put between its documents, so they can be deleted or the batch split
//! there; and make the separator sheets to print.
//!
//! Finding only reads. Each page is drawn at [`DPI`] from the copy the document displays (comments
//! and stamps included, reading colours off) and judged:
//!
//! - a page with any text (a text layer, a recognised scan's invisible text included) is not blank;
//! - otherwise the drawing is cleaned as Enhance scanned file cleans a scan
//!   ([`crate::camera_clean::clean_samples`]): the paper's illumination is evened out, so a grey or
//!   yellowed sheet and faint show-through from the back (裏写り) turn white, while real strokes,
//!   pencil included, stay dark and colour ink (a red seal) stays colour;
//! - what is left darker than [`INK_LUMA`], or clearly coloured, is ink; a band of
//!   [`FindSettings::margin_mm`] along the edges (scanner borders, punch holes) is not looked at,
//!   and marks smaller than [`MIN_MARK_PX`] (dust, noise) don't count;
//! - the page is blank when its ink covers at most [`FindSettings::tolerance_ppm`] millionths of the
//!   area looked at. A page number alone (`- 3 -`) or a seal alone is well above the default.
//!
//! A page that is dark all over (a black sheet) is never blank, and a page that can't be drawn is
//! reported, never taken for blank. Nothing is deleted here: the caller shows the candidates and
//! the user decides.
//!
//! A separator sheet carries a QR code whose text starts with [`SEPARATOR_CODE`], optionally
//! followed by `:` and the name of the document that follows ([`separator_payload`]). QR codes are
//! read with `quircs` and drawn with `qrcodegen`.

use std::ops::Range;
use std::sync::Arc;

use pdfcraft_cos::{Dict, Object};
use pdfcraft_render::{PageRenderer, RenderRequest, RequestKind};

use crate::camera_clean::{CleanUp, clean_samples};
use crate::export::ExportSource;
use crate::{EditError, Session};

/// The resolution pages are judged at.
pub const DPI: f32 = 150.0;
/// The longest side of a page's drawing, in pixels: larger pages are judged at a lower resolution.
const MAX_SIDE_PX: f32 = 2400.0;
/// Ink: darker than this (0 black … 1 white) after the paper is evened out.
pub const INK_LUMA: f32 = 0.6;
/// Ink too: a colour at least this saturated (max − min channel, 0 … 1), unless nearly white.
const INK_CHROMA: f32 = 0.25;
const CHROMA_MAX_LUMA: f32 = 0.92;
/// A page whose median brightness (before cleaning) is below this is dark all over, never blank.
const DARK_PAGE: f32 = 0.35;
/// Marks of fewer connected ink pixels than this at [`DPI`] (about 0.3 mm², a speck of dust) don't
/// count. Scaled with the area at other resolutions.
pub const MIN_MARK_PX: usize = 6;
/// The default tolerance: 10 millionths of the area, about 1 mm² of ink on an A4 page, less than
/// a printed page number.
pub const DEFAULT_TOLERANCE_PPM: u32 = 10;
/// The largest tolerance accepted (0.1 % of the page).
pub const MAX_TOLERANCE_PPM: u32 = 1000;
/// The default band along the edges that is not looked at.
pub const DEFAULT_MARGIN_MM: f32 = 5.0;
/// The widest band accepted.
pub const MAX_MARGIN_MM: f32 = 30.0;
/// The longest side of a candidate's thumbnail, in pixels.
pub const THUMB_SIDE: u32 = 160;
/// At most this many pages are looked at in one run.
pub const MAX_PAGES: usize = 10_000;
/// What a separator sheet's QR code starts with.
pub const SEPARATOR_CODE: &str = "PDFCRAFT-SEPARATOR";
/// The longest name a separator sheet carries, in characters.
pub const MAX_NAME_CHARS: usize = 80;

/// How pages are judged.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FindSettings {
    /// A page is blank when its ink covers at most this many millionths of the area looked at
    /// (0 … [`MAX_TOLERANCE_PPM`]).
    pub tolerance_ppm: u32,
    /// The band along each edge that is not looked at, in millimetres (0 … [`MAX_MARGIN_MM`]).
    pub margin_mm: f32,
    /// Also read QR separator sheets.
    pub qr: bool,
    /// Keep a small picture of each blank page and separator sheet, for the user to confirm.
    pub thumbnails: bool,
}

impl Default for FindSettings {
    fn default() -> Self {
        FindSettings { tolerance_ppm: DEFAULT_TOLERANCE_PPM, margin_mm: DEFAULT_MARGIN_MM, qr: false, thumbnails: false }
    }
}

/// What a page was found to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    /// Nothing on it but paper (within the tolerance).
    Blank,
    /// It has text (a text layer or recognised text).
    Text,
    /// It has marks: writing, a picture, a stamp, a page number.
    Marks,
    /// It is dark all over.
    Dark,
    /// It could not be drawn (see [`PageFinding::error`]).
    Unreadable,
}

impl Verdict {
    pub fn name(self) -> &'static str {
        match self {
            Verdict::Blank => "blank",
            Verdict::Text => "text",
            Verdict::Marks => "marks",
            Verdict::Dark => "dark",
            Verdict::Unreadable => "unreadable",
        }
    }
}

/// A QR separator sheet that was read.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Separator {
    /// The name of the document that follows, when the sheet carries one.
    pub name: Option<String>,
}

/// A small picture of a page: `width` × `height` RGBA pixels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Thumb {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// What one page was found to be.
#[derive(Clone, Debug, PartialEq)]
pub struct PageFinding {
    /// The page (0-based).
    pub page: usize,
    pub verdict: Verdict,
    /// The ink found, in millionths of the area looked at (0 for a page with text, not measured).
    pub ink_ppm: u32,
    /// The separator sheet, when [`FindSettings::qr`] and the page is one.
    pub separator: Option<Separator>,
    /// A picture of the page, for blank pages and separator sheets when [`FindSettings::thumbnails`].
    pub thumb: Option<Thumb>,
    /// Why the page could not be drawn.
    pub error: Option<String>,
}

impl PageFinding {
    pub fn is_blank(&self) -> bool {
        self.verdict == Verdict::Blank
    }
}

/// The text a separator sheet's QR code carries: [`SEPARATOR_CODE`], then `:` and the name when
/// there is one (control characters left out, at most [`MAX_NAME_CHARS`] characters).
pub fn separator_payload(name: Option<&str>) -> String {
    match name.map(clean_name).filter(|n| !n.is_empty()) {
        Some(n) => format!("{SEPARATOR_CODE}:{n}"),
        None => SEPARATOR_CODE.to_string(),
    }
}

/// `name` without control characters, trimmed, at most [`MAX_NAME_CHARS`] characters.
fn clean_name(name: &str) -> String {
    name.chars().filter(|c| !c.is_control()).take(MAX_NAME_CHARS).collect::<String>().trim().to_string()
}

/// The separator a QR code's text names, if it is one of ours.
pub fn parse_payload(payload: &[u8]) -> Option<Separator> {
    let text = std::str::from_utf8(payload).ok()?.trim();
    let rest = text.strip_prefix(SEPARATOR_CODE)?;
    if rest.is_empty() {
        return Some(Separator { name: None });
    }
    let name = clean_name(rest.strip_prefix(':')?);
    Some(Separator { name: (!name.is_empty()).then_some(name) })
}

/// The page ranges (0-based, end-exclusive) of the documents between `separators` (0-based page
/// indices) in a document of `page_count` pages. The separators themselves are left out, and so
/// are empty runs (two separators in a row, one at either end).
pub fn parts_between(page_count: usize, separators: &[usize]) -> Vec<Range<usize>> {
    let mut cuts: Vec<usize> = separators.iter().copied().filter(|p| *p < page_count).collect();
    cuts.sort_unstable();
    cuts.dedup();
    let mut parts = Vec::new();
    let mut start = 0;
    for c in cuts.into_iter().chain(std::iter::once(page_count)) {
        if c > start {
            parts.push(start..c);
        }
        start = c.saturating_add(1);
    }
    parts
}

/// The name each part of [`parts_between`] takes from the separator sheet before it, if any.
pub fn part_names(parts: &[Range<usize>], findings: &[PageFinding]) -> Vec<Option<String>> {
    parts
        .iter()
        .map(|r| {
            let before = r.start.checked_sub(1)?;
            findings.iter().find(|f| f.page == before).and_then(|f| f.separator.as_ref()).and_then(|s| s.name.clone())
        })
        .collect()
}

/// Judge `pages` (0-based) of `src`. `progress(done, total)` is called before each page and after
/// the last; returning `false` stops the run with [`EditError::Cancelled`].
pub fn find_pages(
    src: ExportSource,
    pages: &[usize],
    settings: &FindSettings,
    mut progress: impl FnMut(usize, usize) -> bool,
) -> Result<Vec<PageFinding>, EditError> {
    if pages.len() > MAX_PAGES {
        return Err(EditError::Invalid(format!("at most {MAX_PAGES} pages can be looked at in one run")));
    }
    if let Some(p) = pages.iter().find(|p| **p >= src.pages) {
        return Err(EditError::Invalid(format!("page {} does not exist (the document has {})", p + 1, src.pages)));
    }
    // The page as it is, not as the reading colours show it, and never with an installed font.
    let config = pdfcraft_render::RenderConfig { reading_colors: Default::default(), transparent: false, system_fonts: false, ..src.config.clone() };
    let mut renderer = PageRenderer::new(src.bytes.clone(), config);
    let settings = FindSettings {
        tolerance_ppm: settings.tolerance_ppm.min(MAX_TOLERANCE_PPM),
        margin_mm: if settings.margin_mm.is_finite() { settings.margin_mm.clamp(0.0, MAX_MARGIN_MM) } else { DEFAULT_MARGIN_MM },
        ..*settings
    };
    let total = pages.len();
    let mut out = Vec::with_capacity(total);
    for (done, &page) in pages.iter().enumerate() {
        if !progress(done, total) {
            return Err(EditError::Cancelled);
        }
        let size = src.sizes.get(page).copied().unwrap_or((612.0, 792.0));
        let finding = crate::guard(|| judge(&mut renderer, page, size, &settings)).unwrap_or_else(|e| PageFinding {
            page,
            verdict: Verdict::Unreadable,
            ink_ppm: 0,
            separator: None,
            thumb: None,
            error: Some(format!("looking at the page stopped unexpectedly: {e}")),
        });
        out.push(finding);
    }
    if !progress(total, total) {
        return Err(EditError::Cancelled);
    }
    Ok(out)
}

/// One page's finding.
fn judge(renderer: &mut PageRenderer, page: usize, (w, h): (f32, f32), settings: &FindSettings) -> PageFinding {
    let mut finding = PageFinding { page, verdict: Verdict::Unreadable, ink_ppm: 0, separator: None, thumb: None, error: None };
    let text = renderer.render(RenderRequest { page, kind: RequestKind::Text, scale: 1.0, ..Default::default() });
    let has_text = text.text.as_ref().is_some_and(|t| t.plain_text().chars().any(|c| !c.is_whitespace()));
    // A page with text needs no drawing unless it may be a separator sheet (which has text).
    if has_text && !settings.qr {
        finding.verdict = Verdict::Text;
        return finding;
    }
    let wanted = (DPI / 72.0).min(MAX_SIDE_PX / w.max(h).max(1.0));
    let scale = pdfcraft_render::effective_scale(w, h, wanted);
    let r = renderer.render(RenderRequest { page, scale, ..Default::default() });
    if let Some(e) = r.error {
        finding.error = Some(e);
        return finding;
    }
    let (pw, ph) = (r.width as usize, r.height as usize);
    let Some(rgb) = rgb_of(&r.rgba, pw, ph) else {
        finding.error = Some("the page's drawing has an unexpected size".into());
        return finding;
    };
    if settings.qr {
        finding.separator = read_separator(&rgb, pw, ph);
    }
    if has_text {
        finding.verdict = Verdict::Text;
    } else {
        let px_per_mm = scale * 72.0 / 25.4;
        let margin = (settings.margin_mm * px_per_mm).round().max(0.0) as usize;
        let min_mark = ((MIN_MARK_PX as f32) * (scale / (DPI / 72.0)).powi(2)).round().max(2.0) as usize;
        let (verdict, ppm) = judge_pixels(&rgb, pw, ph, margin, min_mark, settings.tolerance_ppm);
        finding.verdict = verdict;
        finding.ink_ppm = ppm;
    }
    if settings.thumbnails && (finding.is_blank() || finding.separator.is_some()) {
        finding.thumb = thumbnail(&rgb, pw, ph, THUMB_SIDE);
    }
    finding
}

/// The RGB samples of a premultiplied RGBA drawing on white (a transparent pixel is paper).
fn rgb_of(rgba: &[u8], w: usize, h: usize) -> Option<Vec<u8>> {
    if w == 0 || h == 0 || w.checked_mul(h)?.checked_mul(4)? != rgba.len() {
        return None;
    }
    let mut out = Vec::with_capacity(w * h * 3);
    for &[r, g, b, a] in rgba.as_chunks::<4>().0 {
        // Premultiplied over white: c + (255 − a).
        let paper = 255 - a;
        out.extend_from_slice(&[r.saturating_add(paper), g.saturating_add(paper), b.saturating_add(paper)]);
    }
    Some(out)
}

fn luma(p: &[u8]) -> f32 {
    match p {
        [r, g, b, ..] => (0.299 * f32::from(*r) + 0.587 * f32::from(*g) + 0.114 * f32::from(*b)) / 255.0,
        _ => 1.0,
    }
}

/// Whether a cleaned pixel is ink.
fn is_ink(p: &[u8]) -> bool {
    let l = luma(p);
    if l < INK_LUMA {
        return true;
    }
    let (max, min) = p.iter().fold((0u8, 255u8), |(hi, lo), v| (hi.max(*v), lo.min(*v)));
    let chroma = f32::from(max.saturating_sub(min)) / 255.0;
    chroma >= INK_CHROMA && l < CHROMA_MAX_LUMA
}

/// The verdict on a drawing of `w` × `h` RGB pixels (no text on the page) and its ink in
/// millionths of the area looked at: everything but a band of `margin` pixels along the edges, with
/// marks of fewer than `min_mark` connected pixels left out.
pub fn judge_pixels(rgb: &[u8], w: usize, h: usize, margin: usize, min_mark: usize, tolerance_ppm: u32) -> (Verdict, u32) {
    let Some(n) = w.checked_mul(h) else { return (Verdict::Unreadable, 0) };
    if n == 0 || n.checked_mul(3) != Some(rgb.len()) {
        return (Verdict::Unreadable, 0);
    }
    // The band is at most a third of each side, so something is always looked at.
    let mx = margin.min(w / 3);
    let my = margin.min(h / 3);
    let (x0, x1, y0, y1) = (mx, w - mx, my, h - my);
    if median_luma(rgb, w, (x0, x1, y0, y1)) < DARK_PAGE {
        return (Verdict::Dark, 1_000_000);
    }
    let how = CleanUp { level: 50, edge_shadows: true, despeckle: false };
    let Some(clean) = clean_samples(rgb, 3, w as u32, h as u32, how) else { return (Verdict::Unreadable, 0) };
    let (cw, ch) = (x1 - x0, y1 - y0);
    let mut mask = vec![false; cw * ch];
    for y in y0..y1 {
        for x in x0..x1 {
            let i = (y * w + x) * 3;
            if let (Some(p), Some(m)) = (clean.get(i..i + 3), mask.get_mut((y - y0) * cw + (x - x0))) {
                *m = is_ink(p);
            }
        }
    }
    let ink = ink_in_marks(&mut mask, cw, ch, min_mark.max(1));
    let area = (cw * ch).max(1) as f64;
    let ppm = ((ink as f64) * 1_000_000.0 / area).round().min(1_000_000.0) as u32;
    if ppm <= tolerance_ppm { (Verdict::Blank, ppm) } else { (Verdict::Marks, ppm) }
}

/// The median brightness of the region `(x0, x1, y0, y1)` (end-exclusive), sampled on a grid.
fn median_luma(rgb: &[u8], w: usize, (x0, x1, y0, y1): (usize, usize, usize, usize)) -> f32 {
    let mut hist = [0u32; 256];
    let mut count = 0u32;
    for y in (y0..y1).step_by(4) {
        for x in (x0..x1).step_by(4) {
            let i = (y * w + x) * 3;
            if let Some(p) = rgb.get(i..i + 3) {
                let v = (luma(p) * 255.0).round().clamp(0.0, 255.0) as usize;
                if let Some(slot) = hist.get_mut(v) {
                    *slot += 1;
                    count += 1;
                }
            }
        }
    }
    let mut seen = 0u32;
    for (v, c) in hist.iter().enumerate() {
        seen += c;
        if seen * 2 >= count && count > 0 {
            return v as f32 / 255.0;
        }
    }
    1.0
}

/// The ink pixels of `mask` (`w` × `h`) that belong to marks of at least `min_mark` pixels
/// (8-connected). The mask is cleared as it is read.
fn ink_in_marks(mask: &mut [bool], w: usize, h: usize, min_mark: usize) -> usize {
    let mut total = 0usize;
    let mut stack: Vec<usize> = Vec::new();
    for start in 0..mask.len() {
        if !mask.get(start).copied().unwrap_or(false) {
            continue;
        }
        if let Some(m) = mask.get_mut(start) {
            *m = false;
        }
        stack.push(start);
        let mut size = 0usize;
        while let Some(i) = stack.pop() {
            size += 1;
            let (x, y) = (i % w, i / w);
            for dy in [-1isize, 0, 1] {
                for dx in [-1isize, 0, 1] {
                    let (Some(nx), Some(ny)) = (x.checked_add_signed(dx), y.checked_add_signed(dy)) else { continue };
                    if nx >= w || ny >= h {
                        continue;
                    }
                    let j = ny * w + nx;
                    if let Some(m) = mask.get_mut(j)
                        && *m
                    {
                        *m = false;
                        stack.push(j);
                    }
                }
            }
        }
        if size >= min_mark {
            total = total.saturating_add(size);
        }
    }
    total
}

/// The first separator sheet code on a drawing of `w` × `h` RGB pixels.
fn read_separator(rgb: &[u8], w: usize, h: usize) -> Option<Separator> {
    let grey: Vec<u8> = rgb.as_chunks::<3>().0.iter().map(|p| (luma(p) * 255.0).round().clamp(0.0, 255.0) as u8).collect();
    if grey.len() != w.checked_mul(h)? {
        return None;
    }
    let mut decoder = quircs::Quirc::default();
    decoder.identify(w, h, &grey).flatten().find_map(|code| code.decode().ok().and_then(|d| parse_payload(&d.payload)))
}

/// A picture of the drawing that fits in `side` × `side` pixels (each pixel the average of the
/// pixels it covers).
fn thumbnail(rgb: &[u8], w: usize, h: usize, side: u32) -> Option<Thumb> {
    if w == 0 || h == 0 || rgb.len() != w.checked_mul(h)?.checked_mul(3)? {
        return None;
    }
    let k = (side as f32 / w.max(h) as f32).min(1.0);
    let tw = ((w as f32 * k).round() as usize).max(1);
    let th = ((h as f32 * k).round() as usize).max(1);
    let mut rgba = Vec::with_capacity(tw * th * 4);
    for ty in 0..th {
        let (ya, yb) = (ty * h / th, ((ty + 1) * h / th).max(ty * h / th + 1).min(h));
        for tx in 0..tw {
            let (xa, xb) = (tx * w / tw, ((tx + 1) * w / tw).max(tx * w / tw + 1).min(w));
            let mut sum = [0u64; 3];
            let mut count = 0u64;
            for y in ya..yb {
                for x in xa..xb {
                    if let Some(p) = rgb.get((y * w + x) * 3..(y * w + x) * 3 + 3) {
                        for (s, v) in sum.iter_mut().zip(p) {
                            *s += u64::from(*v);
                        }
                        count += 1;
                    }
                }
            }
            let count = count.max(1);
            rgba.extend(sum.iter().map(|s| (s / count) as u8));
            rgba.push(255);
        }
    }
    Some(Thumb { width: tw as u32, height: th as u32, rgba })
}

// ── separator sheets ────────────────────────────────────────────────────────────────────────

/// A4 portrait, in points.
pub const A4: (f64, f64) = (595.276, 841.89);
/// The side of a separator sheet's QR code, in points (about 70 mm), quiet zone not included.
const CODE_SIDE: f64 = 200.0;
/// At most this many sheets in one file.
pub const MAX_SHEETS: usize = 100;

/// `text` as a PDF string in WinAnsiEncoding, or `None` when Helvetica can't draw it.
fn helvetica_string(text: &str) -> Option<Vec<u8>> {
    if pdfcraft_fonts::first_undrawable(text).is_some() {
        return None;
    }
    Some(pdfcraft_fonts::literal(&pdfcraft_fonts::win_ansi(text)))
}

/// The content stream of one separator sheet on a page of `(w, h)` points.
fn sheet_content(name: Option<&str>, (w, h): (f64, f64)) -> Result<Vec<u8>, EditError> {
    let payload = separator_payload(name);
    let code = qrcodegen::QrCode::encode_text(&payload, qrcodegen::QrCodeEcc::Medium)
        .map_err(|_| EditError::Invalid("the name is too long for a separator sheet's code".into()))?;
    let modules = code.size().max(1);
    let cell = CODE_SIDE / f64::from(modules);
    let (left, top) = ((w - CODE_SIDE) / 2.0, h / 2.0 + CODE_SIDE / 2.0);
    let mut c: Vec<u8> = Vec::new();
    // The code: each run of dark modules in a row is one rectangle.
    c.extend_from_slice(b"q 0 g\n");
    for y in 0..modules {
        let mut x = 0;
        while x < modules {
            if !code.get_module(x, y) {
                x += 1;
                continue;
            }
            let start = x;
            while x < modules && code.get_module(x, y) {
                x += 1;
            }
            let (rx, ry) = (left + f64::from(start) * cell, top - f64::from(y + 1) * cell);
            c.extend_from_slice(format!("{rx:.3} {ry:.3} {:.3} {cell:.3} re\n", f64::from(x - start) * cell).as_bytes());
        }
    }
    c.extend_from_slice(b"f Q\n");
    // A dashed cut line across the top and the labels.
    c.extend_from_slice(format!("q 0.5 G 0.75 w [6 4] 0 d 36 {:.3} m {:.3} {:.3} l S Q\n", h - 150.0, w - 36.0, h - 150.0).as_bytes());
    let mut text = |size: f64, y: f64, font: &str, s: &[u8]| {
        c.extend_from_slice(format!("BT /{font} {size} Tf 56 {y:.3} Td ").as_bytes());
        c.extend_from_slice(s);
        c.extend_from_slice(b" Tj ET\n");
    };
    let title = helvetica_string("SEPARATOR SHEET").unwrap_or_default();
    text(30.0, h - 110.0, "F2", &title);
    let line = helvetica_string("PdfCraft splits a scanned batch at this page and leaves the page out.").unwrap_or_default();
    text(11.0, h - 132.0, "F1", &line);
    let below = h / 2.0 - CODE_SIDE / 2.0 - 40.0;
    match name.map(clean_name).filter(|n| !n.is_empty()) {
        Some(n) => {
            let shown = helvetica_string(&format!("Next document: {n}"))
                .or_else(|| helvetica_string("Next document: (its name is in the code)"))
                .unwrap_or_default();
            text(16.0, below, "F2", &shown);
        }
        None => text(16.0, below, "F2", &helvetica_string("Next document").unwrap_or_default()),
    }
    let hint = helvetica_string("Print on plain paper. Put one sheet in front of each document before scanning.").unwrap_or_default();
    text(10.0, below - 22.0, "F1", &hint);
    Ok(c)
}

fn helvetica(base: &str) -> Object {
    let mut font = Dict::new();
    font.set(b"Type".to_vec(), Object::name("Font"));
    font.set(b"Subtype".to_vec(), Object::name("Type1"));
    font.set(b"BaseFont".to_vec(), Object::name(base));
    font.set(b"Encoding".to_vec(), Object::name("WinAnsiEncoding"));
    Object::Dict(font)
}

/// A document of separator sheets: one page for each name in `names` (`None` for a sheet without
/// a name), on pages of `size` points (A4 when `None`).
pub fn separator_sheets(names: &[Option<String>], size: Option<(f64, f64)>) -> Result<pdfcraft_cos::Document, EditError> {
    if names.is_empty() || names.len() > MAX_SHEETS {
        return Err(EditError::Invalid(format!("a separator sheet file has 1 to {MAX_SHEETS} sheets")));
    }
    let (w, h) = size.unwrap_or(A4);
    if !(w.is_finite() && h.is_finite() && (CODE_SIDE + 72.0..=14_400.0).contains(&w) && (CODE_SIDE + 300.0..=14_400.0).contains(&h)) {
        return Err(EditError::Invalid("the page is too small for a separator sheet (at least A6)".into()));
    }
    let mut fonts = Dict::new();
    fonts.set(b"F1".to_vec(), helvetica("Helvetica"));
    fonts.set(b"F2".to_vec(), helvetica("Helvetica-Bold"));
    let mut resources = Dict::new();
    resources.set(b"Font".to_vec(), Object::Dict(fonts));
    let pages = names.iter().map(|n| Ok((w, h, resources.clone(), sheet_content(n.as_deref(), (w, h))?))).collect::<Result<Vec<_>, EditError>>()?;
    Ok(pdfcraft_create::from_contents(&pages)?)
}

impl Session {
    /// The bytes of a separator sheet file ([`separator_sheets`]), checked like any new file.
    pub fn separator_sheet_bytes(&self, names: &[Option<String>], size: Option<(f64, f64)>) -> Result<Arc<Vec<u8>>, EditError> {
        let doc = separator_sheets(names, size)?;
        self.write_new(&doc)
    }
}

#[cfg(test)]
mod tests;
