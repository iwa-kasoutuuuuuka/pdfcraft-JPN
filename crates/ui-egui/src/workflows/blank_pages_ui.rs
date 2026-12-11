//! Organize pages ▸ Blank pages and separator sheets: the dialog that finds the blank pages or the
//! QR separator sheets of a scanned batch on a worker thread, shows each candidate as a thumbnail
//! with a check box, and only then deletes the checked pages (one undoable step) or splits the
//! document at them (the separators are left out of the files). Nothing is deleted without the
//! user checking it. It also makes separator sheets to print.
//!
//! The judging, the QR codes and the sheets are `pdfcraft_engine::page_separators`.

use std::sync::{Arc, Mutex};

use egui::{Align, Layout};
use pdfcraft_engine::page_separators::{self, FindSettings, PageFinding};
use pdfcraft_engine::{DocId, Edit, EditError};

use crate::marks_ui::PageRange;
use crate::theme::{self, Tokens};
use crate::{PdfCraftApp, widgets};

/// What the dialog looks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FindMode {
    /// Blank pages, to delete or to split at.
    Blank,
    /// QR separator sheets, to split at.
    Qr,
}

/// What the worker shares with the dialog.
#[derive(Default)]
pub struct FindProgress {
    pub done: usize,
    pub total: usize,
    pub cancel: bool,
    pub result: Option<Result<Vec<PageFinding>, EditError>>,
}

/// A finished search: the candidates, which are checked, and their pictures once uploaded.
pub struct Found {
    pub doc: DocId,
    pub mode: FindMode,
    /// The displayed bytes it was found in: a result is for that state only.
    bytes: Arc<Vec<u8>>,
    /// The pages looked at.
    pub looked_at: usize,
    /// Blank pages or separator sheets, in page order.
    pub candidates: Vec<PageFinding>,
    pub checked: Vec<bool>,
    /// Pages that could not be drawn (1-based), never candidates.
    pub unreadable: Vec<usize>,
    textures: Vec<Option<egui::TextureHandle>>,
}

/// A running search: the document, the displayed bytes it reads, what it looks for, its progress.
pub type FindRun = (DocId, Arc<Vec<u8>>, FindMode, Arc<Mutex<FindProgress>>);

/// The dialog's choices, the run and its result.
pub struct BlankPagesState {
    pub mode: FindMode,
    pub range: PageRange,
    pub tolerance_ppm: u32,
    pub margin_mm: f32,
    /// The name printed on (and coded in) the next separator sheet.
    pub sheet_name: String,
    pub run: Option<FindRun>,
    pub found: Option<Found>,
    pub error: Option<String>,
}

impl Default for BlankPagesState {
    fn default() -> Self {
        Self {
            mode: FindMode::Blank,
            range: PageRange::default(),
            tolerance_ppm: page_separators::DEFAULT_TOLERANCE_PPM,
            margin_mm: page_separators::DEFAULT_MARGIN_MM,
            sheet_name: String::new(),
            run: None,
            found: None,
            error: None,
        }
    }
}

impl Found {
    fn new(doc: DocId, mode: FindMode, bytes: Arc<Vec<u8>>, findings: Vec<PageFinding>) -> Found {
        let looked_at = findings.len();
        let unreadable = findings.iter().filter(|f| f.error.is_some()).map(|f| f.page + 1).collect();
        let candidates: Vec<PageFinding> = findings
            .into_iter()
            .filter(|f| match mode {
                FindMode::Blank => f.is_blank(),
                FindMode::Qr => f.separator.is_some(),
            })
            .collect();
        // Blank pages start checked so a batch is one click away, but nothing happens until the
        // user presses a button under the pictures.
        let checked = vec![true; candidates.len()];
        let textures = vec![None; candidates.len()];
        Found { doc, mode, bytes, looked_at, candidates, checked, unreadable, textures }
    }

    /// The checked pages (0-based).
    pub fn checked_pages(&self) -> Vec<usize> {
        self.candidates.iter().zip(&self.checked).filter(|(_, c)| **c).map(|(f, _)| f.page).collect()
    }
}

