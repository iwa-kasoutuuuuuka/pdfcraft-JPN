//! Preferences ▸ Text recognition: downloading the optional PP-OCRv5 models.
//!
//! Nothing here connects to anything until the user presses Download, and what that will fetch
//! (the addresses, the size, the licence, the folder) is on screen before they do. The files
//! are checked and put in place by `pdfcraft_ocr::ppocr_install`.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use pdfcraft_engine::ocr::ppocr_install::{self, Fetch, InstallError};

use crate::dialogs::preferences::PrefSearchContext;
use crate::i18n::fmt;
use crate::theme::Tokens;
use crate::{PdfCraftApp, widgets};

/// Makes the fetcher of one download.
pub type MakeFetch = Arc<dyn Fn() -> Result<Arc<dyn Fetch>, String> + Send + Sync>;

/// The models' download: how it is made, the one running, and why the last one failed.
#[derive(Default)]
pub struct OcrModels {
    /// Stands in for the network (tests).
    pub make_fetch: Option<MakeFetch>,
    /// Stands in for the folder downloaded models are kept in (tests).
    pub root: Option<PathBuf>,
    /// Stands in for whether the models are installed (tests).
    pub installed: Option<bool>,
    run: Option<Run>,
    error: Option<String>,
}

/// A download in progress, on its own thread.
struct Run {
    fetch: Arc<dyn Fetch>,
    cancel: Arc<AtomicBool>,
    state: Arc<Mutex<State>>,
}

#[derive(Default)]
struct State {
    done: u64,
    total: u64,
    result: Option<Result<(), InstallError>>,
}

impl OcrModels {
    /// Whether a download is running (or being cancelled).
    pub fn running(&self) -> bool {
        self.run.is_some()
    }

    fn installed(&self) -> bool {
        self.installed.unwrap_or_else(pdfcraft_engine::ocr::ppocr_offered)
    }

    fn root(&self) -> Option<PathBuf> {
        self.root.clone().or_else(ppocr_install::user_dir)
    }

    fn cancel(&self) {
        if let Some(run) = &self.run {
            // The flag first: the installer asks it when the fetch stops.
            run.cancel.store(true, Ordering::SeqCst);
            run.fetch.cancel();
        }
    }
}

/// `bytes` in megabytes, as the files' pages and the packages count them.
fn mb(bytes: u64) -> String {
    format!("{:.1}", bytes as f64 / 1e6)
}

impl PdfCraftApp {
    /// Download the models, because the user just asked for it.
    fn start_model_download(&mut self) {
        if self.ocr_models.running() {
            return;
        }
        self.ocr_models.error = None;
        let Some(root) = self.ocr_models.root() else {
            self.ocr_models.error = Some(tl!("There is no folder to save the models in.").to_string());
            return;
        };
        let made = match &self.ocr_models.make_fetch {
            Some(make) => make(),
            None => pdfcraft_platform::model_fetch::HttpFetch::new().map(|f| Arc::new(f) as Arc<dyn Fetch>),
        };
        let fetch = match made {
            Ok(f) => f,
            Err(e) => {
                self.ocr_models.error = Some(e);
                return;
            }
        };
        let files = ppocr_install::files();
        let state = Arc::new(Mutex::new(State { total: ppocr_install::total_size(&files), ..Default::default() }));
        let run = Run { fetch: fetch.clone(), cancel: Arc::new(AtomicBool::new(false)), state: state.clone() };
        let (cancel, ctx) = (run.cancel.clone(), self.ctx.clone());
        let work = move || {
            let mut painted = Instant::now();
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                ppocr_install::install(&root, &files, fetch.as_ref(), &mut |done, total| {
                    let mut s = state.lock().unwrap_or_else(|e| e.into_inner());
                    (s.done, s.total) = (done, total);
                    drop(s);
                    // A few times a second: it is called for every piece received.
                    if let Some(ctx) = ctx.as_ref().filter(|_| painted.elapsed() > Duration::from_millis(150)) {
                        painted = Instant::now();
                        ctx.request_repaint();
                    }
                    !cancel.load(Ordering::SeqCst)
                })
                .map(|_| ())
            }))
            .unwrap_or_else(|_| Err(InstallError::Io(root.display().to_string(), "the download stopped unexpectedly".into())));
            state.lock().unwrap_or_else(|e| e.into_inner()).result = Some(result);
            if let Some(ctx) = &ctx {
                ctx.request_repaint();
            }
        };
        match std::thread::Builder::new().name("model-download".into()).spawn(work) {
            Ok(_) => self.ocr_models.run = Some(run),
            Err(e) => self.ocr_models.error = Some(e.to_string()),
        }
    }

    /// Take a finished download's result (each frame, whether or not Preferences is open).
    pub(crate) fn poll_model_download(&mut self) {
        let Some(run) = &self.ocr_models.run else { return };
        let Some(result) = run.state.lock().unwrap_or_else(|e| e.into_inner()).result.take() else { return };
        self.ocr_models.run = None;
        match result {
            Ok(()) => {
                pdfcraft_engine::ocr::ppocr_models_changed();
                self.notify_tr("PP-OCRv5 is ready to use");
            }
            Err(InstallError::Cancelled) => self.notify_tr("The download was cancelled; nothing was saved"),
            Err(e) => {
                let why = fmt(tl!("The PP-OCRv5 models were not installed: {why}"), &[("why", &e.to_string())]);
                self.ocr_models.error = Some(why.clone());
                self.notify(why);
            }
        }
    }
}

