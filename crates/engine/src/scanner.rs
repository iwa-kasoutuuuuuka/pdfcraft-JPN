//! Create a PDF from a scanner (`ocr.scanner-acquire`, `organize.insert-from-scanner`).
//!
//! A [`ScannerBackend`] lists scanners and scans pages into a folder as image files. On Windows
//! the backend is the operating system's `Windows.Devices.Scanners` (WIA through the safe WinRT
//! projection, [`system_backend`]); elsewhere there is none yet. Tests use a fake backend.
//!
//! [`scan_images`] runs one scan into a fresh private folder, reads the pages back (bounded in
//! count and size) and removes the folder; the caller makes the PDF with
//! [`Session::create_from_scan`](crate::Session::create_from_scan). A scan starts only when a
//! caller asks for one: listing scanners never feeds paper.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

#[cfg(windows)]
mod winrt;

/// The most pages one scan may bring back.
pub const MAX_PAGES: usize = 500;
/// The largest page image read back, in bytes.
pub const MAX_PAGE_BYTES: u64 = 256 * 1024 * 1024;
/// The most image bytes one scan may bring back.
pub const MAX_SCAN_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// The resolutions a caller may ask for, in dots per inch.
pub const DPI_RANGE: std::ops::RangeInclusive<u32> = 50..=1200;
/// The resolution used when none is given.
pub const DEFAULT_DPI: u32 = 300;

/// Where the paper is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScanSource {
    /// Whatever the scanner uses by default.
    Auto,
    /// The glass (one page at a time).
    Flatbed,
    /// The document feeder (every sheet in it).
    Feeder,
}

impl ScanSource {
    pub const ALL: [ScanSource; 3] = [ScanSource::Auto, ScanSource::Flatbed, ScanSource::Feeder];

    /// The name tools use.
    pub fn id(self) -> &'static str {
        match self {
            ScanSource::Auto => "auto",
            ScanSource::Flatbed => "flatbed",
            ScanSource::Feeder => "feeder",
        }
    }

    pub fn from_id(id: &str) -> Option<ScanSource> {
        ScanSource::ALL.into_iter().find(|s| s.id() == id)
    }
}

/// The colours of the scanned pages.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ScanColour {
    Colour,
    Grey,
    /// Black and white (one bit per pixel in the PDF).
    BlackWhite,
}

impl ScanColour {
    pub const ALL: [ScanColour; 3] = [ScanColour::Colour, ScanColour::Grey, ScanColour::BlackWhite];

    /// The name tools use.
    pub fn id(self) -> &'static str {
        match self {
            ScanColour::Colour => "colour",
            ScanColour::Grey => "grey",
            ScanColour::BlackWhite => "bw",
        }
    }

    pub fn from_id(id: &str) -> Option<ScanColour> {
        ScanColour::ALL.into_iter().find(|c| c.id() == id)
    }
}

/// A scanner the backend found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScannerInfo {
    /// The backend's id for it (pass it back in [`ScanRequest::device`]).
    pub id: String,
    /// The name to show.
    pub name: String,
    /// The paper sources it has, besides [`ScanSource::Auto`] (empty when they could not be read).
    pub sources: Vec<ScanSource>,
    /// Whether its feeder scans both sides.
    pub duplex: bool,
}

/// What to scan.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScanRequest {
    pub device: String,
    pub source: ScanSource,
    /// Dots per inch, within [`DPI_RANGE`]; the scanner may use the nearest it has.
    pub dpi: u32,
    pub colour: ScanColour,
    /// Both sides of each sheet (feeder only).
    pub duplex: bool,
}

impl ScanRequest {
    pub fn new(device: impl Into<String>) -> ScanRequest {
        ScanRequest { device: device.into(), source: ScanSource::Auto, dpi: DEFAULT_DPI, colour: ScanColour::Colour, duplex: false }
    }
}

/// Shared between a running scan and whoever started it: a cancel flag and the pages so far.
#[derive(Clone, Debug, Default)]
pub struct ScanControl {
    cancel: Arc<AtomicBool>,
    pages: Arc<AtomicUsize>,
}

impl ScanControl {
    pub fn new() -> ScanControl {
        ScanControl::default()
    }

    /// Ask the scan to stop. The pages scanned so far are discarded.
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.cancel.load(Ordering::SeqCst)
    }

    /// Pages scanned so far, as the backend reports them.
    pub fn pages(&self) -> usize {
        self.pages.load(Ordering::SeqCst)
    }

    /// For backends: report the pages scanned so far.
    pub fn set_pages(&self, n: usize) {
        self.pages.store(n, Ordering::SeqCst);
    }

    /// The counter itself, for a backend whose progress arrives on another thread.
    pub fn pages_counter(&self) -> Arc<AtomicUsize> {
        self.pages.clone()
    }
}