/// The file names of the parts of a split at separators: named after the sheet before them, or
/// after their pages; equal names get (2), (3), …
pub(crate) fn part_file_names(stem: &str, parts: &[std::ops::Range<usize>], names: &[Option<String>]) -> Vec<String> {
    let safe = |t: &str| t.chars().map(|c| if c.is_alphanumeric() || " -_.,()".contains(c) { c } else { '_' }).collect::<String>();
    let mut used = std::collections::HashSet::new();
    parts
        .iter()
        .enumerate()
        .map(|(i, r)| {
            let (a, b) = (r.start + 1, r.end);
            let name = match names.get(i).and_then(Option::as_deref).map(|n| safe(n.trim())).filter(|n| !n.trim().is_empty()) {
                Some(n) => format!("{stem} - {n}.pdf"),
                None if a == b => format!("{stem} (page {a}).pdf"),
                None => format!("{stem} (pages {a}-{b}).pdf"),
            };
            let mut unique = name.clone();
            let mut n = 1;
            while !used.insert(unique.to_lowercase()) {
                n += 1;
                unique = format!("{} ({n}).pdf", name.trim_end_matches(".pdf"));
            }
            unique
        })
        .collect()
}

/// Dialog body; returns true to close.
pub(crate) fn body(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    ui.label(egui::RichText::new(tl!("Blank Pages and Separator Sheets")).font(theme::semibold(18.0)));
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(tl!(
            "Finds the blank pages or the separator sheets of a scanned batch. Check the pages in the pictures, then delete them or split the document there."
        ))
        .small()
        .color(t.text_faint),
    );
    ui.add_space(8.0);
    let active = app.active_ids();
    let current = active.and_then(|(_, id)| app.session.get(id)).map(|d| (d.id, d.info.pages.len(), d.export_source().bytes));
    if let Some(close) = running(ui, app, t) {
        return close;
    }
    let mut close = false;
    if let Some((_, count, _)) = current {
        let s = &mut app.blank_pages;
        ui.horizontal(|ui| {
            ui.label(tl!("Look for"));
            widgets::radio_value(ui, &mut s.mode, FindMode::Blank, tl!("Blank pages"));
            widgets::radio_value(ui, &mut s.mode, FindMode::Qr, tl!("QR separator sheets"));
        });
        if s.mode == FindMode::Blank {
            ui.horizontal(|ui| {
                let label = ui.label(tl!("Tolerance"));
                ui.add(egui::Slider::new(&mut s.tolerance_ppm, 0..=200).suffix(" ppm"))
                    .labelled_by(label.id)
                    .on_hover_text(tl!("How much stray ink (dust, specks) a blank page may have, in millionths of the page. Higher finds more pages but may take a page with a small mark."));
            });
            ui.horizontal(|ui| {
                let label = ui.label(tl!("Ignore the edges"));
                ui.add(egui::Slider::new(&mut s.margin_mm, 0.0..=page_separators::MAX_MARGIN_MM).suffix(" mm"))
                    .labelled_by(label.id)
                    .on_hover_text(tl!("A band along each edge that is not looked at: scanner borders and punch holes"));
            });
            ui.label(
                egui::RichText::new(tl!("Pages with text, a page number, a stamp or a seal are never taken for blank.")).small().color(t.text_muted),
            );
        }
        ui.label(egui::RichText::new(tl!("Pages")).font(theme::semibold(12.5)));
        s.range.ui(ui, count);
        ui.add_space(6.0);
        let pages = s.range.pages(count);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if ui.add_enabled_ui(!pages.is_empty(), |ui| widgets::pill_button(ui, tl!("Find"), true)).inner.clicked() {
                app.start_find_pages(pages.clone());
            }
        });
    } else {
        ui.label(egui::RichText::new(tl!("Open a scanned document to find its blank pages or separator sheets.")).color(t.text_muted));
    }
    if let Some(e) = app.blank_pages.error.clone() {
        ui.label(egui::RichText::new(e).color(t.text));
    }
    // The candidates, for the user to confirm.
    let stale = match (&app.blank_pages.found, &current) {
        (Some(f), Some((id, _, bytes))) => f.doc != *id || !Arc::ptr_eq(&f.bytes, bytes),
        (Some(_), None) => true,
        _ => false,
    };
    if stale {
        app.blank_pages.found = None;
    }
    if app.blank_pages.found.is_some() {
        ui.separator();
        close |= results(ui, app, t);
    }
    ui.separator();
    sheet_section(ui, app, t);
    ui.add_space(8.0);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if widgets::pill_button(ui, tl!("Close"), false).clicked() {
            close = true;
        }
    });
    close
}

