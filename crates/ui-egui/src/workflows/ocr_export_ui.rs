//! Scan & OCR ▸ Export recognized text: the dialog (format, pages, vertical text, read scanned
//! pages first) and the background export of the document's text as a .txt or a Word file.
//!
//! The export itself is `pdfcraft_engine::text_export`; this is the dialog, the save panel and the
//! worker thread. Progress and the result go through the same notice-bar channel as the other
//! exports (`export_status`).

use craft::ui::contract::{Bind, Entry, Show as _};
use craft::ui::pickers::Select;
use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use craft::host::PickRequest;
use craft::host::WriteIntent;
use craft::host::queue::Priority;

use egui::{Align, Layout};
use pdfcraft_engine::text_export::{PageSeparator, TextExportOptions, TextFormat, VerticalMode};

use super::jpn_page_range::PageRange;
use crate::dialogs::jpn_theme::{self as theme, Tokens};
use crate::dialogs::jpn_widgets as widgets;
use crate::{JobCount, PdfCraftApp};

/// The dialog's choices, kept between uses.
#[derive(Clone, Debug, PartialEq)]
pub struct OcrExportDraft {
    pub format: TextFormat,
    pub range: PageRange,
    pub vertical: VerticalMode,
    pub separator: PageSeparator,
    /// Read the pages that have no text layer first.
    pub ocr_if_needed: bool,
}

impl Default for OcrExportDraft {
    fn default() -> Self {
        Self {
            format: TextFormat::Docx,
            range: PageRange::default(),
            vertical: VerticalMode::Auto,
            separator: PageSeparator::Line,
            ocr_if_needed: true,
        }
    }
}

fn vertical_label(v: VerticalMode) -> &'static str {
    match v {
        VerticalMode::Auto => tl!("Automatic (when the page's text is mostly vertical)"),
        VerticalMode::On => tl!("Always vertical"),
        VerticalMode::Off => tl!("Never vertical"),
    }
}

/// The dialog body; returns (export, cancel).
pub(crate) fn body(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> (bool, bool) {
    let count = app.active_ids().and_then(|(_, id)| app.session.get(id)).map_or(0, |d| d.info.pages.len());
    let engine_problem = pdfcraft_engine::ocr::engine_unavailable_reason(app.ocr_draft.engine);
    let d = &mut app.ocr_export_draft;
    ui.label(egui::RichText::new(tl!("Export Recognized Text")).font(theme::semibold(18.0)));
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(tl!("The text of the pages in reading order; vertical Japanese columns are read right to left."))
            .small()
            .color(t.text_faint),
    );
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(tl!("Format"));
        widgets::radio_value(ui, &mut d.format, TextFormat::Docx, tl!("Word (.docx)"));
        widgets::radio_value(ui, &mut d.format, TextFormat::Txt, tl!("Text (.txt)"));
    });
    if d.format == TextFormat::Docx {
        ui.horizontal(|ui| {
            ui.label(tl!("Vertical text"));
            const MODES: [VerticalMode; 3] = [VerticalMode::Auto, VerticalMode::On, VerticalMode::Off];
            let entries: [Entry<usize>; 3] = std::array::from_fn(|i| Entry::new(i, MODES.get(i).map_or("", |v| vertical_label(*v))));
            let at = MODES.iter().position(|v| *v == d.vertical).unwrap_or(0);
            if let Some(chosen) = Select::new(tl!("Vertical text"), Bind::given(at), &entries).show(ui).value().and_then(|at| MODES.get(*at)) {
                d.vertical = *chosen;
            }
        });
    } else {
        ui.horizontal(|ui| {
            ui.label(tl!("Pages are separated by"));
            widgets::radio_value(ui, &mut d.separator, PageSeparator::Line, tl!("a line with the page number"));
            widgets::radio_value(ui, &mut d.separator, PageSeparator::FormFeed, tl!("form feeds"));
        });
    }
    ui.add_space(6.0);
    ui.add(widgets::checkbox(&mut d.ocr_if_needed, tl!("Recognize pages that have no text first (Japanese)")))
        .on_hover_text(tl!("Pages that are pictures are read with the engine and language chosen in Recognize Text; the document is not changed"));
    if d.ocr_if_needed
        && let Some(why) = engine_problem
    {
        ui.label(egui::RichText::new(crate::i18n::t(&why).to_string()).small().color(t.text_muted));
    }
    ui.add_space(6.0);
    ui.label(egui::RichText::new(tl!("Pages")).font(theme::semibold(12.5)));
    d.range.ui(ui, count);
    ui.add_space(12.0);
    let (mut go, mut cancel) = (false, false);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let ok = !d.range.pages(count).is_empty();
        if ui.add_enabled_ui(ok, |ui| widgets::pill_button(ui, tl!("Export"), true)).inner.clicked() {
            go = true;
        }
        if widgets::pill_button(ui, tl!("Cancel"), false).clicked() {
            cancel = true;
        }
    });
    (go, cancel)
}