/// What a backend scanned: the page image files, in order, inside the folder it was given.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScanOutcome {
    pub files: Vec<PathBuf>,
    /// The resolution the scanner used, when it says.
    pub dpi: Option<f64>,
}

/// Why a scan or the scanner list failed. The text of each variant is a full sentence the
/// interface translates.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ScanError {
    /// No scanner backend on this platform.
    #[error("Scanning needs Windows (WIA) in this version.")]
    Unsupported,
    #[error("No scanner is connected.")]
    NoScanner,
    /// The id names no scanner that is there now.
    #[error("The scanner is offline or needs attention.")]
    NotFound,
    #[error("Scanning was stopped")]
    Cancelled,
    #[error("The scan produced no pages.")]
    NoPages,
    /// The scanner said what is wrong: one of the sentences in [`ScanError::problem`].
    #[error("{0}")]
    Device(&'static str),
    /// Anything else, with the system's own message.
    #[error("The scan could not be started. {0}")]
    Failed(String),
    /// The scan brought back more than a document may hold.
    #[error("The scan is too large: {0}")]
    TooLarge(String),
    /// A page is not an image PdfCraft reads.
    #[error("The scanner gave a page PdfCraft can't read: {0}")]
    Unreadable(String),
}

impl ScanError {
    /// The fixed sentence the interface translates, and the detail to show after it, if any.
    pub fn parts(&self) -> (&'static str, Option<String>) {
        match self {
            ScanError::Unsupported => ("Scanning needs Windows (WIA) in this version.", None),
            ScanError::NoScanner => ("No scanner is connected.", None),
            ScanError::NotFound => ("The scanner is offline or needs attention.", None),
            ScanError::Cancelled => ("Scanning was stopped", None),
            ScanError::NoPages => ("The scan produced no pages.", None),
            ScanError::Device(m) => (m, None),
            ScanError::Failed(d) => ("The scan could not be started.", Some(d.clone())),
            ScanError::TooLarge(d) => ("The scan is too large:", Some(d.clone())),
            ScanError::Unreadable(d) => ("The scanner gave a page PdfCraft can't read:", Some(d.clone())),
        }
    }

    /// The sentence for a WIA error code (`HRESULT` facility 0x21), if it is one the user can act on.
    pub fn problem(code: u32) -> Option<&'static str> {
        Some(match code {
            0x8021_0002 => "The scanner has a paper jam.",
            0x8021_0003 => "The scanner is busy, or the feeder has no paper.",
            0x8021_0004 => "The scanner reported a paper problem (a jam or several sheets fed together).",
            0x8021_0005 | 0x8021_000A => "The scanner is offline or needs attention.",
            0x8021_0006 | 0x8021_000D => "The scanner is busy.",
            0x8021_0007 | 0x8021_0017 => "The scanner reported a lamp or device error.",
            0x8021_0008 => "The scanner needs attention.",
            0x8021_0016 => "A cover on the scanner is open.",
            0x8021_0064 => "The scan was cancelled at the scanner.",
            _ => return None,
        })
    }
}

/// Lists scanners and scans with them.
pub trait ScannerBackend: Send + Sync {
    /// The scanners there now. Never scans.
    fn devices(&self) -> Result<Vec<ScannerInfo>, ScanError>;

    /// Scan with `request`, writing one image file per page into `folder` (which exists and is
    /// empty). Returns when the scan ends, fails, or stops after [`ScanControl::cancel`].
    fn scan(&self, request: &ScanRequest, folder: &Path, control: &ScanControl) -> Result<ScanOutcome, ScanError>;
}

/// The operating system's scanners: `Windows.Devices.Scanners` on Windows, none elsewhere.
pub fn system_backend() -> Option<Arc<dyn ScannerBackend>> {
    #[cfg(windows)]
    {
        Some(Arc::new(winrt::WinRtScanner))
    }
    #[cfg(not(windows))]
    {
        None
    }
}

/// The pages of a finished scan, read into memory.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ScannedImages {
    /// (file name, bytes), one per page, in order.
    pub images: Vec<(String, Vec<u8>)>,
    pub dpi: Option<f64>,
}

impl ScannedImages {
    pub fn pages(&self) -> usize {
        self.images.len()
    }
}

/// A fresh, private folder for one scan, removed with everything in it when dropped.
struct ScratchFolder(PathBuf);

