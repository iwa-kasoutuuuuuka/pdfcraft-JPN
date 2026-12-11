//! Ruby (ふりがな) in a page's text layer, so read aloud says 東京 once and not 東京とうきょう.
//!
//! A PDF has no ruby of its own: the reading is small kana drawn beside the kanji it reads. Ruby
//! PdfCraft draws is already out of the text (it sits in a `/Span` whose `/ActualText` is empty).
//! Anything else is found from where it sits: a glyph is ruby when
//!
//! - it is kana (hiragana, katakana, the prolonged sound mark),
//! - its em box is at most [`MAX_RATIO`] the size of a kanji's that runs the same way,
//! - and it sits right beside that kanji across the line (above or below horizontal text, right
//!   or left of a column of 縦書き), not more than about a kanji's length along the line from it.
//!
//! Small kana in the line itself (ゃ, っ) have a full-size em box and are never ruby. Kana set
//! small on its own (a note under a heading) is ruby only when it hugs a kanji, which is what
//! ruby is.

use pdfcraft_render::{PageText, TextGlyph};

/// The largest ruby em box, as a share of its base's.
const MAX_RATIO: f32 = 0.7;
/// The most pairs of glyphs one page is compared over; past it the rest of the page keeps its
/// small kana (read twice rather than a page that takes minutes).
const MAX_COMPARISONS: usize = 4_000_000;

/// Whether `c` can be ruby: kana and the marks written in readings.
fn kana(c: char) -> bool {
    matches!(c, '\u{3041}'..='\u{309F}' | '\u{30A0}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}')
}

/// Whether `c` is a kanji (or a kanji-like mark such as 々 and 〆) that ruby is written for.
fn kanji(c: char) -> bool {
    matches!(
        c,
        '\u{3005}'..='\u{3007}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{20000}'..='\u{3FFFF}'
    )
}

/// A glyph's geometry for the comparison: centre, unit writing direction, its length along the
/// line and its em size across it.
#[derive(Clone, Copy)]
struct Shape {
    centre: [f32; 2],
    along: [f32; 2],
    length: f32,
    size: f32,
}

fn shape(g: &TextGlyph) -> Option<Shape> {
    let q = &g.quad;
    let centre = [(q[0][0] + q[1][0] + q[2][0] + q[3][0]) / 4.0, (q[0][1] + q[1][1] + q[2][1] + q[3][1]) / 4.0];
    let length = (q[1][0] - q[0][0]).hypot(q[1][1] - q[0][1]);
    let size = (q[2][0] - q[1][0]).hypot(q[2][1] - q[1][1]);
    let norm = g.direction[0].hypot(g.direction[1]);
    let ok = centre.iter().all(|v| v.is_finite()) && length.is_finite() && size.is_finite() && size > 0.0 && norm.is_finite() && norm > 0.0;
    ok.then(|| Shape { centre, along: [g.direction[0] / norm, g.direction[1] / norm], length, size })
}

/// Whether `ruby` sits as ruby of `base`.
fn beside(ruby: &Shape, base: &Shape) -> bool {
    // The same writing direction.
    if ruby.along[0] * base.along[0] + ruby.along[1] * base.along[1] < 0.9 {
        return false;
    }
    if ruby.size > MAX_RATIO * base.size {
        return false;
    }
    let d = [ruby.centre[0] - base.centre[0], ruby.centre[1] - base.centre[1]];
    let along = (d[0] * base.along[0] + d[1] * base.along[1]).abs();
    let across = (d[1] * base.along[0] - d[0] * base.along[1]).abs();
    // Touching the base's em box across the line, with at most half a base of air between.
    let touching = 0.5 * base.size + 0.5 * ruby.size;
    let near = across >= 0.8 * touching && across <= touching + 0.5 * base.size;
    // Over the base, or overhanging it by up to one more base (ruby wider than its kanji).
    near && along <= 0.5 * base.length + base.size
}

/// For each glyph of `text`: whether it is ruby of a kanji beside it.
pub fn ruby_glyphs(text: &PageText) -> Vec<bool> {
    let mut out = vec![false; text.glyphs.len()];
    let shapes: Vec<Option<Shape>> = text.glyphs.iter().map(shape).collect();
    let all_kana = |g: &TextGlyph| !g.text.is_empty() && g.text.chars().all(kana);
    let candidates: Vec<usize> = text.glyphs.iter().enumerate().filter(|(_, g)| all_kana(g)).map(|(i, _)| i).collect();
    if candidates.is_empty() {
        return out;
    }
    // The kanji, by centre x, so each candidate looks only at those near it.
    let mut bases: Vec<(f32, Shape)> = text
        .glyphs
        .iter()
        .zip(&shapes)
        .filter(|(g, _)| g.text.chars().next().is_some_and(kanji))
        .filter_map(|(_, s)| s.map(|s| (s.centre[0], s)))
        .collect();
    if bases.is_empty() {
        return out;
    }
    bases.sort_by(|a, b| a.0.total_cmp(&b.0));
    // How far apart a ruby and its base can be in x, at most: a base's length plus its size
    // twice over, for the largest base on the page.
    let reach = bases.iter().map(|(_, s)| 1.5 * s.length + 2.0 * s.size).fold(0.0f32, f32::max);
    let mut budget = MAX_COMPARISONS;
    for i in candidates {
        let Some(Some(ruby)) = shapes.get(i) else { continue };
        let from = bases.partition_point(|(x, _)| *x < ruby.centre[0] - reach);
        let mut found = false;
        for (x, base) in bases.iter().skip(from) {
            if *x > ruby.centre[0] + reach {
                break;
            }
            if budget == 0 {
                return out;
            }
            budget -= 1;
            if beside(ruby, base) {
                found = true;
                break;
            }
        }
        if let Some(slot) = out.get_mut(i) {
            *slot = found;
        }
    }
    out
}

/// `text` without the glyphs `drop` marks, keeping the rest's lines and word gaps.
pub fn without(text: &PageText, drop: &[bool]) -> PageText {
    let mut out = PageText { truncated: text.truncated, ..PageText::default() };
    for (i, g) in text.glyphs.iter().enumerate() {
        if drop.get(i).copied().unwrap_or(false) {
            continue;
        }
        out.glyphs.push(g.clone());
        out.line_of.push(text.line_of.get(i).copied().unwrap_or(0));
        out.space_before.push(text.space_before.get(i).copied().unwrap_or(false));
    }
    out
}