/// Where the models are not installed: what a download would fetch and the button that starts
/// it, or the running download. False when they are installed and nothing is running, so the
/// caller shows its settings instead.
pub(crate) fn section(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens, ctx: &mut PrefSearchContext) -> bool {
    if let Some(run) = &app.ocr_models.run {
        let (done, total) = {
            let s = run.state.lock().unwrap_or_else(|e| e.into_inner());
            (s.done, s.total)
        };
        let stopping = run.cancel.load(Ordering::SeqCst);
        let fraction = if total == 0 { 0.0 } else { (done as f64 / total as f64) as f32 };
        let text = if stopping {
            tl!("Cancelling…").to_string()
        } else {
            fmt(tl!("Downloading: {done} of {total} MB"), &[("done", &mb(done)), ("total", &mb(total))])
        };
        ui.add(egui::ProgressBar::new(fraction).text(text));
        ui.add_space(6.0);
        if ui.add_enabled_ui(!stopping, |ui| widgets::pill_button(ui, tl!("Cancel download"), false)).inner.clicked() {
            app.ocr_models.cancel();
        }
        ui.ctx().request_repaint_after(Duration::from_millis(250));
        return true;
    }
    if app.ocr_models.installed() {
        return false;
    }
    let files = ppocr_install::files();
    let size = mb(ppocr_install::total_size(&files));
    ctx.label_primary(ui, tl!("PP-OCRv5 reads Japanese and Chinese most accurately, vertical text too. Its models are not part of PdfCraft."), t);
    ctx.label_secondary(
        ui,
        &fmt(
            tl!("Size: {size} MB. Licence: {licence}. Made by {author}."),
            &[("size", &size), ("licence", ppocr_install::LICENCE), ("author", ppocr_install::AUTHOR)],
        ),
        t,
    );
    ctx.label_secondary(ui, tl!("They are downloaded from:"), t);
    for file in &files {
        ctx.label_secondary(ui, &format!("{} ({} MB)", file.url, mb(file.size)), t);
    }
    if let Some(root) = app.ocr_models.root() {
        ctx.label_secondary(
            ui,
            &fmt(tl!("They are saved in {folder}"), &[("folder", &ppocr_install::installed_dir(&root).display().to_string())]),
            t,
        );
    }
    ctx.label_secondary(
        ui,
        tl!(
            "Nothing is downloaded until you press the button. Your documents and personal details are not sent; like any download, the server sees your IP address. Once installed, Automatic reads Japanese and Chinese with PP-OCRv5."
        ),
        t,
    );
    if let Some(error) = &app.ocr_models.error {
        ui.add_space(4.0);
        ctx.label_primary(ui, error, t);
    }
    ui.add_space(6.0);
    if widgets::pill_button(ui, &fmt(tl!("Download PP-OCRv5 ({size} MB)"), &[("size", &size)]), false).clicked() {
        app.start_model_download();
    }
    true
}

#[cfg(test)]
mod tests;
