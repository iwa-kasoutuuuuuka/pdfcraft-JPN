//! `folder_search`: every match of a word or phrase in the PDFs of a folder, with the file, page
//! and the text around it. A thin adapter over `pdfcraft_engine::folder_search`, which carries the
//! logic and the tests of its rules.

use pdfcraft_engine::folder_search::{self, FileStatus, SearchOptions};
use pdfcraft_engine::ocr_folder;

use super::{Args, Automation, Result, Value, failed, json};

impl Automation {
    pub(crate) fn folder_search(&self, a: &Args) -> Result<Value> {
        let folder_arg = a.str("folder")?;
        let folder = self.resolve(folder_arg, false)?;
        // A folder that is not one is the caller's mistake, not a per-file problem.
        if !folder.is_dir() {
            return Err(failed(format!("{folder_arg} is not a folder")));
        }
        let mut options = SearchOptions::new(&folder, a.str("query")?);
        options.recursive = a.opt_bool("recursive")?.unwrap_or(false);
        options.case_sensitive = a.opt_bool("case_sensitive")?.unwrap_or(false);
        options.whole_words = a.opt_bool("whole_words")?.unwrap_or(false);
        options.ignore_variants = a.opt_bool("ignore_variants")?.unwrap_or(true);
        if let Some(n) = a.opt_int("max_results")? {
            options.max_results = usize::try_from(n)
                .ok()
                .filter(|n| (1..=folder_search::MAX_RESULTS).contains(n))
                .ok_or_else(|| Args::wrong("max_results", "1 to 10000"))?;
        }
        if let Some(n) = a.opt_int("max_files")? {
            options.max_files =
                usize::try_from(n).ok().filter(|n| (1..=ocr_folder::MAX_FILES).contains(n)).ok_or_else(|| Args::wrong("max_files", "1 to 1000"))?;
        }
        let report = folder_search::search(&options, |_| true).map_err(failed)?;
        let hits: Vec<Value> = report
            .hits
            .iter()
            .map(|h| {
                json!({
                    "path": h.path.to_string_lossy(),
                    "relative": h.relative.to_string_lossy(),
                    "page": h.page + 1,
                    "text": h.text,
                    "before": h.before,
                    "after": h.after,
                })
            })
            .collect();
        let files: Vec<Value> = report
            .files
            .iter()
            .map(|f| {
                let path = f.path.to_string_lossy();
                match &f.status {
                    FileStatus::Searched { pages, hits, unreadable_pages } => {
                        json!({ "path": path, "status": "searched", "pages": pages, "hits": hits, "unreadable_pages": unreadable_pages })
                    }
                    FileStatus::NoText { pages } => json!({ "path": path, "status": "no_text", "pages": pages }),
                    FileStatus::Skipped(why) => json!({ "path": path, "status": "skipped", "reason": why }),
                    FileStatus::Failed(why) => json!({ "path": path, "status": "failed", "reason": why }),
                }
            })
            .collect();
        let mut out = json!({
            "folder": folder.to_string_lossy(),
            "query": options.query,
            "count": hits.len(),
            "files_with_hits": report.files_with_hits(),
            "searched": report.searched,
            "no_text": report.no_text,
            "skipped": report.skipped,
            "failed": report.failed,
            "truncated": report.truncated,
            "hits": hits,
            "files": files,
        });
        if report.no_text > 0 {
            out["hint"] = json!("files with no text are scans without a text layer: make them searchable with ocr_folder, then search again");
        }
        Ok(out)
    }
}
