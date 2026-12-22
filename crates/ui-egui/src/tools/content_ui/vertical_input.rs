//! pdfcraft-JPN: typing vertical text in place (縦書きのまま入力).
//!
//! A vertical draft uses the same `TextEditor` as any other: its host answers for the geometry
//! from the columns the page will draw ([`VerticalEditLayout`]), with a column as the editor's
//! "line". The text is painted here, column by column. The editor moves by characters with Left
//! and Right and by lines with Up and Down, so before it takes the pass's input the arrows are
//! turned into the ones that mean the same in columns: Up and Down along the column, Left to the
//! next column (columns run right to left), Right to the previous one. Home and End are the ends
//! of a "line", which is the column.
//!
//! Ruby markup stays as typed while editing (the reading is text the caret can enter); the page
//! draws it as ruby once the text is committed.

use std::f32::consts::FRAC_PI_2;
use std::ops::Range;
use std::sync::Arc;

use egui::{Color32, FontId, Pos2, Rect, pos2, vec2};
use pdfcraft_engine::{AddedText, VerticalEditLayout, VerticalGlyph, VerticalGlyphKind};

/// The last vertical layout worked out, and the text it is for: laying out shapes the Japanese, too
/// slow to repeat every frame for long text.
pub(crate) type VerticalMemo = std::cell::RefCell<Option<(AddedText, Arc<VerticalEditLayout>)>>;

/// `t` laid out vertically, from `memo` when `t` hasn't changed.
pub(super) fn layout(memo: &VerticalMemo, t: &AddedText) -> Arc<VerticalEditLayout> {
    if let Some((key, l)) = memo.borrow().as_ref()
        && key == t
    {
        return Arc::clone(l);
    }
    let l = Arc::new(VerticalEditLayout::new(t));
    *memo.borrow_mut() = Some((t.clone(), Arc::clone(&l)));
    l
}

/// Where a vertical draft is on screen: the top right corner of its box, and screen points per
/// page point.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct Placed {
    pub right_top: Pos2,
    pub scale: f64,
}

impl Placed {
    /// A rectangle of the box's frame ([`VerticalEditLayout`]: `x` left of the right edge, `y`
    /// down from the top) on screen.
    pub(super) fn rect(&self, left: f64, top: f64, right: f64, bottom: f64) -> Rect {
        let at = |x: f64, y: f64| self.right_top + vec2(-(x * self.scale) as f32, (y * self.scale) as f32);
        Rect::from_two_pos(at(left, top), at(right, bottom))
    }

    /// The part of column `c` from `top` to `bottom`, on screen.
    pub(super) fn cell(&self, l: &VerticalEditLayout, c: usize, top: f64, bottom: f64) -> Rect {
        let (left, right) = l.column_span(c);
        self.rect(left, top, right, bottom)
    }

    /// The box the columns take, on screen.
    pub(super) fn frame(&self, l: &VerticalEditLayout) -> Rect {
        self.rect(l.width(), 0.0, 0.0, l.column_length)
    }

    /// A screen point in the box's frame.
    pub(super) fn to_box(self, p: Pos2) -> (f64, f64) {
        let k = if self.scale > 0.0 { self.scale } else { 1.0 };
        (f64::from(self.right_top.x - p.x) / k, f64::from(p.y - self.right_top.y) / k)
    }
}

/// The key the editor is to see for `key` in vertical text.
fn turned_key(key: egui::Key) -> egui::Key {
    use egui::Key;
    match key {
        Key::ArrowUp => Key::ArrowLeft,
        Key::ArrowDown => Key::ArrowRight,
        // Columns run right to left: Left goes on to the next one, which is the next "line".
        Key::ArrowLeft => Key::ArrowDown,
        Key::ArrowRight => Key::ArrowUp,
        other => other,
    }
}

/// Before the editor takes this pass's input: follow the IME composition, and turn the arrows.
pub(super) fn before_input(ctx: &egui::Context, editor: egui::Id) {
    if !ctx.memory(|m| m.has_focus(editor)) {
        return;
    }
    let id = editor.with("vertical-composing");
    let mut composing = ctx.data(|d| d.get_temp::<bool>(id)).unwrap_or(false);
    ctx.input_mut(|i| {
        for e in &mut i.events {
            match e {
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) => composing = !text.is_empty(),
                egui::Event::Ime(egui::ImeEvent::Commit(_)) => composing = false,
                // While composing, the keys are the IME's. With a modifier they keep egui's meaning.
                egui::Event::Key { key, modifiers, .. } if !composing && !modifiers.command && !modifiers.alt => *key = turned_key(*key),
                _ => {}
            }
        }
    });
    ctx.data_mut(|d| d.insert_temp(id, composing));
}

/// The characters of column `c` of `text` as laid out by `l`, without the line break ending it.
pub(super) fn column_chars(l: &VerticalEditLayout, text: &str, c: usize) -> Range<usize> {
    let mut breaks = text.chars().map(|ch| ch == '\n');
    let mut out: Option<Range<usize>> = None;
    for i in 0..l.chars() {
        let line_break = breaks.next().unwrap_or(false);
        if l.caret(i).0 == c {
            let r = out.get_or_insert(i..i);
            if !line_break {
                r.end = i + 1;
            }
        }
    }
    // An empty column, after a final line break: the caret after the last character stands there.
    out.unwrap_or_else(|| if l.caret(l.chars()).0 == c { l.chars()..l.chars() } else { 0..0 })
}

/// The open vertical box as the page body paints it.
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Painted {
    pub layout: Arc<VerticalEditLayout>,
    pub placed: Placed,
    pub font: FontId,
    pub color: Color32,
}

