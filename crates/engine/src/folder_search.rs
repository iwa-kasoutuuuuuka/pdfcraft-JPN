//! Search all PDFs in a folder: every match of a word or phrase in the page text of the PDFs in a
//! folder (and, when asked, its subfolders), with the file, the page and the text around it.
//!
//! Matching is the find bar's: case-insensitive unless asked, whole words when asked, and with
//! Japanese notation variants ignored when asked (full-width and half-width forms, hiragana and
//! katakana, old and new kanji; see `pdfcraft_render::text::japanese`).
//!
//! The run is bounded and safe by construction:
//!
//! * Discovery is [`crate::ocr_folder::discover_within`]: it finishes before the first file is
//!   read, refuses a folder with too many PDFs or too many bytes with an error that says what to
//!   do, never follows links and descends at most [`crate::ocr_folder::MAX_DEPTH`] levels.
//! * Files are only read. One file at a time is held in memory, and one larger than
//!   [`SearchOptions::max_file_bytes`] is not read at all.
//! * One file's failure never stops the run: a damaged file is reported as failed, a
//!   password-protected one as skipped, and the search goes on. A file whose pages hold no text (a
//!   scan without OCR) is counted apart, so the caller can suggest OCR a folder.
//! * The results stop at [`SearchOptions::max_results`]; the report says when they were cut.
//! * `progress` is asked before each file and between pages, and stops the run when it says so.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use pdfcraft_render::{OpenError, PageRenderer, PageText, RenderConfig, RenderRequest, RequestKind};

use crate::ocr_folder;

/// Results a search returns unless asked for fewer.
pub const DEFAULT_RESULTS: usize = 1000;
/// Most results one search returns.
pub const MAX_RESULTS: usize = 10_000;
/// Longest query, in characters.
pub const MAX_QUERY_CHARS: usize = 1000;
/// Glyphs of context taken on each side of a match.
pub const CONTEXT_GLYPHS: usize = 30;
/// Most characters kept of the context on each side, and of the matched text.
pub const MAX_SNIPPET_CHARS: usize = 120;

/// What to search for, and where.
#[derive(Clone, Debug)]
pub struct SearchOptions {
    pub folder: PathBuf,
    pub query: String,
    /// Also search the PDFs of subfolders.
    pub recursive: bool,
    pub case_sensitive: bool,
    pub whole_words: bool,
    /// Ignore Japanese notation variants (width, hiragana and katakana, old and new kanji).
    pub ignore_variants: bool,
    pub max_results: usize,
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
}

impl SearchOptions {
    /// A search for `query` in `folder` with the usual limits, Japanese variants ignored.
    pub fn new(folder: impl Into<PathBuf>, query: impl Into<String>) -> Self {
        SearchOptions {
            folder: folder.into(),
            query: query.into(),
            recursive: false,
            case_sensitive: false,
            whole_words: false,
            ignore_variants: true,
            max_results: DEFAULT_RESULTS,
            max_files: ocr_folder::MAX_FILES,
            max_file_bytes: ocr_folder::MAX_FILE_BYTES,
            max_total_bytes: ocr_folder::MAX_TOTAL_BYTES,
        }
    }
}

/// One match.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub path: PathBuf,
    /// The path below the searched folder.
    pub relative: PathBuf,
    /// 0-based page index.
    pub page: usize,
    /// The text before the match on the page, on one line.
    pub before: String,
    /// The matched text as the page has it.
    pub text: String,
    /// The text after the match on the page, on one line.
    pub after: String,
}

/// How one file ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileStatus {
    /// Searched: its pages, matches, and the pages whose text could not be read.
    Searched { pages: usize, hits: usize, unreadable_pages: usize },
    /// Read, but no page holds any text (a scan without a text layer).
    NoText { pages: usize },
    /// Left alone, and why (password protected, stopped).
    Skipped(String),
    /// Could not be read, and why.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileReport {
    pub path: PathBuf,
    pub relative: PathBuf,
    pub status: FileStatus,
}

