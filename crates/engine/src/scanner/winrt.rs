//! The Windows scanner backend: `Windows.Devices.Scanners` (WIA) through the `windows` crate's
//! safe WinRT projection. No `unsafe`, no COM of our own, no external process.
//!
//! Every wait has a deadline or the caller's cancel flag, so a driver that never answers can't
//! hang the worker for ever: listing and opening a scanner give up after [`OPEN_TIMEOUT`]; a scan
//! runs until it ends or is cancelled.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use windows::Devices::Enumeration::DeviceInformation;
use windows::Devices::Scanners::{ImageScanner, ImageScannerColorMode, ImageScannerFormat, ImageScannerResolution, ImageScannerScanSource};
use windows::Storage::StorageFolder;
use windows::core::HSTRING;
use windows_future::{AsyncOperationProgressHandler, IAsyncOperation};

use super::{ScanColour, ScanControl, ScanError, ScanOutcome, ScanRequest, ScanSource, ScannerBackend, ScannerInfo};

/// How long listing scanners or opening one may take.
const OPEN_TIMEOUT: Duration = Duration::from_secs(20);
/// How long a cancelled scan has to wind down before it is left behind.
const CANCEL_TIMEOUT: Duration = Duration::from_secs(30);
/// `AsyncStatus::Started`.
const STARTED: i32 = 0;
/// `AsyncStatus::Canceled`.
const CANCELED: i32 = 2;

pub(super) struct WinRtScanner;

fn failed(e: windows::core::Error) -> ScanError {
    let code = e.code().0 as u32;
    match ScanError::problem(code) {
        Some(sentence) => ScanError::Device(sentence),
        None => {
            let message = e.message();
            ScanError::Failed(if message.trim().is_empty() { format!("(0x{code:08X})") } else { format!("{} (0x{code:08X})", message.trim()) })
        }
    }
}