impl Painted {
    /// The text in its columns, or the hint while there is none.
    pub(super) fn paint(&self, painter: &egui::Painter) {
        let l = &self.layout;
        for g in &l.glyphs {
            paint_glyph(painter, &self.placed, l, g, &self.font, self.color);
        }
        if l.chars() == 0 {
            let hint = VerticalGlyph {
                chars: 0..0,
                text: tl!("Type text").to_string(),
                kind: VerticalGlyphKind::Sideways,
                column: 0,
                top: 0.0,
                length: 0.0,
            };
            paint_glyph(painter, &self.placed, l, &hint, &self.font, Color32::from_gray(0x99));
        }
    }
}

/// How a character is turned for vertical writing when the interface font has no vertical form.
enum Form {
    Upright,
    /// Turned 90° clockwise: brackets, the long vowel mark, dashes.
    Turned,
    /// Moved toward the top right by this many em: 、。 and the small kana.
    Raised(f32),
}

fn form(c: char) -> Form {
    match c {
        'ー' | '－' | '—' | '―' | '‐' | '〜' | '～' | '…' | '‥' | '（' | '）' | '「' | '」' | '『' | '』' | '【' | '】' | '〈' | '〉' | '《'
        | '》' | '〔' | '〕' | '［' | '］' | '｛' | '｝' | '＜' | '＞' | '＝' | '｜' | '：' | '；' | '(' | ')' | '[' | ']' => {
            Form::Turned
        }
        '、' | '。' | '，' | '．' => Form::Raised(0.6),
        'ぁ' | 'ぃ' | 'ぅ' | 'ぇ' | 'ぉ' | 'っ' | 'ゃ' | 'ゅ' | 'ょ' | 'ゎ' | 'ァ' | 'ィ' | 'ゥ' | 'ェ' | 'ォ' | 'ッ' | 'ャ' | 'ュ' | 'ョ' | 'ヮ'
        | 'ヵ' | 'ヶ' => Form::Raised(0.12),
        _ => Form::Upright,
    }
}

/// Draw one glyph of the layout.
fn paint_glyph(painter: &egui::Painter, placed: &Placed, l: &VerticalEditLayout, g: &VerticalGlyph, font: &FontId, color: Color32) {
    let cell = placed.cell(l, g.column, g.top, g.top + g.length);
    let em = font.size;
    match g.kind {
        VerticalGlyphKind::Upright => {
            let count = g.text.chars().count().max(1) as f32;
            let each = cell.height() / count;
            for (k, ch) in g.text.chars().enumerate() {
                let centre = pos2(cell.center().x, cell.top() + each * (k as f32 + 0.5));
                let galley = painter.layout_no_wrap(ch.to_string(), font.clone(), color);
                let size = galley.size();
                match form(ch) {
                    Form::Turned => {
                        painter.add(
                            egui::epaint::TextShape::new(pos2(centre.x + size.y / 2.0, centre.y - size.x / 2.0), galley, color).with_angle(FRAC_PI_2),
                        );
                    }
                    Form::Raised(by) => painter.galley(centre - size / 2.0 + vec2(by * em, -0.7 * by * em), galley, color),
                    Form::Upright => painter.galley(centre - size / 2.0, galley, color),
                }
            }
        }
        VerticalGlyphKind::Sideways => {
            // Turned 90° clockwise about its top left: the text reads down from the cell's top,
            // its middle on the column's centre line.
            let mut galley = painter.layout_no_wrap(g.text.clone(), font.clone(), color);
            // The interface font's Latin is wider than the PDF's standard font the layout measures
            // with: fitted to its cell, so it doesn't run into the next character.
            let (w, length) = (galley.size().x, cell.height());
            if w > 0.0 && length > 1.0 && (w - length).abs() > 0.5 {
                let size = (font.size * (length / w).clamp(0.5, 1.5)).max(1.0);
                galley = painter.layout_no_wrap(g.text.clone(), FontId::new(size, font.family.clone()), color);
            }
            let h = galley.size().y;
            painter.add(egui::epaint::TextShape::new(pos2(cell.center().x + h / 2.0, cell.top()), galley, color).with_angle(FRAC_PI_2));
        }
        VerticalGlyphKind::Combined => {
            let mut galley = painter.layout_no_wrap(g.text.clone(), font.clone(), color);
            let w = galley.size().x;
            if w > em && w > 0.0 {
                galley = painter.layout_no_wrap(g.text.clone(), FontId::new((font.size * em / w).max(1.0), font.family.clone()), color);
            }
            painter.galley(cell.center() - galley.size() / 2.0, galley, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_arrows_follow_the_columns() {
        use egui::Key;
        assert_eq!(turned_key(Key::ArrowUp), Key::ArrowLeft);
        assert_eq!(turned_key(Key::ArrowDown), Key::ArrowRight);
        assert_eq!(turned_key(Key::ArrowLeft), Key::ArrowDown);
        assert_eq!(turned_key(Key::ArrowRight), Key::ArrowUp);
        assert_eq!(turned_key(Key::Home), Key::Home);
    }

    #[test]
    fn a_column_is_a_line_without_its_break() {
        let text = "あいう\nかきく\n";
        let t = AddedText { text: text.into(), vertical: true, size: 10.0, rect: [0.0, 0.0, 100.0, 60.0], ..AddedText::default() };
        let l = VerticalEditLayout::new(&t);
        assert_eq!(column_chars(&l, text, 0), 0..3);
        assert_eq!(column_chars(&l, text, 1), 4..7);
        assert_eq!(column_chars(&l, text, 2), 8..8);
        assert_eq!(column_chars(&l, text, 9), 0..0);
    }
}