/// While a search runs: its progress and Stop. `None` when nothing runs.
fn running(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> Option<bool> {
    let (_, _, _, progress) = app.blank_pages.run.as_ref()?;
    let progress = progress.clone();
    let (done, total, cancelling, finished) = progress.lock().map_or((0, 0, false, true), |p| (p.done, p.total, p.cancel, p.result.is_some()));
    if finished {
        app.poll_find_pages();
        return None;
    }
    let fraction = if total == 0 { 0.0 } else { done.min(total) as f32 / total as f32 };
    ui.add(
        egui::ProgressBar::new(fraction)
            .text(crate::i18n::fmt(tl!("Page {d} of {t}"), &[("d", &(done + 1).min(total.max(1)).to_string()), ("t", &total.max(1).to_string())])),
    );
    if cancelling {
        ui.label(egui::RichText::new(tl!("Cancelling…")).small().color(t.text_muted));
    }
    ui.add_space(8.0);
    let mut close = false;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if widgets::pill_button(ui, tl!("Stop"), false).clicked()
            && let Ok(mut p) = progress.lock()
        {
            p.cancel = true;
        }
        if widgets::pill_button(ui, tl!("Close"), false).clicked() {
            // Closing stops the search: its result is only shown in this dialog.
            if let Ok(mut p) = progress.lock() {
                p.cancel = true;
            }
            close = true;
        }
    });
    ui.ctx().request_repaint_after(std::time::Duration::from_millis(100));
    Some(close)
}

/// The candidates as pictures with check boxes, and what to do with the checked ones.
fn results(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    let Some(found) = app.blank_pages.found.as_mut() else { return false };
    let lang = crate::i18n::current();
    let headline = match found.mode {
        FindMode::Blank if found.candidates.is_empty() => {
            crate::i18n::fmt(tl!("No blank pages among the {n} pages looked at."), &[("n", &found.looked_at.to_string())])
        }
        FindMode::Qr if found.candidates.is_empty() => {
            crate::i18n::fmt(tl!("No separator sheets among the {n} pages looked at."), &[("n", &found.looked_at.to_string())])
        }
        FindMode::Blank => crate::i18n::trn(
            lang,
            found.candidates.len() as u64,
            "{n} page looks blank. Check the pages to delete or to split at.",
            "{n} pages look blank. Check the pages to delete or to split at.",
        ),
        FindMode::Qr => crate::i18n::trn(
            lang,
            found.candidates.len() as u64,
            "{n} separator sheet was found. The document is split at the checked sheets, which are left out.",
            "{n} separator sheets were found. The document is split at the checked sheets, which are left out.",
        ),
    };
    ui.label(egui::RichText::new(headline).font(theme::semibold(13.0)));
    if !found.unreadable.is_empty() {
        let pages = found.unreadable.iter().map(usize::to_string).collect::<Vec<_>>().join(", ");
        ui.label(
            egui::RichText::new(crate::i18n::fmt(tl!("Pages that could not be drawn were left alone: {pages}"), &[("pages", &pages)]))
                .small()
                .color(t.text_muted),
        );
    }
    if found.candidates.is_empty() {
        return false;
    }
    ui.horizontal(|ui| {
        if ui.small_button(tl!("Check all")).clicked() {
            found.checked.iter_mut().for_each(|c| *c = true);
        }
        if ui.small_button(tl!("Uncheck all")).clicked() {
            found.checked.iter_mut().for_each(|c| *c = false);
        }
    });
    let side = page_separators::THUMB_SIDE as f32 * 0.75;
    egui::ScrollArea::vertical().max_height(300.0).auto_shrink([false, true]).show(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            for i in 0..found.candidates.len() {
                let Some(f) = found.candidates.get(i) else { continue };
                // egui refuses (panics on) pixels that don't match the size: checked first.
                if found.textures.get(i).is_some_and(Option::is_none)
                    && let Some(thumb) = &f.thumb
                    && thumb.rgba.len() == (thumb.width as usize).saturating_mul(thumb.height as usize).saturating_mul(4)
                {
                    let image = egui::ColorImage::from_rgba_unmultiplied([thumb.width as usize, thumb.height as usize], &thumb.rgba);
                    let tex = ui.ctx().load_texture(format!("blank-page-{}", f.page), image, egui::TextureOptions::LINEAR);
                    if let Some(slot) = found.textures.get_mut(i) {
                        *slot = Some(tex);
                    }
                }
                let page = f.page + 1;
                let name = f.separator.as_ref().and_then(|s| s.name.clone());
                ui.vertical(|ui| {
                    ui.set_width(side + 8.0);
                    match found.textures.get(i).and_then(Option::as_ref) {
                        Some(tex) => {
                            let size = tex.size_vec2();
                            let k = side / size.x.max(size.y).max(1.0);
                            ui.add(egui::Image::new((tex.id(), size * k)));
                        }
                        None => {
                            ui.allocate_space(egui::vec2(side, side));
                        }
                    }
                    if let Some(checked) = found.checked.get_mut(i) {
                        ui.add(widgets::checkbox(checked, crate::i18n::fmt(tl!("Page {n}"), &[("n", &page.to_string())])));
                    }
                    if let Some(n) = name {
                        ui.label(egui::RichText::new(n).small().color(t.text_muted));
                    }
                });
            }
        });
    });
    ui.add_space(6.0);
    let checked = found.checked_pages();
    let mode = found.mode;
    let mut close = false;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if ui.add_enabled_ui(!checked.is_empty(), |ui| widgets::pill_button(ui, tl!("Split at checked pages…"), mode == FindMode::Qr)).inner.clicked()
        {
            app.split_at_checked();
            close = true;
        }
        if mode == FindMode::Blank
            && ui.add_enabled_ui(!checked.is_empty(), |ui| widgets::pill_button(ui, tl!("Delete checked pages"), true)).inner.clicked()
        {
            app.delete_checked_pages();
            close = true;
        }
    });
    close
}

