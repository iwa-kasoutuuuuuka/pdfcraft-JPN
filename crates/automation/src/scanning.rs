//! `scanner_list`, `scan_create` and `page_insert_scan`: scanners through the engine's
//! [`ScannerBackend`](pdfcraft_engine::scanner::ScannerBackend). Listing never feeds paper; the
//! two scanning tools start the scanner when called and wait for it to finish.

use pdfcraft_engine::scanner::{self, DPI_RANGE, ScanColour, ScanControl, ScanRequest, ScanSource, ScannedImages, ScannerBackend};

use super::error::{Result, ToolError, failed};
use super::json::Args;
use super::{Arc, Automation, Edit, Value, json};

const NOT_ALLOWED: &str = "scanning is off for automation: start pdfcraft-cli with --scanner to let these tools use this computer's scanners";

impl Automation {
    /// Let the scanning tools use `backend`: `pdfcraft_engine::scanner::system_backend()` for
    /// this computer's scanners, a fake in tests. `None`: allowed, but there are no scanners (a
    /// platform without a backend). Without this call the scanning tools refuse.
    pub fn with_scanner(mut self, backend: Option<Arc<dyn ScannerBackend>>) -> Self {
        self.scanner = Some(backend);
        self
    }

    fn scanner_backend(&self) -> Result<Arc<dyn ScannerBackend>> {
        match &self.scanner {
            None => Err(failed(NOT_ALLOWED)),
            Some(None) => Err(failed(scanner::ScanError::Unsupported)),
            Some(Some(b)) => Ok(b.clone()),
        }
    }

    pub(crate) fn scanner_list(&mut self) -> Result<Value> {
        let backend = match &self.scanner {
            None => return Ok(json!({ "available": false, "reason": NOT_ALLOWED, "scanners": [] })),
            Some(None) => return Ok(json!({ "available": false, "reason": scanner::ScanError::Unsupported.to_string(), "scanners": [] })),
            Some(Some(b)) => b.clone(),
        };
        let found = backend.devices().map_err(failed)?;
        let scanners: Vec<Value> = found
            .iter()
            .map(|s| json!({ "id": s.id, "name": s.name, "sources": s.sources.iter().map(|x| x.id()).collect::<Vec<_>>(), "duplex": s.duplex }))
            .collect();
        Ok(json!({ "available": true, "scanners": scanners }))
    }

    /// The request the arguments describe; `device` defaults to the only scanner there is.
    fn scan_request(&self, backend: &dyn ScannerBackend, a: &Args) -> Result<ScanRequest> {
        let device = match a.opt_str("device")? {
            Some(d) => d.to_string(),
            None => {
                let found = backend.devices().map_err(failed)?;
                match found.as_slice() {
                    [] => return Err(failed(scanner::ScanError::NoScanner)),
                    [one] => one.id.clone(),
                    _ => {
                        return Err(ToolError::InvalidArgs(format!(
                            "{} scanners are connected: pass `device` (an id from scanner_list)",
                            found.len()
                        )));
                    }
                }
            }
        };
        let mut request = ScanRequest::new(device);
        if let Some(s) = a.opt_str("source")? {
            request.source =
                ScanSource::from_id(s).ok_or_else(|| ToolError::InvalidArgs(format!("source must be auto, flatbed or feeder, not {s:?}")))?;
        }
        if let Some(c) = a.opt_str("colour")? {
            request.colour = ScanColour::from_id(c).ok_or_else(|| ToolError::InvalidArgs(format!("colour must be colour, grey or bw, not {c:?}")))?;
        }
        if let Some(dpi) = a.opt_int("dpi")? {
            request.dpi = u32::try_from(dpi)
                .ok()
                .filter(|d| DPI_RANGE.contains(d))
                .ok_or_else(|| ToolError::InvalidArgs(format!("dpi must be between {} and {}, not {dpi}", DPI_RANGE.start(), DPI_RANGE.end())))?;
        }
        request.duplex = a.opt_bool("duplex")?.unwrap_or(false);
        if request.duplex && request.source != ScanSource::Feeder {
            return Err(ToolError::InvalidArgs("duplex needs source \"feeder\"".into()));
        }
        Ok(request)
    }

    /// Run the scan the arguments describe and make its PDF.
    fn scan_to_pdf(&mut self, a: &Args) -> Result<(ScannedImages, Arc<Vec<u8>>)> {
        let backend = self.scanner_backend()?;
        let request = self.scan_request(backend.as_ref(), a)?;
        let scan = scanner::scan_images(backend.as_ref(), &request, &ScanControl::new()).map_err(failed)?;
        let bytes = self.session.create_from_scan(&scan).map_err(failed)?;
        Ok((scan, bytes))
    }

    pub(crate) fn scan_create(&mut self, a: &Args) -> Result<Value> {
        // Check the output path before the scanner moves.
        if let Some(out) = a.opt_str("out")? {
            self.resolve(out, true)?;
        }
        let (scan, bytes) = self.scan_to_pdf(a)?;
        let name = a
            .opt_str("name")?
            .map_or_else(|| "Scan.pdf".to_string(), |n| if n.to_ascii_lowercase().ends_with(".pdf") { n.to_string() } else { format!("{n}.pdf") });
        let mut out = self.deliver(a, &name, bytes)?;
        out["pages"] = json!(scan.pages());
        Ok(out)
    }

    pub(crate) fn page_insert_scan(&mut self, a: &Args) -> Result<Value> {
        // Check the document and the position before the scanner moves.
        let at = self.position(a, "at")?;
        let (scan, bytes) = self.scan_to_pdf(a)?;
        let mut out = self.apply(
            a,
            Edit::InsertPagesFrom {
                name: "Scan.pdf".into(),
                bytes,
                pages: None,
                at,
                field_conflicts: pdfcraft_organize::FieldConflicts::Rename,
                password: None,
            },
        )?;
        out["inserted"] = json!(scan.pages());
        Ok(out)
    }
}
