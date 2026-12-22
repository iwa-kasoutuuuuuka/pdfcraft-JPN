//! Create ▸ Scanner and Organize ▸ Insert pages from scanner: the dialog (scanner, source,
//! resolution, colour, both sides), the scan on a worker thread with its page count and Stop,
//! and the result as a new document or as pages of the document it was started from.
//!
//! The scanners come from [`ScanState::backend`] (the system's, `pdfcraft_engine::scanner`;
//! tests put a fake there). Opening the dialog only lists scanners. Paper moves only when Scan
//! is pressed ([`PdfCraftApp::start_scan`]).

use craft::ui::contract::{Bind, Entry, Show as _};
use craft::ui::pickers::Select;
use std::sync::{Arc, Mutex};

use pdfcraft_engine::DocId;
use pdfcraft_engine::scanner::{ScanColour, ScanControl, ScanError, ScanRequest, ScanSource, ScannerBackend, ScannerInfo};

use crate::PdfCraftApp;
use crate::dialogs::jpn_theme::{self as theme, Tokens};
use crate::dialogs::jpn_widgets as widgets;

/// The resolutions offered, in dots per inch.
const DPIS: [u32; 5] = [150, 200, 300, 400, 600];

/// What the scanned pages become.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScanPurpose {
    /// A new document.
    Create,
    /// Pages of this document, after its selection.
    Insert(DocId),
}

type Listing = Arc<Mutex<Option<Result<Vec<ScannerInfo>, ScanError>>>>;
/// A finished scan: the PDF and its page count, or why there is none.
type ScanResult = Result<(Arc<Vec<u8>>, usize), ScanError>;

/// A scan in progress: its control (Stop, page count) and, once done, the PDF and its page count.
pub struct ScanRun {
    pub control: ScanControl,
    pub purpose: ScanPurpose,
    pub result: Mutex<Option<ScanResult>>,
}

/// The dialog's choices, the scanner list and the running scan.
pub struct ScanState {
    /// Where scanners come from: the system's by default.
    pub backend: Option<Arc<dyn ScannerBackend>>,
    pub purpose: ScanPurpose,
    /// The last list, or why there is none.
    pub devices: Option<Result<Vec<ScannerInfo>, ScanError>>,
    listing: Option<Listing>,
    pub device: Option<String>,
    pub source: ScanSource,
    pub dpi: u32,
    pub colour: ScanColour,
    pub duplex: bool,
    pub run: Option<Arc<ScanRun>>,
    /// Why the last scan failed, shown in the dialog.
    pub last_error: Option<String>,
}

impl Default for ScanState {
    fn default() -> Self {
        Self {
            backend: pdfcraft_engine::scanner::system_backend(),
            purpose: ScanPurpose::Create,
            devices: None,
            listing: None,
            device: None,
            source: ScanSource::Auto,
            dpi: pdfcraft_engine::scanner::DEFAULT_DPI,
            colour: ScanColour::Colour,
            duplex: false,
            run: None,
            last_error: None,
        }
    }
}

impl ScanState {
    fn selected(&self) -> Option<&ScannerInfo> {
        let list = self.devices.as_ref()?.as_ref().ok()?;
        list.iter().find(|d| Some(&d.id) == self.device.as_ref())
    }

    fn running(&self) -> bool {
        self.run.as_ref().is_some_and(|r| r.result.lock().is_ok_and(|r| r.is_none()))
    }
}

/// A scan error as the interface says it: the translated sentence, then the system's detail.
pub(crate) fn error_text(e: &ScanError) -> String {
    let (sentence, detail) = e.parts();
    let sentence = crate::i18n::t(sentence).to_string();
    match detail {
        Some(d) if !d.is_empty() => format!("{sentence} {d}"),
        _ => sentence,
    }
}

fn source_label(s: ScanSource) -> &'static str {
    match s {
        ScanSource::Auto => tl!("Automatic"),
        ScanSource::Flatbed => tl!("Flatbed"),
        ScanSource::Feeder => tl!("Feeder"),
    }
}

