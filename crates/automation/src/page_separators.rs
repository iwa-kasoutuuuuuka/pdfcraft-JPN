//! Organize pages: `page_find_blank` and `page_find_separators` (read only: which pages of a
//! scanned batch are blank, which are QR separator sheets), `separator_sheet_create`, and the
//! separator parts of `doc_split`. A thin adapter over `pdfcraft_engine::page_separators`, which
//! carries the judging, the QR codes and their tests.

use std::ops::Range;

use pdfcraft_engine::page_separators::{self, FindSettings, PageFinding};

use super::{Args, Automation, Result, ToolError, Value, failed, json};

/// The JSON of one page's finding (1-based page).
fn finding_json(f: &PageFinding) -> Value {
    let mut v = json!({ "page": f.page + 1, "verdict": f.verdict.name(), "ink_ppm": f.ink_ppm });
    if let Some(e) = &f.error {
        v["error"] = json!(e);
    }
    v
}

/// The parts of a split at separators and the name each takes (from its sheet, if any).
type Plan = (Vec<Range<usize>>, Vec<Option<String>>);

impl Automation {
    /// The pages a finding tool looks at (0-based): `pages`, or all of them.
    fn finding_pages(&self, a: &Args) -> Result<Vec<usize>> {
        match a.opt_ints("pages")? {
            Some(_) => self.pages(a, "pages"),
            None => Ok((0..self.doc(a)?.info.pages.len()).collect()),
        }
    }

    fn find_settings(a: &Args, qr: bool) -> Result<FindSettings> {
        let tolerance_ppm = match a.opt_int("tolerance_ppm")? {
            None => page_separators::DEFAULT_TOLERANCE_PPM,
            Some(t) if (0..=i64::from(page_separators::MAX_TOLERANCE_PPM)).contains(&t) => t as u32,
            Some(t) => {
                return Err(ToolError::InvalidArgs(format!("tolerance_ppm must be between 0 and {}, not {t}", page_separators::MAX_TOLERANCE_PPM)));
            }
        };
        let margin_mm = match a.opt_num("margin_mm")? {
            None => page_separators::DEFAULT_MARGIN_MM,
            Some(m) if (0.0..=f64::from(page_separators::MAX_MARGIN_MM)).contains(&m) => m as f32,
            Some(m) => {
                return Err(ToolError::InvalidArgs(format!("margin_mm must be between 0 and {}, not {m}", page_separators::MAX_MARGIN_MM)));
            }
        };
        Ok(FindSettings { tolerance_ppm, margin_mm, qr, thumbnails: false })
    }

    fn find(&self, a: &Args, qr: bool) -> Result<Vec<PageFinding>> {
        let settings = Self::find_settings(a, qr)?;
        let pages = self.finding_pages(a)?;
        let src = self.doc(a)?.export_source();
        page_separators::find_pages(src, &pages, &settings, |_, _| true).map_err(failed)
    }

    pub(crate) fn page_find_blank(&self, a: &Args) -> Result<Value> {
        let found = self.find(a, false)?;
        let blank: Vec<usize> = found.iter().filter(|f| f.is_blank()).map(|f| f.page + 1).collect();
        Ok(json!({
            "blank_pages": blank,
            "pages": found.iter().map(finding_json).collect::<Vec<_>>(),
        }))
    }

    pub(crate) fn page_find_separators(&self, a: &Args) -> Result<Value> {
        let found = self.find(a, true)?;
        let count = self.doc(a)?.info.pages.len();
        let (parts, names) = separator_parts(count, &found);
        Ok(json!({
            "separators": found
                .iter()
                .filter_map(|f| f.separator.as_ref().map(|s| json!({ "page": f.page + 1, "name": s.name })))
                .collect::<Vec<_>>(),
            "parts": parts
                .iter()
                .zip(&names)
                .map(|(r, n)| json!({ "first_page": r.start + 1, "last_page": r.end, "name": n }))
                .collect::<Vec<_>>(),
        }))
    }

    /// `doc_split` at separator pages: `separators` (1-based page numbers) or the QR separator
    /// sheets found (`qr_separators`). The parts and the names they take (from the sheets).
    pub(crate) fn separator_split_plan(&self, a: &Args, qr: bool) -> Result<Plan> {
        let count = self.doc(a)?.info.pages.len();
        if qr {
            let found = self.find(a, true)?;
            if !found.iter().any(|f| f.separator.is_some()) {
                return Err(failed("no separator sheet was found (page_find_separators lists them)"));
            }
            return Ok(separator_parts(count, &found));
        }
        let separators = self.pages(a, "separators")?;
        let parts = page_separators::parts_between(count, &separators);
        let names = vec![None; parts.len()];
        Ok((parts, names))
    }

    pub(crate) fn separator_sheet_create(&mut self, a: &Args) -> Result<Value> {
        let names: Vec<Option<String>> = match a.get("names") {
            None => vec![None],
            Some(Value::Array(v)) => v
                .iter()
                .map(|n| match n {
                    Value::Null => Ok(None),
                    Value::String(s) => Ok(Some(s.clone())),
                    _ => Err(Args::wrong("names", "an array of strings or nulls")),
                })
                .collect::<Result<Vec<_>>>()?,
            Some(_) => return Err(Args::wrong("names", "an array of strings or nulls")),
        };
        let size = match a.opt_str("size")? {
            None | Some("a4") => None,
            Some("letter") => Some((612.0, 792.0)),
            Some(s) => return Err(ToolError::InvalidArgs(format!("size must be a4 or letter, not {s:?}"))),
        };
        let bytes = self.session.separator_sheet_bytes(&names, size).map_err(failed)?;
        let mut result = self.deliver(a, "Separator sheets.pdf", bytes)?;
        result["sheets"] = json!(names.len());
        Ok(result)
    }
}

/// The parts between the separator sheets among `found`, and their names.
fn separator_parts(count: usize, found: &[PageFinding]) -> Plan {
    let at: Vec<usize> = found.iter().filter(|f| f.separator.is_some()).map(|f| f.page).collect();
    let parts = page_separators::parts_between(count, &at);
    let names = page_separators::part_names(&parts, found);
    (parts, names)
}
