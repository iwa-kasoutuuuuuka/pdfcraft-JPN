//! Scan & OCR ▸ Export tables to Excel: the tables of a document's pages, found as the CSV export
//! finds them ([`crate::table_csv`]), as one Excel workbook (.xlsx) with a worksheet per table.
//!
//! Cells are text unless [`TableXlsxOptions::numbers`] is on, and never formulas; the workbook
//! writer is [`pdfcraft_export::xlsx`]. Scanned pages can be read first on a scratch copy, so the
//! document is never changed.

use crate::export::ExportSource;
use crate::ocr::{OcrSettings, Recognizers};
use crate::table_csv::{self, FoundTable, TableCsvOptions};

/// What to export and how.
#[derive(Clone, Debug, Default)]
pub struct TableXlsxOptions {
    /// How the tables are found (pages without text read first, ruled lines); its `layout` is not
    /// used: the workbook always has a sheet per table.
    pub find: TableCsvOptions,
    /// Write cells that are plainly numbers (`1,200`, `-3.5`) as numbers. Off by default, so
    /// leading zeros of codes and telephone numbers stay.
    pub numbers: bool,
}

/// The result of an export.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TableXlsxExport {
    /// The tables, in page order; each is the sheet of the same place in `sheets`.
    pub tables: Vec<FoundTable>,
    /// The sheet names as written.
    pub sheets: Vec<String>,
    /// The workbook, or `None` when no table was found.
    pub file: Option<Vec<u8>>,
    /// How many pages were looked at.
    pub pages: usize,
    /// The pages (1-based) that were read by OCR first.
    pub ocr_pages: Vec<usize>,
    /// The pages (1-based) with no text at all, after OCR when it ran.
    pub empty_pages: Vec<usize>,
    pub warnings: Vec<String>,
}

/// The name of the sheet of a table: `p<page>_t<index>`, as the CSV files are named.
pub fn sheet_name(table: &FoundTable) -> String {
    format!("p{}_t{}", table.page, table.index)
}

/// Find the tables of pages `pages` (0-based, in the order given) of `src` and write them as one
/// workbook. `progress(done, total)` is called while OCR runs; returning `false` stops it.
pub fn export_tables_xlsx(
    src: ExportSource,
    name: &str,
    pages: &[usize],
    options: &TableXlsxOptions,
    progress: impl FnMut(usize, usize) -> bool,
) -> Result<TableXlsxExport, String> {
    export_tables_xlsx_with(src, name, pages, options, &crate::ocr::recognizers, progress)
}

/// [`export_tables_xlsx`] with the recognition engines supplied by `engines` (tests use a fake one).
pub(crate) fn export_tables_xlsx_with(
    src: ExportSource,
    name: &str,
    pages: &[usize],
    options: &TableXlsxOptions,
    engines: &dyn Fn(&OcrSettings) -> Result<Recognizers, String>,
    progress: impl FnMut(usize, usize) -> bool,
) -> Result<TableXlsxExport, String> {
    let (found, tables) = table_csv::find_tables_with(src, name, pages, &options.find, engines, progress)?;
    let mut out = TableXlsxExport {
        tables: found.tables,
        pages: found.pages,
        ocr_pages: found.ocr_pages,
        empty_pages: found.empty_pages,
        warnings: found.warnings,
        ..Default::default()
    };
    if tables.is_empty() {
        return Ok(out);
    }
    if tables.len() > pdfcraft_export::MAX_SHEETS {
        out.warnings.push(format!(
            "only the first {} of {} tables fit in one workbook; choose fewer pages for the rest",
            pdfcraft_export::MAX_SHEETS,
            tables.len()
        ));
        out.tables.truncate(pdfcraft_export::MAX_SHEETS);
    }
    let sheets: Vec<pdfcraft_export::Sheet> =
        out.tables.iter().zip(tables).map(|(t, table)| pdfcraft_export::Sheet { name: sheet_name(t), rows: table.rows }).collect();
    let title = name.trim_end_matches(".pdf").trim_end_matches(".PDF");
    let (bytes, names) = pdfcraft_export::xlsx(&sheets, title, pdfcraft_export::XlsxOptions { numbers: options.numbers });
    out.sheets = names;
    out.file = Some(bytes);
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::table_csv::tests::{doc, japanese_table, word};

    #[test]
    fn each_table_becomes_a_sheet_of_one_workbook() {
        let src = doc(&["", ""], &[japanese_table(), japanese_table()]);
        let out = export_tables_xlsx(src.clone(), "t.pdf", &[0, 1], &TableXlsxOptions::default(), |_, _| true).unwrap();
        assert_eq!(out.tables.len(), 2, "{out:?}");
        assert_eq!(out.sheets, ["p1_t1", "p2_t1"]);
        let bytes = out.file.unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"));
        // A worksheet part for each table (the zip stores the entry names as they are).
        let second = b"xl/worksheets/sheet2.xml";
        assert!(bytes.windows(second.len()).any(|w| w == second));
        assert!(!bytes.windows(second.len()).any(|w| w == b"xl/worksheets/sheet3.xml"));
        // A page range picks one table.
        let one = export_tables_xlsx(src, "t.pdf", &[1], &TableXlsxOptions::default(), |_, _| true).unwrap();
        assert_eq!(one.sheets, ["p2_t1"]);
    }

    #[test]
    fn no_table_writes_no_workbook_and_says_so() {
        let src = doc(&[""], &[vec![word("ただの文章です", 20.0, 20.0)]]);
        let out = export_tables_xlsx(src.clone(), "t.pdf", &[0], &TableXlsxOptions::default(), |_, _| true).unwrap();
        assert!(out.file.is_none() && out.tables.is_empty() && out.sheets.is_empty());
        assert!(out.warnings.iter().any(|w| w.contains("no tables")), "{out:?}");
        assert!(export_tables_xlsx(src, "t.pdf", &[3], &TableXlsxOptions::default(), |_, _| true).unwrap_err().contains("page 4"));
    }
}