/// A search's outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SearchReport {
    pub hits: Vec<Hit>,
    pub files: Vec<FileReport>,
    /// Files whose text was searched (with or without matches).
    pub searched: usize,
    /// Files read with no text on any page.
    pub no_text: usize,
    pub skipped: usize,
    pub failed: usize,
    /// The results stopped at the limit: there may be more matches.
    pub truncated: bool,
    /// The search was stopped before every file was searched; the rest are not listed.
    pub cancelled: bool,
}

impl SearchReport {
    fn push(&mut self, path: PathBuf, relative: PathBuf, status: FileStatus) {
        match &status {
            FileStatus::Searched { .. } => self.searched += 1,
            FileStatus::NoText { .. } => self.no_text += 1,
            FileStatus::Skipped(_) => self.skipped += 1,
            FileStatus::Failed(_) => self.failed += 1,
        }
        self.files.push(FileReport { path, relative, status });
    }

    /// The files that hold at least one match.
    pub fn files_with_hits(&self) -> usize {
        self.files.iter().filter(|f| matches!(f.status, FileStatus::Searched { hits, .. } if hits > 0)).count()
    }
}

/// What a search reports while it works.
#[derive(Clone, Debug)]
pub struct Progress<'a> {
    /// Files finished.
    pub done: usize,
    pub total: usize,
    /// The file being searched now.
    pub current: &'a Path,
    /// Matches found so far.
    pub hits: usize,
}

/// The first reason the search as asked cannot start, checked before anything is read.
fn check(options: &SearchOptions) -> Result<(), String> {
    if options.query.trim().is_empty() {
        return Err("the search text is empty: give a word or phrase to search for".into());
    }
    if options.query.chars().count() > MAX_QUERY_CHARS {
        return Err(format!("the search text is longer than {MAX_QUERY_CHARS} characters"));
    }
    if options.max_results == 0 {
        return Err("max_results must be at least 1".into());
    }
    Ok(())
}

