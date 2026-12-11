//! Scan & OCR ▸ Export tables to Excel: the Excel half of the tables dialog (its heading and the
//! number option) and the background export of the tables found on the pages as one workbook.
//!
//! The dialog, its pages and its OCR choices are shared with the CSV export
//! ([`crate::table_csv_ui`]); the export is `pdfcraft_engine::table_xlsx`. Progress and the result
//! go through the same notice-bar channel as the other exports (`export_status`).

use std::sync::{Arc, Mutex};

use pdfcraft_engine::table_csv::TableCsvOptions;
use pdfcraft_engine::table_xlsx::TableXlsxOptions;

#[cfg(not(target_arch = "wasm32"))]
use crate::file_filter::AddFilterAnyCase as _;
use crate::table_csv_ui::TableCsvDraft;
use crate::theme::{self, Tokens};
use crate::{PdfCraftApp, widgets};

/// What the tables dialog writes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TableFormat {
    /// CSV files (UTF-8 with a BOM).
    #[default]
    Csv,
    /// One Excel workbook, a sheet per table.
    Xlsx,
}

/// The heading of the dialog and the Excel choice, in place of the CSV file layout.
pub(crate) fn header(ui: &mut egui::Ui, d: &mut TableCsvDraft, t: &Tokens) {
    ui.label(egui::RichText::new(tl!("Export Tables to Excel")).font(theme::semibold(18.0)));
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(tl!(
            "Finds tables from where the text sits on the page and saves them in one Excel workbook (.xlsx), a sheet per table."
        ))
        .small()
        .color(t.text_faint),
    );
    ui.add_space(8.0);
    ui.add(widgets::checkbox(&mut d.numbers, tl!("Convert numbers to numeric cells"))).on_hover_text(tl!(
        "Off: every cell is text, so leading zeros such as 0123 stay. On: plain numbers such as 1,200 become numbers. Formulas are never written"
    ));
}

/// The message for a finished export.
fn done_message(out: &pdfcraft_engine::table_xlsx::TableXlsxExport, path: &std::path::Path) -> String {
    let mut msg = crate::i18n::fmt(
        tl!("Exported {n} tables as sheets of {path}"),
        &[("n", &out.sheets.len().to_string()), ("path", &path.display().to_string())],
    );
    if !out.ocr_pages.is_empty() {
        msg.push_str(&crate::i18n::fmt(tl!("; {n} pages were recognized first"), &[("n", &out.ocr_pages.len().to_string())]));
    }
    msg
}

impl PdfCraftApp {
    /// Ask where to save, then export the tables of the active document to Excel in the background.
    pub fn start_table_xlsx_export(&mut self) {
        if !self.commit_form_typing() {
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
        let draft = self.table_csv_draft.clone();
        let pages = draft.range.pages(src.pages);
        if pages.is_empty() {
            return;
        }
        let options = TableXlsxOptions {
            find: TableCsvOptions {
                ocr_if_needed: draft.ocr_if_needed,
                ocr: self.ocr_draft.settings(),
                use_rules: draft.use_rules,
                ..Default::default()
            },
            numbers: draft.numbers,
        };
        let status: crate::export_ui::ExportStatus = Arc::new(Mutex::new(Some((0, pages.len(), None))));
        let inline = self.run_inline;
        let lang = crate::i18n::current();
        let start = move |app: &mut Self, path: std::path::PathBuf| {
            let st = status.clone();
            let work = move || {
                crate::i18n::set_current(lang);
                let progress_status = st.clone();
                let total = pages.len();
                let result = pdfcraft_engine::guard(|| {
                    pdfcraft_engine::table_xlsx::export_tables_xlsx(src, &name, &pages, &options, |done, of| {
                        if let Ok(mut s) = progress_status.lock() {
                            *s = Some((done.min(of), total.max(of), None));
                        }
                        true
                    })
                })
                .unwrap_or_else(Err);
                let msg = match result {
                    Ok(out) => match &out.file {
                        None => tl!("No tables were found on the chosen pages").to_string(),
                        Some(bytes) => match crate::editing::write_atomically(&path.to_string_lossy(), bytes) {
                            Ok(()) => done_message(&out, &path),
                            Err(e) => crate::i18n::fmt(tl!("Export stopped: {e}"), &[("e", &e.to_string())]),
                        },
                    },
                    Err(e) => crate::i18n::fmt(tl!("Export stopped: {e}"), &[("e", &e)]),
                };
                if let Ok(mut s) = st.lock() {
                    let (done, total) = s.as_ref().map_or((0, 0), |(d, t, _)| (*d, *t));
                    *s = Some((done.max(total), total, Some(msg)));
                }
            };
            if inline {
                work();
            } else {
                std::thread::Builder::new().name("pdfcraft-table-xlsx".into()).spawn(work).ok();
            }
            app.export_status = Some(status);
        };
        // The file picker exists only on the desktop; the web build has no save dialog here.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let dialog = rfd::AsyncFileDialog::new()
                .add_filter_any_case("Excel", &["xlsx"])
                .set_title(tl!("Save the tables as").to_string())
                .set_file_name(format!("{stem}.xlsx"));
            self.ask_one(crate::pickers::Ask::Save(dialog), None, start);
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (stem, start);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_draft_starts_as_csv_with_text_cells() {
        let d = TableCsvDraft::default();
        assert_eq!((d.format, d.numbers), (TableFormat::Csv, false));
    }
}