impl ScratchFolder {
    fn new() -> Result<ScratchFolder, ScanError> {
        // The web build has no file system (std's temp_dir would panic there).
        if cfg!(target_arch = "wasm32") {
            return Err(ScanError::Unsupported);
        }
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir();
        let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
        for _ in 0..16 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let path = base.join(format!("pdfcraft-scan-{}-{nanos:08x}-{n}", std::process::id()));
            // create_dir (not create_dir_all): a folder that is already there is never reused.
            match std::fs::create_dir(&path) {
                Ok(()) => return Ok(ScratchFolder(path)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(ScanError::Failed(format!("{}: {e}", base.display()))),
            }
        }
        Err(ScanError::Failed(format!("{}: no free folder name", base.display())))
    }
}

impl Drop for ScratchFolder {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Run one scan and read its pages back. The request is checked first; the pages must be image
/// files inside the scan's own folder, at most [`MAX_PAGES`] of them, each at most
/// [`MAX_PAGE_BYTES`] and together at most [`MAX_SCAN_BYTES`]. Cancelling discards every page.
pub fn scan_images(backend: &dyn ScannerBackend, request: &ScanRequest, control: &ScanControl) -> Result<ScannedImages, ScanError> {
    if request.device.trim().is_empty() {
        return Err(ScanError::NoScanner);
    }
    if !DPI_RANGE.contains(&request.dpi) {
        return Err(ScanError::Failed(format!("the resolution must be {} to {} dpi, not {}", DPI_RANGE.start(), DPI_RANGE.end(), request.dpi)));
    }
    if control.is_cancelled() {
        return Err(ScanError::Cancelled);
    }
    let folder = ScratchFolder::new()?;
    let outcome = backend.scan(request, &folder.0, control)?;
    if control.is_cancelled() {
        return Err(ScanError::Cancelled);
    }
    read_pages(&folder.0, &outcome)
}

fn read_pages(folder: &Path, outcome: &ScanOutcome) -> Result<ScannedImages, ScanError> {
    if outcome.files.is_empty() {
        return Err(ScanError::NoPages);
    }
    if outcome.files.len() > MAX_PAGES {
        return Err(ScanError::TooLarge(format!("{} pages (at most {MAX_PAGES} in one scan)", outcome.files.len())));
    }
    let home = std::fs::canonicalize(folder).map_err(|e| ScanError::Failed(format!("{}: {e}", folder.display())))?;
    let mut total: u64 = 0;
    let mut images = Vec::with_capacity(outcome.files.len());
    for file in &outcome.files {
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        // Only files the scan wrote into its own folder are read.
        let real = std::fs::canonicalize(file).map_err(|e| ScanError::Unreadable(format!("{name}: {e}")))?;
        if real.parent() != Some(home.as_path()) {
            return Err(ScanError::Unreadable(format!("{name}: not in the scan's folder")));
        }
        let meta = std::fs::metadata(&real).map_err(|e| ScanError::Unreadable(format!("{name}: {e}")))?;
        if !meta.is_file() {
            return Err(ScanError::Unreadable(format!("{name}: not a file")));
        }
        if meta.len() > MAX_PAGE_BYTES {
            return Err(ScanError::TooLarge(format!("{name} is {} MB (at most {} MB a page)", meta.len() >> 20, MAX_PAGE_BYTES >> 20)));
        }
        total = total.saturating_add(meta.len());
        if total > MAX_SCAN_BYTES {
            return Err(ScanError::TooLarge(format!("more than {} MB of pages", MAX_SCAN_BYTES >> 20)));
        }
        let bytes = std::fs::read(&real).map_err(|e| ScanError::Unreadable(format!("{name}: {e}")))?;
        if crate::source_kind(&name, &bytes) != Some(crate::SourceKind::Image) {
            return Err(ScanError::Unreadable(format!("{name} is not a PNG, JPEG, TIFF or BMP image")));
        }
        images.push((name, bytes));
    }
    let dpi = outcome.dpi.filter(|d| d.is_finite() && (1.0..=10_000.0).contains(d));
    Ok(ScannedImages { images, dpi })
}

impl crate::Session {
    /// A new document with one page per scanned image, at the scan's resolution.
    pub fn create_from_scan(&self, scan: &ScannedImages) -> Result<Arc<Vec<u8>>, crate::EditError> {
        let resolution = scan.dpi.map_or(crate::ImageResolution::Embedded, crate::ImageResolution::Dpi);
        self.create_from_images_with_resolution(&scan.images, resolution)
    }
}

#[cfg(test)]
mod tests;
