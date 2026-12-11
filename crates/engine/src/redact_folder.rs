//! Protect ▸ Redact a folder: find personal information as written in Japan ([`crate::pii_ja`]) in
//! every PDF of a folder, report it, and redact only what the person confirmed, into copies.
//!
//! Two stages, so nothing is removed that nobody looked at:
//!
//! 1. [`scan`] reads each file and reports every hit (file, page, category, the value) with an id.
//!    It changes nothing. [`report_csv`] turns the report into a CSV that is safe to open in a
//!    spreadsheet; the values are masked unless asked otherwise.
//! 2. [`apply`] takes the ids of the confirmed hits and writes a redacted **copy** of each file
//!    into another folder, under the same name and subfolders. The originals are never written;
//!    a copy never replaces a file that exists. Each copy is checked before it is written: it must
//!    reopen with the same pages and no marks left, pass the redaction audit
//!    ([`crate::Document::audit_redactions`]) with no finding, hold the removed text nowhere else
//!    the redaction leaves alone (bookmarks, attachments, comments, XMP), and no longer show the
//!    confirmed values on their pages. A copy that fails any check is not written, and the file is
//!    reported as failed.
//!
//! Only text the PDF holds is searched: text inside images, and text that OCR misread, is not
//! found ([`NOT_DETECTED`]). Pages without any text are counted so the person can recognise them.
//!
//! Discovery and its limits are [`crate::ocr_folder::discover`]'s: links are never followed, and a
//! folder with too many PDFs or bytes is refused before anything is read. A hit id names the file's
//! content (a SHA-256 prefix), so a file that changed between the scan and the redaction is
//! refused instead of being redacted where its old text was.

use std::collections::BTreeMap;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use pdfcraft_render::{PageRenderer, PageText, RenderConfig, RenderRequest, RequestKind};
use sha2::{Digest, Sha256};

use crate::ocr::OcrSettings;
use crate::ocr_folder::{self, FolderOptions, Found, Progress};
use crate::pii_ja::{PII_CATEGORIES, PII_DEFAULT_CATEGORIES, PiiCategory, find_pii};
use crate::{Edit, NewAnnotation, Session, Shape, Style};

/// Most hits one scan reports. The files after the limit is reached are listed as not searched.
pub const MAX_HITS: usize = 100_000;

/// What the scan cannot find. Shown with every report, in the interface and in the CSV.
pub const NOT_DETECTED: &str =
    "Only text the PDF already holds is searched. Text inside images, and text that OCR misread, is not detected: check those pages yourself.";

/// Said in the CSV when the values in it are masked.
pub const MASKED_NOTE: &str = "The values are masked: only their last two characters are shown.";

/// Hex digits of the file's SHA-256 a hit id carries.
const ID_HASH: usize = 16;

/// What to search.
#[derive(Clone, Debug)]
pub struct RedactFolderOptions {
    pub folder: PathBuf,
    /// Also take the PDFs of subfolders.
    pub recursive: bool,
    pub categories: Vec<PiiCategory>,
    pub max_files: usize,
    pub max_file_bytes: u64,
    pub max_total_bytes: u64,
    /// A folder inside `folder` whose contents are left out (where earlier copies were written).
    pub skip: Option<PathBuf>,
}

impl RedactFolderOptions {
    pub fn new(folder: impl Into<PathBuf>) -> Self {
        RedactFolderOptions {
            folder: folder.into(),
            recursive: false,
            categories: PII_DEFAULT_CATEGORIES.to_vec(),
            max_files: ocr_folder::MAX_FILES,
            max_file_bytes: ocr_folder::MAX_FILE_BYTES,
            max_total_bytes: ocr_folder::MAX_TOTAL_BYTES,
            skip: None,
        }
    }

    /// The limits as discovery takes them.
    fn discovery(&self) -> FolderOptions {
        let mut o = FolderOptions::new(&self.folder, OcrSettings::default());
        o.max_files = self.max_files;
        o.max_file_bytes = self.max_file_bytes;
        o.max_total_bytes = self.max_total_bytes;
        o
    }
}

/// One piece of personal information found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    /// What [`apply`] takes to redact it.
    pub id: String,
    /// 0-based page.
    pub page: usize,
    pub category: PiiCategory,
    /// The text as written on the page.
    pub text: String,
}

