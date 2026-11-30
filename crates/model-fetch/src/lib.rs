//! The network side of installing the optional OCR models (`pdfcraft_ocr::ppocr_install`), over
//! the update checker's HTTPS client. Nothing here runs by itself: the desktop app makes one
//! when the user presses Download, and `pdfcraft-cli` when `models fetch` is typed. The
//! automation tools and the MCP server never do.
//!
//! It is a crate of its own, not part of `pdfcraft-platform`, so that `pdfcraft-automation`
//! cannot reach its HTTP client (`cargo xtask netcheck`). Do not make automation or the engine
//! depend on it.

#![cfg(not(target_arch = "wasm32"))]
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

use std::path::Path;

use craft_update::http::{Transfer, is_loopback};
use craft_update::{Http, Stop};
use pdfcraft_ocr::ppocr_install::{Fetch, ModelFile};

/// What the server is told is asking. Deliberately generic: not the app, its version, the
/// system or anything about the person using it.
pub const USER_AGENT: &str = "model-downloader/1.0";

/// Fetches over HTTPS only, redirects included (the client refuses a hop to plain HTTP). It
/// sends no cookie, token or identifier, and resumes a dropped connection.
pub struct HttpFetch {
    http: Http,
    stop: Stop,
}

impl HttpFetch {
    /// One install's fetcher: once cancelled it stays so. Connects to nothing yet.
    pub fn new() -> Result<HttpFetch, String> {
        Ok(HttpFetch { http: Http::new(USER_AGENT)?, stop: Stop::default() })
    }
}

impl Fetch for HttpFetch {
    fn fetch(&self, file: &ModelFile, dest: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<(), String> {
        // Plain HTTP only from this computer itself (the tests' servers).
        if !file.url.starts_with("https://") && !is_loopback(&file.url) {
            return Err("its address is not HTTPS".into());
        }
        let mut report = |t: Transfer| {
            let (Transfer::Bytes { done, .. } | Transfer::Reconnecting { done, .. }) = t;
            if !progress(done) {
                self.stop.cancel();
            }
        };
        self.http
            .download(&file.url, dest, file.size, &file.sha256, &self.stop, &mut report)
            .map_err(|e| if e == craft_update::protocol::PAUSED { "the connection was lost; check the network and try again".into() } else { e })
    }

    fn cancel(&self) {
        self.stop.cancel();
    }
}

#[cfg(test)]
mod tests;