/// Separator sheets: a name for the next document and the button that makes the sheet.
fn sheet_section(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) {
    ui.label(egui::RichText::new(tl!("Separator sheet")).font(theme::semibold(12.5)));
    ui.label(
        egui::RichText::new(tl!(
            "Print one in front of each document before scanning; the scan is split at the sheets. A name that is not in Latin letters is kept in the QR code only."
        ))
        .small()
        .color(t.text_muted),
    );
    ui.horizontal(|ui| {
        let label = ui.label(tl!("Next document's name (optional)"));
        ui.add(egui::TextEdit::singleline(&mut app.blank_pages.sheet_name).char_limit(page_separators::MAX_NAME_CHARS).desired_width(220.0))
            .labelled_by(label.id);
        if widgets::pill_button(ui, tl!("Create separator sheet"), false).clicked() {
            app.create_separator_sheet();
        }
    });
}

impl PdfCraftApp {
    /// Look at `pages` (0-based) of the active document in the background.
    pub fn start_find_pages(&mut self, pages: Vec<usize>) {
        let Some((_, id)) = self.active_ids() else { return };
        let Some(doc) = self.session.get(id) else { return };
        if self.blank_pages.run.is_some() {
            return;
        }
        let src = doc.export_source();
        let bytes = src.bytes.clone();
        let s = &mut self.blank_pages;
        let mode = s.mode;
        let settings = FindSettings { tolerance_ppm: s.tolerance_ppm, margin_mm: s.margin_mm, qr: mode == FindMode::Qr, thumbnails: true };
        s.found = None;
        s.error = None;
        let progress = Arc::new(Mutex::new(FindProgress { total: pages.len(), ..Default::default() }));
        let p = progress.clone();
        let work = move || {
            let result = pdfcraft_engine::guard(|| {
                page_separators::find_pages(src, &pages, &settings, |done, total| {
                    let Ok(mut s) = p.lock() else { return false };
                    s.done = done;
                    s.total = total;
                    !s.cancel
                })
            })
            .unwrap_or_else(|e| Err(EditError::Invalid(e)));
            if let Ok(mut s) = p.lock() {
                s.result = Some(result);
            }
        };
        #[cfg(not(target_arch = "wasm32"))]
        if self.run_inline {
            work();
        } else if let Err(e) = std::thread::Builder::new().name("pdfcraft-blank-pages".into()).spawn(work)
            && let Ok(mut s) = progress.lock()
        {
            s.result = Some(Err(EditError::Invalid(e.to_string())));
        }
        #[cfg(target_arch = "wasm32")]
        work();
        self.blank_pages.run = Some((id, bytes, mode, progress));
        self.poll_find_pages();
    }

