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
use std::time::{Duration, Instant};

use craft_update::http::{Transfer, is_loopback};
use craft_update::{Http, Stop};
use pdfcraft_ocr::ppocr_install::{Fetch, ModelFile};

/// What the server is told is asking. Deliberately generic: not the app, its version, the
/// system or anything about the person using it.
pub const USER_AGENT: &str = "model-downloader/1.0";

/// The longest one file may take in all, reconnects included. The largest model is 88 MB, so
/// this is a connection slower than 25 KB/s or one that keeps dropping, not a slow download.
pub const FILE_DEADLINE: Duration = Duration::from_secs(60 * 60);

/// Fetches over HTTPS only, redirects included (the client refuses a hop to plain HTTP). It
/// sends no cookie, token or identifier, and resumes a dropped connection.
pub struct HttpFetch {
    http: Http,
    stop: Stop,
    deadline: Duration,
}

impl HttpFetch {
    /// One install's fetcher: once cancelled it stays so. Connects to nothing yet.
    pub fn new() -> Result<HttpFetch, String> {
        Ok(HttpFetch { http: Http::new(USER_AGENT)?, stop: Stop::default(), deadline: FILE_DEADLINE })
    }

    /// The same fetcher, with `deadline` as the longest one file may take ([`FILE_DEADLINE`]).
    #[must_use]
    pub fn with_deadline(mut self, deadline: Duration) -> HttpFetch {
        self.deadline = deadline;
        self
    }
}

impl Fetch for HttpFetch {
    fn fetch(&self, file: &ModelFile, dest: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<(), String> {
        // Plain HTTP only from this computer itself (the tests' servers).
        if !file.url.starts_with("https://") && !is_loopback(&file.url) {
            return Err("its address is not HTTPS".into());
        }
        let started = Instant::now();
        let timed_out = std::cell::Cell::new(false);
        let mut report = |t: Transfer| {
            let (Transfer::Bytes { done, .. } | Transfer::Reconnecting { done, .. }) = t;
            if started.elapsed() > self.deadline {
                timed_out.set(true);
                self.stop.cancel();
            } else if !progress(done) {
                self.stop.cancel();
            }
        };
        let result = self.http.download(&file.url, dest, file.size, &file.sha256, &self.stop, &mut report);
        match result {
            Err(_) if timed_out.get() => {
                let secs = self.deadline.as_secs();
                let limit = if secs >= 120 { format!("{} minutes", secs / 60) } else { format!("{secs} seconds") };
                Err(format!("it took longer than {limit}; check the network and try again"))
            }
            Err(e) if e == craft_update::protocol::PAUSED => Err("the connection was lost; check the network and try again".into()),
            other => other,
        }
    }

    fn cancel(&self) {
        self.stop.cancel();
    }
}

#[cfg(test)]
mod tests;