/// How one file's scan ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ScanStatus {
    Scanned {
        pages: usize,
        hits: Vec<Hit>,
        /// 0-based pages with no text at all (scanned images): nothing on them was searched.
        pages_without_text: Vec<usize>,
        /// 0-based pages whose text was cut at the reader's limits, so a hit may be missing.
        incomplete_pages: Vec<usize>,
    },
    /// Left alone, and why.
    Skipped(String),
    /// Could not be read, and why.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanFile {
    pub path: PathBuf,
    /// The path below the folder.
    pub relative: PathBuf,
    pub status: ScanStatus,
}

impl ScanFile {
    pub fn hits(&self) -> &[Hit] {
        match &self.status {
            ScanStatus::Scanned { hits, .. } => hits,
            _ => &[],
        }
    }
}

/// A scan's outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ScanReport {
    pub folder: PathBuf,
    pub files: Vec<ScanFile>,
    pub hits: usize,
    pub scanned: usize,
    pub skipped: usize,
    pub failed: usize,
    /// Pages without text, over every file.
    pub pages_without_text: usize,
    /// [`MAX_HITS`] was reached: the later files were not searched.
    pub hit_limit: bool,
    /// The scan was stopped before every file was read; the rest are not listed.
    pub cancelled: bool,
}

impl ScanReport {
    fn push(&mut self, file: ScanFile) {
        match &file.status {
            ScanStatus::Scanned { hits, pages_without_text, .. } => {
                self.scanned += 1;
                self.hits = self.hits.saturating_add(hits.len());
                self.pages_without_text = self.pages_without_text.saturating_add(pages_without_text.len());
            }
            ScanStatus::Skipped(_) => self.skipped += 1,
            ScanStatus::Failed(_) => self.failed += 1,
        }
        self.files.push(file);
    }

    /// Every hit's id, in report order.
    pub fn ids(&self) -> impl Iterator<Item = &str> {
        self.files.iter().flat_map(|f| f.hits().iter().map(|h| h.id.as_str()))
    }
}

/// The relative path as it goes into an id and the report: its parts joined with `/`. `None` when a
/// part is not valid text.
fn relative_text(relative: &Path) -> Option<String> {
    let parts: Option<Vec<&str>> = relative.components().map(|c| c.as_os_str().to_str()).collect();
    parts.map(|p| p.join("/"))
}

fn sha_prefix(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().take(ID_HASH / 2).map(|b| format!("{b:02x}")).collect()
}

fn hit_id(relative: &str, page: usize, glyphs: &Range<usize>, category: PiiCategory, sha: &str) -> String {
    format!("{relative}#{}:{}-{}:{}@{sha}", page.saturating_add(1), glyphs.start, glyphs.end, category.id())
}

/// A hit id taken apart.
#[derive(Clone, Debug, PartialEq, Eq)]
struct HitRef {
    relative: String,
    page: usize,
    glyphs: Range<usize>,
    category: PiiCategory,
    sha: String,
}

fn parse_id(id: &str) -> Option<HitRef> {
    let (relative, rest) = id.rsplit_once('#')?;
    let (place, sha) = rest.split_once('@')?;
    let mut parts = place.split(':');
    let page: usize = parts.next()?.parse().ok()?;
    let (start, end) = parts.next()?.split_once('-')?;
    let category = PiiCategory::from_id(parts.next()?)?;
    if parts.next().is_some() || page == 0 || sha.len() != ID_HASH || !sha.bytes().all(|b| b.is_ascii_hexdigit()) || relative.is_empty() {
        return None;
    }
    let (start, end): (usize, usize) = (start.parse().ok()?, end.parse().ok()?);
    (start < end).then(|| HitRef { relative: relative.to_string(), page: page - 1, glyphs: start..end, category, sha: sha.to_string() })
}

/// The parts of an id's relative path, refused when one could leave the folder or name a drive.
fn safe_parts(relative: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = relative.split('/').collect();
    let ok = parts.iter().all(|p| !p.is_empty() && *p != "." && *p != ".." && !p.contains(['\\', ':']) && !p.chars().any(char::is_control));
    ok.then_some(parts)
}