    /// Take a finished search's result.
    pub(crate) fn poll_find_pages(&mut self) {
        let Some((doc, bytes, mode, progress)) = self.blank_pages.run.clone() else { return };
        let result = match progress.lock() {
            Ok(mut p) => match p.result.take() {
                Some(r) => r,
                None => return,
            },
            Err(_) => Err(EditError::Invalid(tl!("Looking at the pages stopped unexpectedly").to_string())),
        };
        self.blank_pages.run = None;
        match result {
            Ok(findings) => self.blank_pages.found = Some(Found::new(doc, mode, bytes, findings)),
            Err(EditError::Cancelled) => self.blank_pages.error = Some(tl!("The search was stopped.").to_string()),
            Err(e) => self.blank_pages.error = Some(e.to_string()),
        }
    }

    /// Delete the checked blank pages: one undoable step.
    pub fn delete_checked_pages(&mut self) {
        let Some(found) = self.blank_pages.found.take() else { return };
        let pages = found.checked_pages();
        if pages.is_empty() || self.active_ids().map(|(_, id)| id) != Some(found.doc) {
            return;
        }
        let n = pages.len();
        if self.apply_edit(Edit::DeletePages { pages }) {
            let lang = crate::i18n::current();
            self.notify(crate::i18n::trn(lang, n as u64, "Deleted {n} blank page.", "Deleted {n} blank pages."));
        }
    }

    /// Split the document at the checked pages, which are left out, and write the parts.
    pub fn split_at_checked(&mut self) {
        let Some(found) = self.blank_pages.found.take() else { return };
        let Some(doc) = self.session.get(found.doc) else { return };
        let count = doc.info.pages.len();
        let stem = crate::files::strip_pdf(&doc.name).to_string();
        let checked = found.checked_pages();
        let parts = page_separators::parts_between(count, &checked);
        if parts.is_empty() {
            self.notify_tr("No pages are left to split into files");
            return;
        }
        let names = page_separators::part_names(&parts, &found.candidates);
        let files = match self.session.split_parts(found.doc, &parts) {
            Ok(f) => f,
            Err(e) => {
                self.notify_fmt("Couldn't split: {e}", &[("e", &e.to_string())]);
                return;
            }
        };
        let named: Vec<(String, Arc<Vec<u8>>)> =
            part_file_names(&stem, &parts, &names).into_iter().zip(files).map(|(name, (_, _, bytes))| (name, bytes)).collect();
        self.write_files(&named, "Choose a folder for the split files");
    }

    /// Make a separator sheet with the name typed in the dialog and open it, ready to print.
    pub fn create_separator_sheet(&mut self) {
        let name = self.blank_pages.sheet_name.trim().to_string();
        let names = [(!name.is_empty()).then_some(name.clone())];
        match self.session.separator_sheet_bytes(&names, None) {
            Ok(bytes) => {
                let file = if name.is_empty() { "Separator sheet.pdf".to_string() } else { format!("Separator sheet - {name}.pdf") };
                self.open_created(&file, bytes, "Created a separator sheet: print it and put it in front of a document before scanning");
            }
            Err(e) => self.notify(e.to_string()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parts_are_named_after_their_sheets_or_their_pages() {
        let parts = vec![0..3, 4..5, 6..9, 10..12];
        let names = vec![None, Some("請求書/A社".to_string()), Some("請求書/A社".to_string()), Some("  ".to_string())];
        assert_eq!(
            part_file_names("scan", &parts, &names),
            vec!["scan (pages 1-3).pdf", "scan - 請求書_A社.pdf", "scan - 請求書_A社 (2).pdf", "scan (pages 11-12).pdf"]
        );
        assert_eq!(part_file_names("s", std::slice::from_ref(&(2..3)), &[]), vec!["s (page 3).pdf"]);
    }

    #[test]
    fn the_dialog_starts_with_blank_pages_and_the_engine_defaults() {
        let s = BlankPagesState::default();
        assert_eq!((s.mode, s.tolerance_ppm, s.margin_mm), (FindMode::Blank, 10, 5.0));
    }
}
