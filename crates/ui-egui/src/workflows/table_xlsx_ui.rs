//! Scan & OCR ▸ Export tables to Excel: the Excel half of the tables dialog (its heading and the
//! number option) and the background export of the tables found on the pages as one workbook.
//!
//! The dialog, its pages and its OCR choices are shared with the CSV export
//! ([`crate::table_csv_ui`]); the export is `pdfcraft_engine::table_xlsx`. Progress and the result
//! go through the same notice-bar channel as the other exports (`export_status`).

use std::sync::Arc;

#[cfg(not(target_arch = "wasm32"))]
use craft::host::PickRequest;
use craft::host::WriteIntent;
use craft::host::queue::Priority;

use pdfcraft_engine::table_csv::TableCsvOptions;
use pdfcraft_engine::table_xlsx::TableXlsxOptions;

use crate::dialogs::jpn_theme::{self as theme, Tokens};
use crate::dialogs::jpn_widgets as widgets;
use crate::table_csv_ui::TableCsvDraft;
use crate::{JobCount, PdfCraftApp};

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
    pub fn start_table_xlsx_export(&mut self, ctx: &egui::Context) {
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
        let lang = crate::i18n::current();
        let start = move |app: &mut Self, path: std::path::PathBuf| {
            let count = Arc::new(JobCount::default());
            count.set(0, pages.len());
            let progress = count.clone();
            let host = app.host.clone();
            app.export_jobs.submit(id, Priority::VISIBLE, move |_| {
                crate::i18n::set_current(lang);
                let total = pages.len();
                let result = pdfcraft_engine::guard(|| {
                    pdfcraft_engine::table_xlsx::export_tables_xlsx(src, &name, &pages, &options, |done, of| {
                        progress.set(done.min(of), total.max(of));
                        true
                    })
                })
                .unwrap_or_else(Err);
                match result {
                    Ok(out) => match &out.file {
                        None => tl!("No tables were found on the chosen pages").to_string(),
                        Some(bytes) => match host.files().write(&path, bytes, WriteIntent::SaveAs) {
                            Ok(_) => done_message(&out, &path),
                            Err(e) => crate::i18n::fmt(tl!("Export stopped: {e}"), &[("e", &e.to_string())]),
                        },
                    },
                    Err(e) => crate::i18n::fmt(tl!("Export stopped: {e}"), &[("e", &e)]),
                }
            });
            app.export_status = Some(count);
        };
        // The file picker exists only on the desktop; the web build has no save dialog here.
        #[cfg(not(target_arch = "wasm32"))]
        {
            let request =
                PickRequest::save("export.tables_xlsx").title(tl!("Save the tables as")).filter("Excel", &["xlsx"]).file_name(format!("{stem}.xlsx"));
            self.pick_first(request, None, move |app, _, path| start(app, path));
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