/// Wait for an operation that should be quick, giving up after [`OPEN_TIMEOUT`].
fn wait<T: windows::core::RuntimeType + 'static>(op: windows::core::Result<IAsyncOperation<T>>) -> Result<T, ScanError> {
    let op = op.map_err(failed)?;
    let deadline = Instant::now() + OPEN_TIMEOUT;
    while op.Status().map_err(failed)?.0 == STARTED {
        if Instant::now() >= deadline {
            let _ = op.Cancel();
            return Err(ScanError::Failed(format!("the scanner did not answer within {} seconds", OPEN_TIMEOUT.as_secs())));
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    op.GetResults().map_err(failed)
}

fn open(id: &str) -> Result<ImageScanner, ScanError> {
    wait(ImageScanner::FromIdAsync(&HSTRING::from(id)))
}

fn winrt_source(source: ScanSource) -> ImageScannerScanSource {
    match source {
        ScanSource::Auto => ImageScannerScanSource::Default,
        ScanSource::Flatbed => ImageScannerScanSource::Flatbed,
        ScanSource::Feeder => ImageScannerScanSource::Feeder,
    }
}

/// The file formats to ask for, best first: lossless for black and white (PdfCraft stores it as
/// one bit per pixel), JPEG for colour and grey (photo-sized pages stay small). PDF and XPS are
/// never asked for.
fn formats(colour: ScanColour) -> [ImageScannerFormat; 4] {
    match colour {
        ScanColour::BlackWhite => {
            [ImageScannerFormat::Png, ImageScannerFormat::Tiff, ImageScannerFormat::DeviceIndependentBitmap, ImageScannerFormat::Jpeg]
        }
        _ => [ImageScannerFormat::Jpeg, ImageScannerFormat::Png, ImageScannerFormat::Tiff, ImageScannerFormat::DeviceIndependentBitmap],
    }
}

fn colour_mode(colour: ScanColour) -> ImageScannerColorMode {
    match colour {
        ScanColour::Colour => ImageScannerColorMode::Color,
        ScanColour::Grey => ImageScannerColorMode::Grayscale,
        ScanColour::BlackWhite => ImageScannerColorMode::Monochrome,
    }
}

/// Set the format, colour and resolution on a flatbed or feeder configuration (they share these
/// members but no Rust trait), keeping the scanner's own choice where it lacks ours. Evaluates to
/// the resolution it will use.
macro_rules! configure {
    ($config:expr, $request:expr) => {{
        let config = $config;
        if let Some(f) = formats($request.colour).into_iter().find(|f| config.IsFormatSupported(*f).unwrap_or(false)) {
            config.SetFormat(f).map_err(failed)?;
        }
        let mode = colour_mode($request.colour);
        if config.IsColorModeSupported(mode).unwrap_or(false) {
            config.SetColorMode(mode).map_err(failed)?;
        }
        let want = $request.dpi as f32;
        let (lo, hi) = (config.MinResolution().map_err(failed)?, config.MaxResolution().map_err(failed)?);
        let clamp = |v: f32, lo: f32, hi: f32| if lo.is_finite() && hi.is_finite() && lo > 0.0 && lo <= hi { v.clamp(lo, hi) } else { v };
        config
            .SetDesiredResolution(ImageScannerResolution { DpiX: clamp(want, lo.DpiX, hi.DpiX), DpiY: clamp(want, lo.DpiY, hi.DpiY) })
            .map_err(failed)?;
        config.ActualResolution().ok().map(|r| f64::from(r.DpiX))
    }};
}

impl ScannerBackend for WinRtScanner {
    fn devices(&self) -> Result<Vec<ScannerInfo>, ScanError> {
        let selector = ImageScanner::GetDeviceSelector().map_err(failed)?;
        let found = wait(DeviceInformation::FindAllAsyncAqsFilter(&selector))?;
        let mut out = Vec::new();
        for device in &found {
            let (Ok(id), Ok(name)) = (device.Id(), device.Name()) else { continue };
            let (id, name) = (id.to_string(), name.to_string());
            // A scanner that is busy or asleep is still listed, with no sources.
            let (sources, duplex) = match open(&id) {
                Ok(scanner) => {
                    let has = |s: ImageScannerScanSource| scanner.IsScanSourceSupported(s).unwrap_or(false);
                    let mut sources = Vec::new();
                    if has(ImageScannerScanSource::Flatbed) {
                        sources.push(ScanSource::Flatbed);
                    }
                    let feeder = has(ImageScannerScanSource::Feeder);
                    if feeder {
                        sources.push(ScanSource::Feeder);
                    }
                    let duplex = feeder && scanner.FeederConfiguration().and_then(|f| f.CanScanDuplex()).unwrap_or(false);
                    (sources, duplex)
                }
                Err(_) => (Vec::new(), false),
            };
            out.push(ScannerInfo { id, name, sources, duplex });
        }
        Ok(out)
    }

    fn scan(&self, request: &ScanRequest, folder: &Path, control: &ScanControl) -> Result<ScanOutcome, ScanError> {
        let scanner = open(&request.device).map_err(|e| match e {
            ScanError::Failed(_) => ScanError::NotFound,
            e => e,
        })?;
        let mut source = winrt_source(request.source);
        if source == ImageScannerScanSource::Default {
            source = scanner.DefaultScanSource().unwrap_or(ImageScannerScanSource::Default);
        }
        if !scanner.IsScanSourceSupported(source).unwrap_or(false) {
            return Err(ScanError::Failed(format!("this scanner has no {}", request.source.id())));
        }
        let dpi = match source {
            ImageScannerScanSource::Flatbed => configure!(scanner.FlatbedConfiguration().map_err(failed)?, request),
            ImageScannerScanSource::Feeder => {
                let feeder = scanner.FeederConfiguration().map_err(failed)?;
                // 0: every sheet in the feeder.
                feeder.SetMaxNumberOfPages(0).map_err(failed)?;
                if feeder.CanScanDuplex().unwrap_or(false) {
                    feeder.SetDuplex(request.duplex).map_err(failed)?;
                }
                configure!(feeder, request)
            }
            _ => {
                // The automatic configuration chooses everything but the file format.
                let auto = scanner.AutoConfiguration().map_err(failed)?;
                if let Some(f) = formats(request.colour).into_iter().find(|f| auto.IsFormatSupported(*f).unwrap_or(false)) {
                    auto.SetFormat(f).map_err(failed)?;
                }
                None
            }
        };
        let target = wait(StorageFolder::GetFolderFromPathAsync(&HSTRING::from(folder.as_os_str())))?;
        let op = scanner.ScanFilesToFolderAsync(source, &target).map_err(failed)?;
        let pages = control.pages_counter();
        // The progress is the number of pages scanned so far.
        let progress = AsyncOperationProgressHandler::new(move |_, n: windows::core::Ref<u32>| {
            pages.store(*n as usize, Ordering::SeqCst);
            Ok(())
        });
        let _ = op.SetProgress(&progress);
        while op.Status().map_err(failed)?.0 == STARTED {
            if control.is_cancelled() {
                let _ = op.Cancel();
                let deadline = Instant::now() + CANCEL_TIMEOUT;
                while op.Status().map(|s| s.0 == STARTED).unwrap_or(false) && Instant::now() < deadline {
                    std::thread::sleep(Duration::from_millis(50));
                }
                return Err(ScanError::Cancelled);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        if op.Status().map_err(failed)?.0 == CANCELED {
            return Err(ScanError::Device("The scan was cancelled at the scanner."));
        }
        let result = op.GetResults().map_err(failed)?;
        let mut files: Vec<PathBuf> = Vec::new();
        for file in &result.ScannedFiles().map_err(failed)? {
            if let Ok(path) = file.Path() {
                files.push(PathBuf::from(path.to_os_string()));
            }
            if files.len() > super::MAX_PAGES {
                break;
            }
        }
        control.set_pages(files.len());
        Ok(ScanOutcome { files, dpi })
    }
}