/// Search every PDF of the folder.
///
/// `progress` is called before each file and between its pages, and returns `false` to stop (the
/// report says `cancelled`). Returns an error only when the search cannot start; per-file problems
/// are in the report.
pub fn search(options: &SearchOptions, mut progress: impl FnMut(Progress<'_>) -> bool) -> Result<SearchReport, String> {
    check(options)?;
    let max_results = options.max_results.min(MAX_RESULTS);
    let files = ocr_folder::discover_within(&options.folder, options.recursive, None, options.max_files, options.max_total_bytes)?;
    let total = files.len();
    let mut report = SearchReport::default();
    for (i, found) in files.iter().enumerate() {
        let hits_so_far = report.hits.len();
        if !progress(Progress { done: i, total, current: &found.path, hits: hits_so_far }) {
            report.cancelled = true;
            break;
        }
        let mut stopped = false;
        let mut keep_going = || {
            let go = progress(Progress { done: i, total, current: &found.path, hits: hits_so_far });
            stopped |= !go;
            go
        };
        let room = max_results.saturating_sub(report.hits.len());
        // Guarded: a panic in a decoder fails this file, not the search.
        let outcome = crate::guard(|| one(options, found, room, &mut keep_going));
        let (status, hits) = match outcome {
            Ok(r) => r,
            Err(panic) => (FileStatus::Failed(format!("internal error: {panic}")), Vec::new()),
        };
        // A stopped file keeps the matches it found: they are real.
        let full = hits.len() >= room;
        report.hits.extend(hits);
        if stopped {
            report.push(found.path.clone(), found.relative.clone(), FileStatus::Skipped("stopped before it was finished".into()));
            report.cancelled = true;
            break;
        }
        report.push(found.path.clone(), found.relative.clone(), status);
        if full {
            report.truncated = true;
            break;
        }
    }
    progress(Progress { done: report.files.len(), total, current: Path::new(""), hits: report.hits.len() });
    Ok(report)
}

/// Search one file for at most `room` matches. With `room` matches found it stops early; the
/// caller then marks the report truncated.
fn one(options: &SearchOptions, found: &ocr_folder::Found, room: usize, keep_going: &mut impl FnMut() -> bool) -> (FileStatus, Vec<Hit>) {
    if found.bytes > options.max_file_bytes {
        let why = format!("{} MiB is more than the {} MiB one file may be", found.bytes / (1024 * 1024), options.max_file_bytes / (1024 * 1024));
        return (FileStatus::Failed(why), Vec::new());
    }
    let bytes = match std::fs::read(&found.path) {
        Ok(b) => Arc::new(b),
        Err(e) => return (FileStatus::Failed(e.to_string()), Vec::new()),
    };
    let pages = match pdfcraft_render::inspect(bytes.clone(), None) {
        Ok(info) => info.pages.len(),
        Err(OpenError::NeedsPassword | OpenError::WrongPassword) => {
            return (FileStatus::Skipped("password protected: open it to search it".into()), Vec::new());
        }
        Err(e) => return (FileStatus::Failed(e.to_string()), Vec::new()),
    };
    let mut renderer = PageRenderer::new(bytes, RenderConfig::default());
    let mut hits = Vec::new();
    let mut unreadable_pages = 0usize;
    let mut with_text = 0usize;
    for page in 0..pages {
        if hits.len() >= room || !keep_going() {
            break;
        }
        let r = renderer.render(RenderRequest { page, kind: RequestKind::Text, scale: 1.0, ..Default::default() });
        let text = match (r.error, r.text) {
            (None, Some(text)) => text,
            _ => {
                unreadable_pages += 1;
                continue;
            }
        };
        if text.glyphs.iter().any(|g| !g.text.trim().is_empty()) {
            with_text += 1;
        }
        let limit = room.saturating_sub(hits.len());
        for range in text.find_opts_japanese(&options.query, options.case_sensitive, options.whole_words, options.ignore_variants, limit) {
            hits.push(hit_of(found, page, &text, range));
        }
    }
    let status = if with_text == 0 && unreadable_pages == 0 && pages > 0 {
        FileStatus::NoText { pages }
    } else if with_text == 0 && unreadable_pages == pages && pages > 0 {
        FileStatus::Failed("no page could be read".into())
    } else {
        FileStatus::Searched { pages, hits: hits.len(), unreadable_pages }
    };
    (status, hits)
}

/// `s` on one line (runs of white space as one space), cut to at most `max` characters; `from_end`
/// keeps the end instead of the start (the text just before a match).
fn snippet(s: &str, max: usize, from_end: bool) -> String {
    let flat = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let n = flat.chars().count();
    if n <= max {
        flat
    } else if from_end {
        flat.chars().skip(n - max).collect()
    } else {
        flat.chars().take(max).collect()
    }
}

fn hit_of(found: &ocr_folder::Found, page: usize, text: &PageText, range: std::ops::Range<usize>) -> Hit {
    let n = text.glyphs.len();
    let start = range.start.min(n);
    let end = range.end.min(n).max(start);
    let before = text.text_of(start.saturating_sub(CONTEXT_GLYPHS)..start);
    let after = text.text_of(end..end.saturating_add(CONTEXT_GLYPHS).min(n));
    // A space between the context and the match where the page has a word or line break.
    // (A space glyph of its own ends up at the edge of the context text.)
    let gap_before = before.ends_with(char::is_whitespace)
        || (start > 0 && (text.space_before.get(start).copied().unwrap_or(false) || text.line_of.get(start) != text.line_of.get(start - 1)));
    let gap_after = after.starts_with(char::is_whitespace)
        || (end > 0 && end < n && (text.space_before.get(end).copied().unwrap_or(false) || text.line_of.get(end) != text.line_of.get(end - 1)));
    let mut before = snippet(&before, MAX_SNIPPET_CHARS, true);
    let mut after = snippet(&after, MAX_SNIPPET_CHARS, false);
    if gap_before && !before.is_empty() {
        before.push(' ');
    }
    if gap_after && !after.is_empty() {
        after.insert(0, ' ');
    }
    Hit {
        path: found.path.clone(),
        relative: found.relative.clone(),
        page,
        before,
        text: snippet(&text.text_of(start..end), MAX_SNIPPET_CHARS, false),
        after,
    }
}

#[cfg(test)]
mod tests;
