//! Scans with a fake backend: no scanner needed, and none is ever started.

use std::sync::Mutex;

use super::*;

/// A 100 x 100 grey PNG.
fn png() -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, 100, 100);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        let pixels: Vec<u8> = (0..100 * 100).map(|i| (i % 251) as u8).collect();
        w.write_image_data(&pixels).unwrap();
    }
    out
}

/// What the fake writes for each page.
enum Page {
    Image,
    Bytes(Vec<u8>),
    /// A file outside the scan's folder.
    Elsewhere(PathBuf),
}

struct Fake {
    pages: Vec<Page>,
    dpi: Option<f64>,
    /// Cancel the scan from inside, after this many pages.
    cancel_after: Option<usize>,
    seen: Mutex<Vec<ScanRequest>>,
    folders: Mutex<Vec<PathBuf>>,
}

impl Fake {
    fn new(pages: Vec<Page>) -> Fake {
        Fake { pages, dpi: Some(200.0), cancel_after: None, seen: Mutex::new(Vec::new()), folders: Mutex::new(Vec::new()) }
    }
}

impl ScannerBackend for Fake {
    fn devices(&self) -> Result<Vec<ScannerInfo>, ScanError> {
        Ok(vec![ScannerInfo { id: "fake".into(), name: "Fake scanner".into(), sources: vec![ScanSource::Flatbed], duplex: false }])
    }

    fn scan(&self, request: &ScanRequest, folder: &Path, control: &ScanControl) -> Result<ScanOutcome, ScanError> {
        self.seen.lock().unwrap().push(request.clone());
        self.folders.lock().unwrap().push(folder.to_path_buf());
        assert_eq!(std::fs::read_dir(folder).unwrap().count(), 0, "the folder starts empty");
        let mut files = Vec::new();
        for (i, page) in self.pages.iter().enumerate() {
            if self.cancel_after == Some(i) {
                control.cancel();
                return Err(ScanError::Cancelled);
            }
            let path = match page {
                Page::Image => {
                    let p = folder.join(format!("page{i}.png"));
                    std::fs::write(&p, png()).unwrap();
                    p
                }
                Page::Bytes(b) => {
                    let p = folder.join(format!("page{i}.png"));
                    std::fs::write(&p, b).unwrap();
                    p
                }
                Page::Elsewhere(p) => p.clone(),
            };
            files.push(path);
            control.set_pages(i + 1);
        }
        Ok(ScanOutcome { files, dpi: self.dpi })
    }
}

#[test]
fn a_scan_becomes_a_pdf_with_one_page_per_image_at_the_scan_resolution() {
    let fake = Fake::new(vec![Page::Image, Page::Image, Page::Image]);
    let control = ScanControl::new();
    let mut request = ScanRequest::new("fake");
    request.source = ScanSource::Flatbed;
    let scan = scan_images(&fake, &request, &control).unwrap();
    assert_eq!(scan.pages(), 3);
    assert_eq!(control.pages(), 3);
    assert_eq!(fake.seen.lock().unwrap().as_slice(), &[request]);
    // The scratch folder is gone once the pages are read.
    let folder = fake.folders.lock().unwrap()[0].clone();
    assert!(!folder.exists());
    let mut session = crate::Session::new();
    let bytes = session.create_from_scan(&scan).unwrap();
    let id = session.open_new("Scan.pdf", bytes).unwrap();
    let pages = &session.get(id).unwrap().info.pages;
    assert_eq!(pages.len(), 3);
    // 100 pixels at 200 dpi are 36 points.
    assert!((pages[0].width - 36.0).abs() < 0.01, "the page size follows the scan's resolution: {}", pages[0].width);
}

#[test]
fn cancelling_discards_the_pages_and_the_folder() {
    let mut fake = Fake::new(vec![Page::Image, Page::Image]);
    fake.cancel_after = Some(1);
    let control = ScanControl::new();
    assert_eq!(scan_images(&fake, &ScanRequest::new("fake"), &control), Err(ScanError::Cancelled));
    assert!(!fake.folders.lock().unwrap()[0].exists());
}

