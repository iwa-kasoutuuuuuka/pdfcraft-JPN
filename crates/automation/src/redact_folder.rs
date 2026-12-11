//! Protect ▸ Redact a folder: `redact_folder_scan` (report the personal information in every PDF
//! of a folder, optionally as a CSV) and `redact_folder_apply` (redact the confirmed hits into
//! checked copies in another folder). Thin adapters over `pdfcraft_engine::redact_folder`, which
//! carries the rules and their tests.

use pdfcraft_engine::redact_folder::{self, ApplyStatus, CsvLabels, RedactFolderOptions, ScanStatus};
use pdfcraft_engine::{PII_CATEGORIES, PiiCategory};

use super::{Args, Automation, Result, ToolError, Value, failed, json, write_atomic};

impl Automation {
    /// The folder, subfolders, categories and limits both tools take.
    fn redact_folder_options(&self, a: &Args) -> Result<RedactFolderOptions> {
        let folder_arg = a.str("folder")?;
        let folder = self.resolve(folder_arg, false)?;
        if !folder.is_dir() {
            return Err(failed(format!("{folder_arg} is not a folder")));
        }
        let mut options = RedactFolderOptions::new(folder);
        options.recursive = a.opt_bool("recursive")?.unwrap_or(false);
        if a.get("categories").is_some() {
            let ids: Vec<_> = PII_CATEGORIES.iter().map(|c| c.id()).collect();
            let listed = a
                .strs("categories")?
                .into_iter()
                .map(|c| {
                    PiiCategory::from_id(c).ok_or_else(|| ToolError::InvalidArgs(format!("unknown category {c:?}; allowed: {}", ids.join(", "))))
                })
                .collect::<Result<Vec<_>>>()?;
            if listed.is_empty() {
                return Err(ToolError::InvalidArgs(format!("categories is empty; allowed: {}", ids.join(", "))));
            }
            options.categories = listed;
        }
        if let Some(n) = a.opt_int("max_files")? {
            options.max_files =
                usize::try_from(n).map_err(|_| Args::wrong("max_files", "1 to 1000"))?.clamp(1, pdfcraft_engine::ocr_folder::MAX_FILES);
        }
        Ok(options)
    }

    pub(crate) fn redact_folder_scan(&self, a: &Args) -> Result<Value> {
        let options = self.redact_folder_options(a)?;
        let show_values = a.opt_bool("show_values")?.unwrap_or(false);
        // Checked before the scan, so a report that cannot be written costs no reading.
        let report_path = match a.opt_str("report")? {
            Some(p) => {
                let path = self.resolve(p, true)?;
                if path.exists() {
                    return Err(failed(format!("{p} already exists; choose a new file name for the report")));
                }
                Some(path)
            }
            None => None,
        };
        let report = redact_folder::scan(&options, |_| true).map_err(failed)?;
        let shown = |text: &str| if show_values { text.to_string() } else { redact_folder::mask(text) };
        let files: Vec<Value> = report
            .files
            .iter()
            .map(|f| {
                let path = f.relative.to_string_lossy();
                match &f.status {
                    ScanStatus::Scanned { pages, hits, pages_without_text, incomplete_pages } => json!({
                        "path": path,
                        "status": "scanned",
                        "pages": pages,
                        "hits": hits.iter().map(|h| json!({ "id": h.id, "page": h.page + 1, "category": h.category.id(), "text": shown(&h.text) })).collect::<Vec<_>>(),
                        "pages_without_text": pages_without_text.iter().map(|p| p + 1).collect::<Vec<_>>(),
                        "incomplete_pages": incomplete_pages.iter().map(|p| p + 1).collect::<Vec<_>>(),
                    }),
                    ScanStatus::Skipped(why) => json!({ "path": path, "status": "skipped", "reason": why }),
                    ScanStatus::Failed(why) => json!({ "path": path, "status": "failed", "reason": why }),
                }
            })
            .collect();
        let mut out = json!({
            "folder": options.folder.to_string_lossy(),
            "hits": report.hits,
            "scanned": report.scanned,
            "skipped": report.skipped,
            "failed": report.failed,
            "pages_without_text": report.pages_without_text,
            "hit_limit": report.hit_limit,
            "masked": !show_values,
            "not_detected": redact_folder::NOT_DETECTED,
            "files": files,
        });
        if let Some(path) = report_path {
            write_atomic(&path, &redact_folder::report_csv(&report, show_values, &CsvLabels::default()))?;
            out["report"] = json!(path.to_string_lossy());
        }
        Ok(out)
    }

    pub(crate) fn redact_folder_apply(&self, a: &Args) -> Result<Value> {
        let options = self.redact_folder_options(a)?;
        let output_dir = self.resolve(a.str("output_dir")?, true)?;
        let hits: Vec<String> = a.strs("hits")?.into_iter().map(str::to_string).collect();
        let report = redact_folder::apply(
            &options,
            &output_dir,
            &hits,
            |path, bytes| {
                if let Some(dir) = path.parent() {
                    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                }
                write_atomic(path, bytes).map_err(|e| e.to_string())
            },
            |_| true,
        )
        .map_err(ToolError::InvalidArgs)?;
        let files: Vec<Value> = report
            .files
            .iter()
            .map(|f| match &f.status {
                ApplyStatus::Redacted { output, applied } => {
                    json!({ "path": f.relative, "status": "redacted", "output": output.to_string_lossy(), "applied": applied, "verified": true })
                }
                ApplyStatus::Skipped(why) => json!({ "path": f.relative, "status": "skipped", "reason": why }),
                ApplyStatus::Failed(why) => json!({ "path": f.relative, "status": "failed", "reason": why }),
            })
            .collect();
        Ok(json!({
            "output_dir": output_dir.to_string_lossy(),
            "redacted": report.redacted,
            "skipped": report.skipped,
            "failed": report.failed,
            "applied": report.applied,
            "not_detected": redact_folder::NOT_DETECTED,
            "files": files,
        }))
    }
}
