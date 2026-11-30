//! `pdfcraft-cli models`: what the optional PP-OCRv5 models are and whether they are installed,
//! and `models fetch`, which downloads them. Typing `fetch` is the only thing here that
//! connects to the network. It is a command of its own, not an automation tool, so neither
//! `run` scripts nor MCP tools can start a download.

use std::io::Write as _;
use std::path::PathBuf;

use pdfcraft_engine::ocr::ppocr_install::{self, ModelFile};

use super::options::{MODELS_OPTIONS, flag, positional, validate_options};
use super::{CliError, stdout_line};

pub(super) fn run(args: &[String]) -> Result<(), CliError> {
    validate_options("models", args, MODELS_OPTIONS)?;
    let files = ppocr_install::files();
    let root = flag(args, "--dir").map(PathBuf::from).or_else(ppocr_install::user_dir);
    match positional(args, MODELS_OPTIONS).as_slice() {
        [] => status(&files, root),
        ["fetch"] => fetch(&files, root.ok_or("models fetch: there is no per-user folder here; pass --dir DIR")?),
        other => Err(format!("models: unexpected {:?} (only `fetch` is allowed, or nothing)", other.join(" ")).into()),
    }
}

fn status(files: &[ModelFile], root: Option<PathBuf>) -> Result<(), CliError> {
    let found = pdfcraft_engine::ocr::ppocr_models_dir();
    let document = serde_json::json!({
        "installed": found.is_some(),
        "found_in": found,
        "download_dir": root.map(|r| ppocr_install::installed_dir(&r)),
        "author": ppocr_install::AUTHOR,
        "licence": ppocr_install::LICENCE,
        "licence_url": ppocr_install::LICENCE_URL,
        "total_bytes": ppocr_install::total_size(files),
        "files": files.iter().map(|f| serde_json::json!({ "name": f.name, "url": f.url, "bytes": f.size, "sha256": f.sha256 })).collect::<Vec<_>>(),
    });
    stdout_line(format_args!("{}", serde_json::to_string_pretty(&document).unwrap_or_default()))
}

fn fetch(files: &[ModelFile], root: PathBuf) -> Result<(), CliError> {
    // Standard error is for people; a closed one never stops the download.
    let say = |line: String| {
        let _ = writeln!(std::io::stderr().lock(), "pdfcraft-cli: {line}");
    };
    let mb = |bytes: u64| format!("{:.1}", bytes as f64 / 1e6);
    say(format!("PP-OCRv5 models, {} MB, {}, by {}", mb(ppocr_install::total_size(files)), ppocr_install::LICENCE, ppocr_install::AUTHOR));
    for f in files {
        say(format!("  {} ({} MB)", f.url, mb(f.size)));
    }
    let fetcher = pdfcraft_platform::model_fetch::HttpFetch::new()?;
    let mut last = None;
    let dir = ppocr_install::install(&root, files, &fetcher, &mut |done, total| {
        let tenth = done.saturating_mul(10).checked_div(total).unwrap_or(0);
        if last != Some(tenth) {
            last = Some(tenth);
            say(format!("{} of {} MB", mb(done), mb(total)));
        }
        true
    })
    .map_err(|e| format!("models fetch: {e}"))?;
    stdout_line(format_args!("{}", dir.display()))
}