fn is_link(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| {
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            m.file_attributes() & 0x400 != 0
        }
        #[cfg(not(windows))]
        {
            m.file_type().is_symlink()
        }
    })
}

fn is_password_error(why: &str) -> bool {
    let w = why.to_lowercase();
    w.contains("password") || w.contains("encrypt")
}

/// The text of page `page`, as the scan and the check read it.
fn page_text(renderer: &mut PageRenderer, page: usize) -> Result<Arc<PageText>, String> {
    let r = renderer.render(RenderRequest { page, kind: RequestKind::Text, scale: 1.0, ..Default::default() });
    match r.text {
        Some(t) => Ok(t),
        None => Err(r.error.unwrap_or_else(|| "no text layer".into())),
    }
}

/// Find the personal information of `options.categories` in every PDF of the folder. Changes
/// nothing. `progress` is called before each file (and between pages) and returns `false` to
/// stop. Returns an error only when the scan cannot start; per-file problems are in the report.
pub fn scan(options: &RedactFolderOptions, mut progress: impl FnMut(Progress<'_>) -> bool) -> Result<ScanReport, String> {
    if options.categories.is_empty() {
        return Err("choose at least one kind of personal information".into());
    }
    let files = ocr_folder::discover(&options.folder, options.recursive, options.skip.as_deref(), &options.discovery())?;
    let total = files.len();
    let mut report = ScanReport { folder: options.folder.clone(), ..ScanReport::default() };
    for (i, found) in files.iter().enumerate() {
        if !progress(Progress { done: i, total, current: &found.path }) {
            report.cancelled = true;
            break;
        }
        let file = |status| ScanFile { path: found.path.clone(), relative: found.relative.clone(), status };
        let room = MAX_HITS.saturating_sub(report.hits);
        if room == 0 {
            report.hit_limit = true;
            report.push(file(ScanStatus::Skipped("not searched: the report reached its limit of hits; choose a smaller folder".into())));
            continue;
        }
        let mut stopped = false;
        let mut keep_going = || {
            let go = progress(Progress { done: i, total, current: &found.path });
            stopped |= !go;
            go
        };
        let outcome = crate::guard(|| scan_one(options, found, room, &mut keep_going));
        if stopped {
            report.push(file(ScanStatus::Skipped("stopped before it was finished".into())));
            report.cancelled = true;
            break;
        }
        let status = match outcome {
            Ok((status, cut)) => {
                report.hit_limit |= cut;
                status
            }
            Err(panic) => ScanStatus::Failed(format!("internal error: {panic}")),
        };
        report.push(file(status));
    }
    progress(Progress { done: report.files.len(), total, current: Path::new("") });
    Ok(report)
}

/// One file's scan, and whether its hits were cut at `room`.
fn scan_one(options: &RedactFolderOptions, found: &Found, room: usize, keep_going: &mut impl FnMut() -> bool) -> (ScanStatus, bool) {
    use ScanStatus::{Failed, Skipped};
    if found.bytes > options.max_file_bytes {
        return (Failed("the file is larger than one file may be".into()), false);
    }
    let Some(relative) = relative_text(&found.relative) else { return (Failed("the file name is not valid text".into()), false) };
    let bytes = match std::fs::read(&found.path) {
        Ok(b) => Arc::new(b),
        Err(e) => return (Failed(format!("the file could not be read: {e}")), false),
    };
    let sha = sha_prefix(&bytes);
    let info = match pdfcraft_render::inspect(bytes.clone(), None) {
        Ok(info) => info,
        Err(e @ (pdfcraft_render::OpenError::NeedsPassword | pdfcraft_render::OpenError::WrongPassword)) => {
            return (Skipped(format!("password protected: {e}")), false);
        }
        Err(e) if is_password_error(&e.to_string()) => return (Skipped(format!("password protected: {e}")), false),
        Err(e) => return (Failed(e.to_string()), false),
    };
    let pages = info.pages.len();
    let mut renderer = PageRenderer::new(bytes, RenderConfig::default());
    let (mut hits, mut pages_without_text, mut incomplete_pages) = (Vec::new(), Vec::new(), Vec::new());
    let mut cut = false;
    for page in 0..pages {
        if page > 0 && !keep_going() {
            break;
        }
        let text = match page_text(&mut renderer, page) {
            Ok(t) => t,
            Err(_) => {
                pages_without_text.push(page);
                continue;
            }
        };
        if text.is_empty() {
            pages_without_text.push(page);
            continue;
        }
        if text.truncated {
            incomplete_pages.push(page);
        }
        for (category, glyphs) in find_pii(&text, &options.categories) {
            if hits.len() >= room {
                cut = true;
                break;
            }
            let id = hit_id(&relative, page, &glyphs, category, &sha);
            hits.push(Hit { id, page, category, text: text.text_of(glyphs) });
        }
        if cut {
            break;
        }
    }
    (ScanStatus::Scanned { pages, hits, pages_without_text, incomplete_pages }, cut)
}

/// `text` with every letter, digit and kanji but the last two shown as `*`; separators (spaces,
/// hyphens, brackets, `@`, `.`, `〒`) are kept so the shape of the value can be recognised. A
/// value of four characters or fewer is masked whole.
pub fn mask(text: &str) -> String {
    let maskable = |c: char| c.is_alphanumeric();
    let count = text.chars().filter(|c| maskable(*c)).count();
    let keep = if count > 4 { 2 } else { 0 };
    let mut seen = 0usize;
    text.chars()
        .map(|c| {
            if !maskable(c) {
                return if c.is_whitespace() { ' ' } else { c };
            }
            seen += 1;
            if seen > count.saturating_sub(keep) { c } else { '*' }
        })
        .collect()
}

/// The words of the CSV report, so the interface can give them in its own language.
#[derive(Clone, Debug)]
pub struct CsvLabels {
    pub notice: String,
    pub masked: String,
    /// File, page, category, value, id, remarks.
    pub headers: [String; 6],
    /// In the order of [`PII_CATEGORIES`].
    pub categories: [String; 5],
    pub no_text: String,
    pub incomplete: String,
    pub skipped: String,
    pub failed: String,
    pub stopped: String,
    pub hit_limit: String,
}

impl Default for CsvLabels {
    fn default() -> Self {
        CsvLabels {
            notice: NOT_DETECTED.into(),
            masked: MASKED_NOTE.into(),
            headers: ["File", "Page", "Category", "Value", "Id", "Remarks"].map(String::from),
            categories: PII_CATEGORIES.map(|c| c.label().to_string()),
            no_text: "No text on these pages (scanned images?): personal information on them is not detected. Run OCR a folder first.".into(),
            incomplete: "The text of these pages was too large to read whole: a hit may be missing.".into(),
            skipped: "Skipped".into(),
            failed: "Failed".into(),
            stopped: "The scan was stopped: later files were not searched.".into(),
            hit_limit: "The report reached its limit of hits: later files were not searched.".into(),
        }
    }
}

/// Page numbers (1-based), at most 50 of them.
fn page_list(pages: &[usize]) -> String {
    let mut shown: Vec<String> = pages.iter().take(50).map(|p| p.saturating_add(1).to_string()).collect();
    if pages.len() > 50 {
        shown.push("…".into());
    }
    shown.join(" ")
}

/// The report as CSV for a spreadsheet: a UTF-8 byte order mark, CRLF line ends, fields quoted
/// where needed, and fields a spreadsheet would run as a formula defused
/// ([`crate::table_csv::csv_field`]). It starts with what the scan cannot detect. The values are
/// masked ([`mask`]) unless `show_values`; a shown value of digits alone starts with `'` so its
/// leading zero survives.
pub fn report_csv(report: &ScanReport, show_values: bool, labels: &CsvLabels) -> Vec<u8> {
    use crate::table_csv::csv_field;
    let mut out = String::from("\u{feff}");
    let mut row = |fields: &[&str]| {
        let line: Vec<String> = fields.iter().map(|f| csv_field(f)).collect();
        out.push_str(&line.join(","));
        out.push_str("\r\n");
    };
    row(&[&labels.notice]);
    if !show_values {
        row(&[&labels.masked]);
    }
    if report.cancelled {
        row(&[&labels.stopped]);
    }
    if report.hit_limit {
        row(&[&labels.hit_limit]);
    }
    row(&[]);
    let headers: Vec<&str> = labels.headers.iter().map(String::as_str).collect();
    row(&headers);
    let category = |c: PiiCategory| PII_CATEGORIES.iter().position(|k| *k == c).and_then(|i| labels.categories.get(i)).map_or(c.id(), String::as_str);
    for f in &report.files {
        let name = relative_text(&f.relative).unwrap_or_else(|| f.relative.to_string_lossy().into_owned());
        match &f.status {
            ScanStatus::Scanned { hits, pages_without_text, incomplete_pages, .. } => {
                for h in hits {
                    let value = if show_values {
                        if !h.text.is_empty() && h.text.chars().all(|c| c.is_ascii_digit()) { format!("'{}", h.text) } else { h.text.clone() }
                    } else {
                        mask(&h.text)
                    };
                    row(&[&name, &h.page.saturating_add(1).to_string(), category(h.category), &value, &h.id, ""]);
                }
                if !pages_without_text.is_empty() {
                    row(&[&name, &page_list(pages_without_text), "", "", "", &labels.no_text]);
                }
                if !incomplete_pages.is_empty() {
                    row(&[&name, &page_list(incomplete_pages), "", "", "", &labels.incomplete]);
                }
            }
            ScanStatus::Skipped(why) => row(&[&name, "", "", "", "", &format!("{}: {why}", labels.skipped)]),
            ScanStatus::Failed(why) => row(&[&name, "", "", "", "", &format!("{}: {why}", labels.failed)]),
        }
    }
    out.into_bytes()
}

/// How one file's redaction ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ApplyStatus {
    /// A redacted, checked copy was written to `output`.
    Redacted { output: PathBuf, applied: usize },
    /// Left alone, and why.
    Skipped(String),
    /// No copy was written, and why.
    Failed(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyFile {
    pub path: PathBuf,
    pub relative: String,
    pub status: ApplyStatus,
}

/// A redaction run's outcome.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplyReport {
    pub files: Vec<ApplyFile>,
    pub redacted: usize,
    pub skipped: usize,
    pub failed: usize,
    /// Hits redacted, over every file.
    pub applied: usize,
    /// The run was stopped before every file was taken; the rest are not listed.
    pub cancelled: bool,
}

impl ApplyReport {
    fn push(&mut self, file: ApplyFile) {
        match &file.status {
            ApplyStatus::Redacted { applied, .. } => {
                self.redacted += 1;
                self.applied = self.applied.saturating_add(*applied);
            }
            ApplyStatus::Skipped(_) => self.skipped += 1,
            ApplyStatus::Failed(_) => self.failed += 1,
        }
        self.files.push(file);
    }
}

/// Whether two paths name the same thing (resolved when both exist, as written otherwise).
fn same_path(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// Redact the `confirmed` hits (ids from [`scan`]) into copies under `output_dir`, keeping each
/// file's name and subfolders, and check every copy before it is written (see the module
/// documentation). `write(path, bytes)` publishes a copy (atomically; the caller makes the
/// folders); it is never called for a path that exists. `progress` is called before each file and
/// returns `false` to stop. Returns an error only when the run cannot start: no ids, an id that
/// is not one, or an output folder that is the source folder.
pub fn apply(
    options: &RedactFolderOptions,
    output_dir: &Path,
    confirmed: &[String],
    mut write: impl FnMut(&Path, &[u8]) -> Result<(), String>,
    mut progress: impl FnMut(Progress<'_>) -> bool,
) -> Result<ApplyReport, String> {
    if confirmed.is_empty() {
        return Err("no hits were confirmed, so nothing was redacted".into());
    }
    if same_path(output_dir, &options.folder) {
        return Err("choose another folder for the redacted copies: the originals are never changed".into());
    }
    let mut by_file: BTreeMap<String, Vec<HitRef>> = BTreeMap::new();
    for id in confirmed {
        let hit = parse_id(id).ok_or_else(|| format!("{id:?} is not a hit id from the scan"))?;
        if safe_parts(&hit.relative).is_none() {
            return Err(format!("{id:?} names a file outside the folder"));
        }
        let list = by_file.entry(hit.relative.clone()).or_default();
        if !list.contains(&hit) {
            list.push(hit);
        }
    }
    let total = by_file.len();
    let mut report = ApplyReport::default();
    for (i, (relative, hits)) in by_file.iter().enumerate() {
        let parts = safe_parts(relative).unwrap_or_default();
        let source = parts.iter().fold(options.folder.clone(), |p, part| p.join(part));
        if !progress(Progress { done: i, total, current: &source }) {
            report.cancelled = true;
            break;
        }
        let status = crate::guard(|| apply_one(options, output_dir, &parts, &source, hits, &mut write))
            .unwrap_or_else(|panic| ApplyStatus::Failed(format!("internal error: {panic}")));
        report.push(ApplyFile { path: source, relative: relative.clone(), status });
    }
    progress(Progress { done: report.files.len(), total, current: Path::new("") });
    Ok(report)
}

fn apply_one(
    options: &RedactFolderOptions,
    output_dir: &Path,
    parts: &[&str],
    source: &Path,
    hits: &[HitRef],
    write: &mut impl FnMut(&Path, &[u8]) -> Result<(), String>,
) -> ApplyStatus {
    use ApplyStatus::{Failed, Skipped};
    // Discovery never follows a link; neither does this, at any level.
    let mut walked = options.folder.clone();
    for part in parts {
        walked.push(part);
        if is_link(&walked) {
            return Failed("the path goes through a link, which is not followed".into());
        }
    }
    let meta = match std::fs::metadata(source) {
        Ok(m) if m.is_file() => m,
        _ => return Failed("the file is no longer there".into()),
    };
    if meta.len() > options.max_file_bytes {
        return Failed("the file is larger than one file may be".into());
    }
    let target = parts.iter().fold(output_dir.to_path_buf(), |p, part| p.join(part));
    if same_path(&target, source) {
        return Failed("the copy would replace the original".into());
    }
    if target.exists() {
        return Skipped("a file of that name is already in the output folder; it was left alone".into());
    }
    let bytes = match std::fs::read(source) {
        Ok(b) => Arc::new(b),
        Err(e) => return Failed(format!("the file could not be read: {e}")),
    };
    let sha = sha_prefix(&bytes);
    if hits.iter().any(|h| h.sha != sha) {
        return Failed("the file changed after the scan; scan the folder again".into());
    }
    let mut session = Session::new();
    let name = parts.last().copied().unwrap_or("file.pdf");
    let id = match session.open(name, None, bytes.clone(), None) {
        Ok(id) => id,
        Err(e) => return Failed(format!("the file could not be opened: {e}")),
    };
    let Some(doc) = session.get(id) else { return Failed("the file could not be opened".into()) };
    if !doc.allows_modification() {
        return Failed("the document does not allow changes".into());
    }
    let info = doc.info.clone();
    // Each confirmed hit found again, exactly where the scan found it.
    let mut renderer = PageRenderer::new(bytes.clone(), RenderConfig::default());
    let mut texts: BTreeMap<usize, Arc<PageText>> = BTreeMap::new();
    let mut marks: Vec<(usize, Vec<[f64; 8]>)> = Vec::new();
    let mut values: Vec<(usize, String)> = Vec::new();
    for hit in hits {
        let text = match texts.get(&hit.page) {
            Some(t) => t.clone(),
            None => match page_text(&mut renderer, hit.page) {
                Ok(t) => {
                    texts.insert(hit.page, t.clone());
                    t
                }
                Err(_) => return Failed("a confirmed hit is not on its page any more; scan the folder again".into()),
            },
        };
        if !find_pii(&text, &[hit.category]).iter().any(|(_, r)| *r == hit.glyphs) {
            return Failed("a confirmed hit is not on its page any more; scan the folder again".into());
        }
        let Some(page) = info.pages.get(hit.page) else { return Failed("a confirmed hit is not on its page any more; scan the folder again".into()) };
        let quads: Vec<[f64; 8]> = text.line_rects(hit.glyphs.clone()).into_iter().map(|r| page.view_rect_to_quad(r)).collect();
        if quads.is_empty() {
            return Failed("a confirmed hit has no place on the page to redact".into());
        }
        if !marks.iter().any(|m| m.0 == hit.page && m.1 == quads) {
            marks.push((hit.page, quads));
        }
        values.push((hit.page, squash(&text.text_of(hit.glyphs.clone()))));
    }
    // How often each confirmed value may still show on its page: as often as it showed before,
    // less the confirmed hits that held it (the same number left unconfirmed elsewhere stays).
    let mut expect: Vec<(usize, String, usize)> = Vec::new();
    for (page, value) in &values {
        if value.is_empty() || expect.iter().any(|e| e.0 == *page && e.1 == *value) {
            continue;
        }
        let before = texts.get(page).map_or(0, |t| squash(&t.plain_text()).matches(value.as_str()).count());
        let confirmed = values.iter().filter(|v| v.0 == *page && v.1 == *value).count();
        expect.push((*page, value.clone(), before.saturating_sub(confirmed)));
    }
    let edits: Vec<Edit> = marks
        .into_iter()
        .map(|(page, quads)| {
            let shape = Shape::Redact { quads, overlay: String::new(), look: Default::default() };
            Edit::AddAnnotation(NewAnnotation { page, style: Style::default_for(&shape), shape, contents: String::new(), author: String::new() })
        })
        .collect();
    if let Err(e) = session.apply(id, Edit::Batch { label: "Mark for redaction".into(), edits }) {
        return Failed(format!("the hits could not be marked: {e}"));
    }
    if let Err(e) = session.apply(id, Edit::ApplyRedactions { pages: None }) {
        return Failed(format!("the redaction could not be applied: {e}"));
    }
    let elsewhere = session.get(id).and_then(|d| d.redaction_elsewhere()).unwrap_or_default();
    if elsewhere.total() > 0 {
        return Failed(
            "not verified: the removed text may still be held in bookmarks, attachments, comments or metadata; redact this file in the app".into(),
        );
    }
    let redacted = match session.save_bytes(id) {
        Ok(b) => b,
        Err(e) => return Failed(format!("the copy could not be saved: {e}")),
    };
    if let Err(why) = verify(&redacted, info.pages.len(), &expect) {
        return Failed(why.into());
    }
    if let Err(why) = write(&target, &redacted) {
        return Failed(format!("the copy could not be written: {why}"));
    }
    // What is on the disk is what was checked.
    if std::fs::read(&target).ok().as_deref() != Some(redacted.as_slice()) {
        let _ = std::fs::remove_file(&target);
        return Failed("the copy on the disk differs from the checked one, so it was removed".into());
    }
    ApplyStatus::Redacted { output: target, applied: hits.len() }
}

/// `s` as the check compares it: notation folded (full-width forms, dash variants), whitespace
/// left out.
fn squash(s: &str) -> String {
    pdfcraft_render::text::japanese::fold_text(s).chars().filter(|c| !c.is_whitespace()).map(crate::pii_ja::dash).collect()
}

/// Check a redacted copy before it is written. The reasons are fixed so the interface can
/// translate them, and say nothing of the values.
fn verify(bytes: &Arc<Vec<u8>>, pages: usize, expect: &[(usize, String, usize)]) -> Result<(), &'static str> {
    let mut session = Session::new();
    let id = session.open("copy.pdf", None, bytes.clone(), None).map_err(|_| "not verified: the redacted copy does not open")?;
    let doc = session.get(id).ok_or("not verified: the redacted copy does not open")?;
    if doc.info.pages.len() != pages {
        return Err("not verified: the redacted copy has a different number of pages");
    }
    if doc.redaction_marks() > 0 {
        return Err("not verified: redaction marks were left unapplied");
    }
    let findings = doc.audit_redactions().map_err(|_| "not verified: the redaction audit could not read the copy")?;
    if !findings.is_empty() {
        return Err("not verified: the redaction audit found text that can still be read under a cover or a mark");
    }
    let mut renderer = PageRenderer::new(bytes.clone(), RenderConfig::default());
    for (page, value, allowed) in expect {
        // A page left with no text at all holds none of the values.
        let after = page_text(&mut renderer, *page).map(|t| squash(&t.plain_text())).unwrap_or_default();
        if after.matches(value.as_str()).count() > *allowed {
            return Err("not verified: text that was to be removed can still be read");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