/// The OCR settings of the export: what Recognize Text shows, but Japanese and the automatic
/// engine when the draft was never changed from its English defaults.
fn ocr_settings(app: &PdfCraftApp) -> pdfcraft_engine::ocr::OcrSettings {
    app.ocr_draft.settings()
}

impl PdfCraftApp {
    /// Ask where to save, then export the active document's text in the background.
    pub fn start_ocr_export(&mut self, ctx: &egui::Context) {
        if !self.commit_form_typing(ctx) {
            return;
        }
        let Some((_, id)) = self.active_ids() else { return };
        if !self.may_copy(id) {
            return;
        }
        let Some(doc) = self.session.get(id) else { return };
        let src = doc.export_source();
        let name = doc.name.clone();
        let stem = name.trim_end_matches(".pdf").trim_end_matches(".PDF").to_string();
        let draft = self.ocr_export_draft.clone();
        let pages = draft.range.pages(src.pages);
        if pages.is_empty() {
            return;
        }
        let options = TextExportOptions {
            format: draft.format,
            vertical: draft.vertical,
            separator: draft.separator,
            ocr_if_needed: draft.ocr_if_needed,
            ocr: ocr_settings(self),
            title: stem.clone(),
            language: None,
        };
        let file_name = format!("{stem}.{}", draft.format.extension());
        let lang = crate::i18n::current();
        let start = move |app: &mut Self, path: std::path::PathBuf| {
            let count = Arc::new(JobCount::default());
            count.set(0, pages.len());
            let progress = count.clone();
            let host = app.host.clone();
            let shown = path.display().to_string();
            app.export_jobs.submit(id, Priority::VISIBLE, move |_| {
                crate::i18n::set_current(lang);
                let total = pages.len();
                let result = pdfcraft_engine::guard(|| {
                    pdfcraft_engine::text_export::export_text(src, &name, &pages, &options, |done, of| {
                        progress.set(done.min(of), total.max(of));
                        true
                    })
                })
                .unwrap_or_else(Err);
                match result {
                    Ok(out) => match host.files().write(&path, &out.bytes, WriteIntent::SaveAs) {
                        Ok(_) => {
                            let mut msg =
                                crate::i18n::fmt(tl!("Exported the text of {n} pages to {path}"), &[("n", &out.pages.to_string()), ("path", &shown)]);
                            if !out.ocr_pages.is_empty() {
                                msg.push_str(&crate::i18n::fmt(tl!("; {n} pages were recognized first"), &[("n", &out.ocr_pages.len().to_string())]));
                            }
                            if !out.empty_pages.is_empty() {
                                msg.push_str(&crate::i18n::fmt(tl!("; {n} pages have no text"), &[("n", &out.empty_pages.len().to_string())]));
                            }
                            msg
                        }
                        Err(e) => crate::i18n::fmt(tl!("Export stopped: {e}"), &[("e", &e.to_string())]),
                    },
                    Err(e) => crate::i18n::fmt(tl!("Export stopped: {e}"), &[("e", &e)]),
                }
            });
            app.export_status = Some(count);
        };
        // The file picker exists only on the desktop; the web build has no save dialog here.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let filter_name = if draft.format == TextFormat::Docx { "Word" } else { "Text" };
            let request =
                PickRequest::save("export.text").title(tl!("Save the text as")).filter(filter_name, &[draft.format.extension()]).file_name(file_name);
            self.pick_first(request, None, move |app, _, path| start(app, path));
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (file_name, start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_draft_starts_with_word_and_reading_scanned_pages() {
        let d = OcrExportDraft::default();
        assert_eq!((d.format, d.vertical, d.ocr_if_needed), (TextFormat::Docx, VerticalMode::Auto, true));
    }
}