/// Dialog body; returns true to close.
pub(crate) fn body(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    ui.set_width(460.0);
    let title = match app.scanner.purpose {
        ScanPurpose::Create => tl!("Create PDF from Scanner"),
        ScanPurpose::Insert(_) => tl!("Insert pages from scanner"),
    };
    ui.label(egui::RichText::new(title).font(theme::semibold(18.0)));
    ui.add_space(8.0);
    let mut close = false;
    if app.scanner.backend.is_none() {
        ui.label(tl!("Scanning needs Windows (WIA) in this version."));
        ui.add_space(8.0);
        widgets::button_row(ui, |ui| {
            if widgets::pill_button(ui, tl!("Close"), true).clicked() {
                close = true;
            }
        });
        return close;
    }
    // Scanning: the page count and Stop.
    if let Some(run) = app.scanner.run.clone() {
        if app.scanner.running() {
            let pages = run.control.pages();
            ui.horizontal(|ui| {
                ui.spinner();
                let text = if run.control.is_cancelled() {
                    tl!("Stopping…").to_string()
                } else if pages == 0 {
                    tl!("Scanning…").to_string()
                } else {
                    crate::i18n::fmt(tl!("Scanning page {n}…"), &[("n", &(pages + 1).to_string())])
                };
                ui.label(text);
            });
            ui.add_space(8.0);
            widgets::button_row(ui, |ui| {
                if widgets::pill_button(ui, tl!("Stop scanning"), false).clicked() {
                    run.control.cancel();
                }
                if widgets::pill_button(ui, tl!("Close"), false).on_hover_text(tl!("The run continues in the background")).clicked() {
                    close = true;
                }
            });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
            return close;
        }
        app.poll_scan(ui.ctx());
        if app.dialog.is_none() || app.scanner.last_error.is_none() {
            return true;
        }
    }
    app.poll_scan_list();
    if app.scanner.listing.is_some() {
        ui.horizontal(|ui| {
            ui.spinner();
            ui.label(tl!("Listing scanners…"));
        });
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
        ui.add_space(8.0);
        widgets::button_row(ui, |ui| {
            if widgets::pill_button(ui, tl!("Cancel"), false).clicked() {
                close = true;
            }
        });
        return close;
    }
    let mut refresh = false;
    let mut start = false;
    let s = &mut app.scanner;
    match &s.devices {
        None => refresh = true,
        Some(Err(e)) => {
            ui.label(egui::RichText::new(error_text(e)).color(t.text));
        }
        Some(Ok(list)) if list.is_empty() => {
            ui.label(egui::RichText::new(tl!("No scanner is connected.")).color(t.text));
        }
        Some(Ok(list)) => {
            let list = list.clone();
            if s.selected().is_none() {
                s.device = list.first().map(|d| d.id.clone());
            }
            ui.horizontal(|ui| {
                ui.label(tl!("Scanner"));
                let entries: Vec<Entry<usize>> = list.iter().enumerate().map(|(i, d)| Entry::new(i, d.name.clone())).collect();
                let at = list.iter().position(|d| Some(&d.id) == s.device.as_ref()).unwrap_or(0);
                if let Some(d) = Select::new(tl!("Scanner"), Bind::given(at), &entries).show(ui).value().and_then(|at| list.get(*at)) {
                    s.device = Some(d.id.clone());
                }
            });
            let (sources, can_duplex) = s.selected().map_or((Vec::new(), false), |d| (d.sources.clone(), d.duplex));
            if s.source != ScanSource::Auto && !sources.contains(&s.source) {
                s.source = ScanSource::Auto;
            }
            ui.add_space(6.0);
            ui.label(egui::RichText::new(tl!("Source")).font(theme::semibold(12.5)));
            ui.horizontal(|ui| {
                for source in ScanSource::ALL {
                    if source == ScanSource::Auto || sources.contains(&source) {
                        widgets::radio_value(ui, &mut s.source, source, source_label(source));
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.label(tl!("Resolution"));
                let entries: Vec<Entry<usize>> = DPIS.iter().enumerate().map(|(i, d)| Entry::new(i, format!("{d} dpi"))).collect();
                let at = DPIS.iter().position(|d| *d == s.dpi).unwrap_or(0);
                if let Some(d) = Select::new(tl!("Resolution"), Bind::given(at), &entries).show(ui).value().and_then(|at| DPIS.get(*at)) {
                    s.dpi = *d;
                }
            });
            ui.add_space(6.0);
            ui.label(egui::RichText::new(tl!("Colour")).font(theme::semibold(12.5)));
            ui.horizontal(|ui| {
                widgets::radio_value(ui, &mut s.colour, ScanColour::Colour, tl_ctx!("scan colour", "Colour"));
                widgets::radio_value(ui, &mut s.colour, ScanColour::Grey, tl!("Greyscale"));
                widgets::radio_value(ui, &mut s.colour, ScanColour::BlackWhite, tl!("Black and white"));
            });
            let duplex_ok = can_duplex && s.source == ScanSource::Feeder;
            if !duplex_ok {
                s.duplex = false;
            }
            ui.add_enabled(duplex_ok, widgets::checkbox(&mut s.duplex, tl!("Both sides")));
        }
    }
    if let Some(e) = &s.last_error {
        ui.add_space(6.0);
        ui.label(egui::RichText::new(e.as_str()).small().color(t.text_muted));
    }
    ui.add_space(8.0);
    let ready = s.selected().is_some();
    widgets::button_row(ui, |ui| {
        if ui.add_enabled_ui(ready, |ui| widgets::pill_button(ui, tl!("Scan"), true)).inner.clicked() {
            start = true;
        }
        if widgets::pill_button(ui, tl!("Cancel"), false).clicked() {
            close = true;
        }
        if widgets::pill_button(ui, tl!("Refresh"), false).on_hover_text(tl!("Refresh lists scanners. It does not feed paper.")).clicked() {
            refresh = true;
        }
    });
    if refresh {
        app.list_scanners();
    }
    if start {
        app.start_scan(ui.ctx());
        // A scan that finished at once (or could not start) closes the dialog; one that failed
        // keeps it open with the reason.
        close |= app.dialog.is_none() || (app.scanner.run.is_none() && app.scanner.last_error.is_none());
    }
    close
}

impl PdfCraftApp {
    /// Create ▸ Scanner (`create.scanner`) or Insert pages from scanner (`page.insert_scanner`):
    /// open the dialog. It lists scanners; nothing is scanned until Scan is pressed.
    pub fn open_scanner_dialog(&mut self, insert: bool) {
        let purpose = if insert {
            let Some((_, id)) = self.active_ids() else {
                self.notify_tr("Open a document first");
                return;
            };
            ScanPurpose::Insert(id)
        } else {
            ScanPurpose::Create
        };
        if !self.scanner.running() {
            self.scanner.purpose = purpose;
            self.scanner.last_error = None;
        }
        if self.scanner.devices.is_none() {
            self.list_scanners();
        }
        self.dialog = Some(crate::Dialog::Scanner);
    }

    /// List the scanners on a worker thread (inline in tests). Never scans.
    pub fn list_scanners(&mut self) {
        let Some(backend) = self.scanner.backend.clone() else { return };
        if self.scanner.listing.is_some() {
            return;
        }
        let slot: Listing = Arc::new(Mutex::new(None));
        self.scanner.listing = Some(slot.clone());
        let wake = self.wake.clone();
        let work = move || {
            let found = pdfcraft_engine::guard(|| backend.devices()).unwrap_or_else(|p| Err(ScanError::Failed(p)));
            if let Ok(mut s) = slot.lock() {
                *s = Some(found);
            }
            wake.wake();
        };
        if self.run_inline {
            work();
        } else if std::thread::Builder::new().name("pdfcraft-scanner-list".into()).spawn(work).is_err() {
            self.scanner.listing = None;
            self.scanner.devices = Some(Err(ScanError::Failed(tl!("The scanner list could not be refreshed.").to_string())));
        }
        self.poll_scan_list();
    }

    fn poll_scan_list(&mut self) {
        let Some(slot) = self.scanner.listing.clone() else { return };
        let found = slot.lock().ok().and_then(|mut s| s.take());
        if let Some(found) = found {
            self.scanner.listing = None;
            self.scanner.devices = Some(found);
        }
    }

    /// Scan with the dialog's choices on a worker thread (inline in tests), then make the PDF.
    /// Only the Scan button calls this.
    pub fn start_scan(&mut self, ctx: &egui::Context) {
        let s = &self.scanner;
        if s.running() {
            return;
        }
        let (Some(backend), Some(device)) = (s.backend.clone(), s.device.clone()) else { return };
        let mut request = ScanRequest::new(device);
        request.source = s.source;
        request.dpi = s.dpi;
        request.colour = s.colour;
        request.duplex = s.duplex && s.source == ScanSource::Feeder;
        let run = Arc::new(ScanRun { control: ScanControl::new(), purpose: s.purpose, result: Mutex::new(None) });
        self.scanner.run = Some(run.clone());
        self.scanner.last_error = None;
        let shared = run.clone();
        let wake = self.wake.clone();
        let work = move || {
            let outcome = pdfcraft_engine::guard(|| {
                let scan = pdfcraft_engine::scanner::scan_images(backend.as_ref(), &request, &shared.control)?;
                let pages = scan.pages();
                // A session of its own: the pages become a PDF here, off the interface thread.
                let pdf = pdfcraft_engine::Session::new().create_from_scan(&scan).map_err(|e| ScanError::Failed(e.to_string()))?;
                Ok((pdf, pages))
            })
            .unwrap_or_else(|p| Err(ScanError::Failed(p)));
            if let Ok(mut r) = shared.result.lock() {
                *r = Some(outcome);
            }
            wake.wake();
        };
        if self.run_inline {
            work();
        } else if std::thread::Builder::new().name("pdfcraft-scan".into()).spawn(work).is_err() {
            self.scanner.run = None;
            self.notify_tr("Couldn't start scanning");
            return;
        }
        self.poll_scan(ctx);
    }

    /// Take a finished scan: open or insert its pages, or say why there are none.
    pub(crate) fn poll_scan(&mut self, ctx: &egui::Context) {
        let Some(run) = self.scanner.run.clone() else { return };
        let result = run.result.lock().ok().and_then(|mut r| r.take());
        let Some(result) = result else { return };
        self.scanner.run = None;
        let dialog_open = matches!(self.dialog, Some(crate::Dialog::Scanner));
        match result {
            Err(ScanError::Cancelled) => self.notify_tr("Scanning was stopped"),
            Err(e) => {
                let text = error_text(&e);
                self.scanner.last_error = Some(text.clone());
                if !dialog_open {
                    self.notify(text);
                }
            }
            Ok((pdf, _pages)) => {
                if dialog_open {
                    self.dialog = None;
                }
                match run.purpose {
                    ScanPurpose::Create => self.open_created("Scan.pdf", pdf, "Created Scan.pdf"),
                    ScanPurpose::Insert(id) => match self.views.iter().position(|v| v.id == id) {
                        Some(i) => {
                            self.active = Some(i);
                            self.insert_files(ctx, vec![("Scan.pdf".to_string(), pdf.to_vec())]);
                        }
                        None => self.notify_tr("The scan was stopped: its document was closed."),
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::{Harness, kittest::Queryable};
    use pdfcraft_engine::scanner::ScanOutcome;

    /// A scanner that writes `pages` small PNGs and counts its scans.
    struct Fake {
        pages: usize,
        scans: Mutex<usize>,
    }

    impl ScannerBackend for Fake {
        fn devices(&self) -> Result<Vec<ScannerInfo>, ScanError> {
            Ok(vec![ScannerInfo { id: "fake".into(), name: "Fake scanner".into(), sources: vec![ScanSource::Flatbed], duplex: false }])
        }

        fn scan(&self, _request: &ScanRequest, folder: &std::path::Path, control: &ScanControl) -> Result<ScanOutcome, ScanError> {
            *self.scans.lock().unwrap() += 1;
            let mut files = Vec::new();
            for i in 0..self.pages {
                let mut png = Vec::new();
                {
                    let mut enc = png::Encoder::new(&mut png, 72, 72);
                    enc.set_color(png::ColorType::Grayscale);
                    let mut w = enc.write_header().unwrap();
                    w.write_image_data(&[180u8; 72 * 72]).unwrap();
                }
                let p = folder.join(format!("{i}.png"));
                std::fs::write(&p, png).unwrap();
                files.push(p);
                control.set_pages(i + 1);
            }
            Ok(ScanOutcome { files, dpi: Some(72.0) })
        }
    }

    fn harness(fake: Arc<Fake>, document: bool, command: &'static str) -> Harness<'static, PdfCraftApp> {
        let mut h = Harness::builder().with_size(egui::vec2(1200.0, 900.0)).build_eframe(move |cc| {
            PdfCraftApp::install_runtime(&cc.egui_ctx);
            let ctx = cc.egui_ctx.clone();
            let mut app = PdfCraftApp::for_unit_tests();
            app.run_inline = true;
            app.set_option(&ctx, "language", "en").unwrap();
            app.scanner.backend = Some(fake.clone() as Arc<dyn ScannerBackend>);
            if document {
                let bytes = pdfcraft_engine::Session::new().create_blank(200.0, 300.0, 2).unwrap();
                app.open_bytes(&ctx, "doc.pdf", None, bytes.as_ref().clone()).unwrap();
            }
            app.run_command(&ctx, command);
            app
        });
        h.run_steps(3);
        h
    }

    #[test]
    fn opening_the_dialog_lists_scanners_and_scan_makes_a_new_document() {
        let fake = Arc::new(Fake { pages: 2, scans: Mutex::new(0) });
        let mut h = harness(fake.clone(), false, "create.scanner");
        assert_eq!(h.state().dialog, Some(crate::Dialog::Scanner));
        // The shared picker carries the name too, beside the visible label.
        h.get_by_role_and_label(egui::accesskit::Role::ComboBox, "Scanner");
        assert_eq!(h.state().scanner.device.as_deref(), Some("fake"));
        // Listing never scans.
        assert_eq!(*fake.scans.lock().unwrap(), 0);
        h.get_by_label("Scan").click();
        h.run_steps(3);
        assert_eq!(*fake.scans.lock().unwrap(), 1);
        assert!(h.state().dialog.is_none());
        let id = h.state().views.last().unwrap().id;
        let doc = h.state().session.get(id).unwrap();
        assert_eq!((doc.name.as_str(), doc.info.pages.len()), ("Scan.pdf", 2));
    }

    #[test]
    fn scanned_pages_are_inserted_into_the_document_it_was_started_from() {
        let fake = Arc::new(Fake { pages: 3, scans: Mutex::new(0) });
        let mut h = harness(fake.clone(), true, "page.insert_scanner");
        h.get_by_label("Scan").click();
        h.run_steps(3);
        assert_eq!(*fake.scans.lock().unwrap(), 1);
        assert_eq!(h.state().views.len(), 1);
        let id = h.state().views[0].id;
        assert_eq!(h.state().session.get(id).unwrap().info.pages.len(), 5);
    }

    #[test]
    fn a_scan_with_no_pages_keeps_the_dialog_open_and_says_why() {
        let fake = Arc::new(Fake { pages: 0, scans: Mutex::new(0) });
        let mut h = harness(fake, false, "create.scanner");
        h.get_by_label("Scan").click();
        h.run_steps(3);
        assert_eq!(h.state().dialog, Some(crate::Dialog::Scanner));
        assert!(h.state().views.is_empty());
        h.get_by_label("The scan produced no pages.");
    }

    #[test]
    fn the_defaults_scan_at_300_dpi_in_colour_from_the_default_source() {
        let s = ScanState::default();
        assert_eq!((s.source, s.dpi, s.colour, s.duplex), (ScanSource::Auto, 300, ScanColour::Colour, false));
        assert!(s.run.is_none() && s.devices.is_none());
    }

    #[test]
    fn errors_are_said_with_their_detail() {
        assert_eq!(error_text(&ScanError::NoPages), crate::i18n::t("The scan produced no pages."));
        assert_eq!(error_text(&ScanError::Failed("0x80004005".into())), format!("{} 0x80004005", crate::i18n::t("The scan could not be started.")));
    }
}