#[test]
fn a_scan_cancelled_before_it_starts_never_reaches_the_scanner() {
    let fake = Fake::new(vec![Page::Image]);
    let control = ScanControl::new();
    control.cancel();
    assert_eq!(scan_images(&fake, &ScanRequest::new("fake"), &control), Err(ScanError::Cancelled));
    assert!(fake.seen.lock().unwrap().is_empty());
}

#[test]
fn bad_requests_are_refused_before_scanning() {
    let fake = Fake::new(vec![Page::Image]);
    let mut request = ScanRequest::new("fake");
    request.dpi = 5000;
    assert!(matches!(scan_images(&fake, &request, &ScanControl::new()), Err(ScanError::Failed(_))));
    assert_eq!(scan_images(&fake, &ScanRequest::new(" "), &ScanControl::new()), Err(ScanError::NoScanner));
    assert!(fake.seen.lock().unwrap().is_empty());
}

#[test]
fn no_pages_and_unreadable_pages_are_errors() {
    let fake = Fake::new(Vec::new());
    assert_eq!(scan_images(&fake, &ScanRequest::new("fake"), &ScanControl::new()), Err(ScanError::NoPages));
    let fake = Fake::new(vec![Page::Image, Page::Bytes(b"%PDF-1.7 not an image".to_vec())]);
    assert!(matches!(scan_images(&fake, &ScanRequest::new("fake"), &ScanControl::new()), Err(ScanError::Unreadable(_))));
    let fake = Fake::new(vec![Page::Bytes(Vec::new())]);
    assert!(matches!(scan_images(&fake, &ScanRequest::new("fake"), &ScanControl::new()), Err(ScanError::Unreadable(_))));
}

#[test]
fn files_outside_the_scan_folder_are_not_read() {
    let outside = std::env::temp_dir().join(format!("pdfcraft-scan-outside-{}.png", std::process::id()));
    std::fs::write(&outside, png()).unwrap();
    let fake = Fake::new(vec![Page::Elsewhere(outside.clone())]);
    let got = scan_images(&fake, &ScanRequest::new("fake"), &ScanControl::new());
    let _ = std::fs::remove_file(&outside);
    assert!(matches!(got, Err(ScanError::Unreadable(_))), "{got:?}");
}

#[test]
fn too_many_pages_are_refused() {
    let fake = Fake::new((0..=MAX_PAGES).map(|_| Page::Bytes(Vec::new())).collect());
    assert!(matches!(scan_images(&fake, &ScanRequest::new("fake"), &ScanControl::new()), Err(ScanError::TooLarge(_))));
}

#[test]
fn a_hostile_resolution_falls_back_to_the_images_own() {
    let mut fake = Fake::new(vec![Page::Image]);
    fake.dpi = Some(f64::NAN);
    let scan = scan_images(&fake, &ScanRequest::new("fake"), &ScanControl::new()).unwrap();
    assert_eq!(scan.dpi, None);
    assert!(crate::Session::new().create_from_scan(&scan).is_ok());
}

#[test]
fn wia_errors_name_what_to_fix() {
    assert_eq!(ScanError::problem(0x8021_0002), Some("The scanner has a paper jam."));
    assert_eq!(ScanError::problem(0x8021_0016), Some("A cover on the scanner is open."));
    assert_eq!(ScanError::problem(0x8000_4005), None);
    assert_eq!(ScanError::Failed("x".into()).parts(), ("The scan could not be started.", Some("x".into())));
}

#[test]
fn source_and_colour_names_round_trip() {
    for s in ScanSource::ALL {
        assert_eq!(ScanSource::from_id(s.id()), Some(s));
    }
    for c in ScanColour::ALL {
        assert_eq!(ScanColour::from_id(c.id()), Some(c));
    }
    assert_eq!(ScanSource::from_id("glass"), None);
}
