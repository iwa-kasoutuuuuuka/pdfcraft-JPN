//! Scan & OCR: `export_tables_xlsx` (the tables of pages as one Excel workbook, a sheet per
//! table). A thin adapter over `pdfcraft_engine::table_xlsx`, which carries the export and its
//! tests; the workbook writer is `pdfcraft_export::xlsx`.

use pdfcraft_engine::table_csv::TableCsvOptions;
use pdfcraft_engine::table_xlsx::{self, TableXlsxOptions};

use super::{Args, Automation, Result, Value, failed, json, write_atomic};

impl Automation {
    pub(crate) fn export_tables_xlsx(&self, a: &Args) -> Result<Value> {
        let doc = self.doc_to_copy(a)?;
        let pages = match a.opt_ints("pages")? {
            Some(_) => self.pages(a, "pages")?,
            None => (0..doc.info.pages.len()).collect(),
        };
        // Checked before anything is read, so a path outside the root is refused up front.
        let target = self.resolve(a.str("path")?, true)?;
        let options = TableXlsxOptions {
            find: TableCsvOptions {
                ocr_if_needed: a.opt_bool("ocr_if_needed")?.unwrap_or(false),
                ocr: self.japanese_ocr_settings(a)?,
                use_rules: a.opt_bool("use_rules")?.unwrap_or(true),
                ..Default::default()
            },
            numbers: a.opt_bool("numbers")?.unwrap_or(false),
        };
        let export = table_xlsx::export_tables_xlsx(doc.export_source(), &doc.name, &pages, &options, |_, _| true).map_err(failed)?;
        let file = match &export.file {
            Some(bytes) => {
                write_atomic(&target, bytes)?;
                Some(target.to_string_lossy().into_owned())
            }
            None => None,
        };
        let tables: Vec<Value> = export
            .tables
            .iter()
            .zip(&export.sheets)
            .map(|(t, sheet)| json!({ "sheet": sheet, "page": t.page, "index": t.index, "rows": t.rows, "columns": t.columns, "ruled": t.ruled }))
            .collect();
        let mut out = json!({
            "file": file,
            "numbers": options.numbers,
            "pages": export.pages,
            "tables": tables,
            "ocr_pages": export.ocr_pages,
            "empty_pages": export.empty_pages,
        });
        if !export.warnings.is_empty() {
            out["warnings"] = json!(export.warnings);
        }
        Ok(out)
    }
}
