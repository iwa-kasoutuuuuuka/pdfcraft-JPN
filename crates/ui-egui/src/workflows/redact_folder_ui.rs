//! Protect ▸ Redact a folder: choose a folder and the kinds of personal information, scan it on a
//! worker thread, look through the hits (masked unless asked), save the report as CSV, check the
//! hits to remove, and redact them into checked copies in another folder.
//!
//! The logic is `pdfcraft_engine::redact_folder`; this is the dialog and the background runs. The
//! dialog always says what the scan cannot find (text in images, text OCR misread).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use egui::{Align, Layout};
use pdfcraft_engine::redact_folder::{self, ApplyReport, ApplyStatus, CsvLabels, RedactFolderOptions, ScanReport, ScanStatus};
use pdfcraft_engine::{PII_CATEGORIES, PII_DEFAULT_CATEGORIES, PiiCategory};

use crate::theme::{self, Tokens};
use crate::{PdfCraftApp, widgets};

/// What a finished run handed back.
pub enum Outcome {
    Scan(Result<ScanReport, String>),
    Apply(Result<ApplyReport, String>),
}

/// What the worker shares with the interface.
#[derive(Default)]
pub struct RedactFolderRun {
    pub done: usize,
    pub total: usize,
    pub current: String,
    pub cancel: bool,
    pub result: Option<Outcome>,
}

/// The dialog's choices, the last scan and the last redaction.
pub struct RedactFolderState {
    pub folder: Option<PathBuf>,
    pub recursive: bool,
    /// Checked categories, in the order of [`PII_CATEGORIES`].
    pub categories: [bool; 5],
    /// Show the values in the list as found, not masked.
    pub show_values: bool,
    /// Write the values into the CSV report as found, not masked.
    pub report_values: bool,
    pub output_dir: Option<PathBuf>,
    /// The options the last scan ran with (the redaction takes the same folder).
    pub scanned_with: Option<RedactFolderOptions>,
    pub scan: Option<ScanReport>,
    /// Ids of the hits the person checked. Nothing is checked until they check it.
    pub confirmed: HashSet<String>,
    pub applied: Option<ApplyReport>,
    /// Why the last run could not start.
    pub error: Option<String>,
    pub run: Option<Arc<Mutex<RedactFolderRun>>>,
}

impl Default for RedactFolderState {
    fn default() -> Self {
        Self {
            folder: None,
            recursive: true,
            categories: PII_CATEGORIES.map(|c| PII_DEFAULT_CATEGORIES.contains(&c)),
            show_values: false,
            report_values: false,
            output_dir: None,
            scanned_with: None,
            scan: None,
            confirmed: HashSet::new(),
            applied: None,
            error: None,
            run: None,
        }
    }
}

impl RedactFolderState {
    fn chosen_categories(&self) -> Vec<PiiCategory> {
        PII_CATEGORIES.iter().zip(self.categories).filter(|(_, on)| *on).map(|(c, _)| *c).collect()
    }
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

fn category_label(c: PiiCategory) -> &'static str {
    match c {
        PiiCategory::MyNumber => tl!("My Number (individual number)"),
        PiiCategory::Phone => tl!("Phone numbers (Japan)"),
        PiiCategory::PostalCode => tl!("Postal codes (Japan)"),
        PiiCategory::Email => tl!("Email addresses (personal information)"),
        PiiCategory::Address => tl!("Street addresses (Japan, approximate)"),
    }
}

/// The CSV's words in the interface language.
fn csv_labels() -> CsvLabels {
    CsvLabels {
        notice: tl!(redact_folder::NOT_DETECTED).to_string(),
        masked: tl!(redact_folder::MASKED_NOTE).to_string(),
        headers: [tl!("File"), tl!("Page"), tl!("Category"), tl!("Value"), tl!("Id"), tl!("Remarks")].map(String::from),
        categories: PII_CATEGORIES.map(|c| category_label(c).to_string()),
        no_text: tl!("No text on these pages (scanned images?): personal information on them is not detected. Run OCR a folder first.").to_string(),
        incomplete: tl!("The text of these pages was too large to read whole: a hit may be missing.").to_string(),
        skipped: tl!("Skipped").to_string(),
        failed: tl!("Could not be read").to_string(),
        stopped: tl!("The scan was stopped: later files were not searched.").to_string(),
        hit_limit: tl!("The report reached its limit of hits: later files were not searched.").to_string(),
    }
}

/// One line about a scan.
pub(crate) fn scan_summary(report: &ScanReport) -> String {
    let mut msg = crate::i18n::fmt(
        tl!("{hits} items found in {files} files; {skipped} skipped, {failed} could not be read"),
        &[
            ("hits", &report.hits.to_string()),
            ("files", &report.scanned.to_string()),
            ("skipped", &report.skipped.to_string()),
            ("failed", &report.failed.to_string()),
        ],
    );
    if report.pages_without_text > 0 {
        msg.push_str(&crate::i18n::fmt(tl!("; {n} pages without text were not searched"), &[("n", &report.pages_without_text.to_string())]));
    }
    if report.cancelled {
        msg.push_str(tl!("; stopped before the end"));
    }
    msg
}

/// One line about a redaction run.
pub(crate) fn apply_summary(report: &ApplyReport) -> String {
    let mut msg = crate::i18n::fmt(
        tl!("{ok} redacted copies written and verified, {skipped} skipped, {failed} not redacted"),
        &[("ok", &report.redacted.to_string()), ("skipped", &report.skipped.to_string()), ("failed", &report.failed.to_string())],
    );
    if report.cancelled {
        msg.push_str(tl!("; stopped before the end"));
    }
    msg
}

/// The warning every view of the dialog shows.
fn not_detected(ui: &mut egui::Ui, t: &Tokens) {
    ui.label(egui::RichText::new(tl!(redact_folder::NOT_DETECTED)).small().color(t.text));
}

/// Dialog body; returns true to close.
pub(crate) fn body(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    ui.set_width(620.0);
    ui.label(egui::RichText::new(tl!("Redact a Folder")).font(theme::semibold(18.0)));
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(tl!(
            "Finds personal information in every PDF of a folder and lists it. Nothing is changed: the items you check are redacted into copies in another folder, and each copy is verified."
        ))
        .small()
        .color(t.text_faint),
    );
    ui.add_space(4.0);
    not_detected(ui, t);
    ui.add_space(8.0);
    if let Some(run) = app.redact_folder.run.clone() {
        let (done, total, current, finished) =
            run.lock().map_or((0, 0, String::new(), true), |r| (r.done, r.total, r.current.clone(), r.result.is_some()));
        if !finished {
            let fraction = if total == 0 { 0.0 } else { done as f32 / total as f32 };
            ui.add(egui::ProgressBar::new(fraction).text(crate::i18n::fmt(
                tl!("File {d} of {t}"),
                &[("d", &(done + 1).min(total.max(1)).to_string()), ("t", &total.max(1).to_string())],
            )));
            ui.label(egui::RichText::new(current).small().color(t.text_muted));
            ui.add_space(8.0);
            let mut close = false;
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::pill_button(ui, tl!("Stop"), false).clicked()
                    && let Ok(mut r) = run.lock()
                {
                    r.cancel = true;
                }
                if widgets::pill_button(ui, tl!("Close"), false).on_hover_text(tl!("The run continues in the background")).clicked() {
                    close = true;
                }
            });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
            return close;
        }
        app.poll_redact_folder();
    }
    if let Some(e) = app.redact_folder.error.clone() {
        ui.label(egui::RichText::new(crate::i18n::t(&e).to_string()).color(t.text));
        ui.add_space(6.0);
    }
    if app.redact_folder.applied.is_some() {
        return applied_view(ui, app, t);
    }
    if app.redact_folder.scan.is_some() {
        return scan_view(ui, app, t);
    }
    options_view(ui, app, t)
}

/// Before a scan: the folder and what to look for.
fn options_view(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    let (mut pick_folder, mut start, mut close) = (false, false, false);
    let s = &mut app.redact_folder;
    ui.horizontal(|ui| {
        ui.label(tl!("Folder"));
        match &s.folder {
            Some(f) => ui.monospace(f.display().to_string()),
            None => ui.label(egui::RichText::new(tl!("None chosen")).color(t.text_muted)),
        };
        if widgets::pill_button(ui, tl!("Choose folder…"), false).clicked() {
            pick_folder = true;
        }
    });
    ui.add(widgets::checkbox(&mut s.recursive, tl!("Include subfolders")));
    ui.add_space(6.0);
    ui.label(egui::RichText::new(tl!("Look for")).font(theme::semibold(12.5)));
    for (on, c) in s.categories.iter_mut().zip(PII_CATEGORIES) {
        ui.add(widgets::checkbox(on, category_label(c)));
    }
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(tl!("Password-protected and damaged files are skipped or reported; the rest are still done."))
            .small()
            .color(t.text_faint),
    );
    ui.add_space(8.0);
    let ready = s.folder.is_some() && s.categories.iter().any(|c| *c);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if ui.add_enabled_ui(ready, |ui| widgets::pill_button(ui, tl!("Find personal information"), true)).inner.clicked() {
            start = true;
        }
        if widgets::pill_button(ui, tl!("Cancel"), false).clicked() {
            close = true;
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    if pick_folder {
        let dialog = rfd::AsyncFileDialog::new().set_title(tl!("Choose the folder of PDF files").to_string());
        app.ask_one(crate::pickers::Ask::Folder(dialog), None, |app, dir| app.redact_folder.folder = Some(dir));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = pick_folder;
    if start {
        app.start_redact_folder_scan();
    }
    close
}

/// After a scan: the hits to check, the report, and where the copies go.
fn scan_view(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    let (mut save_report, mut pick_output, mut redact, mut close) = (false, false, false, false);
    let s = &mut app.redact_folder;
    let Some(report) = s.scan.clone() else { return false };
    ui.label(egui::RichText::new(scan_summary(&report)).font(theme::semibold(13.0)));
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add(widgets::checkbox(&mut s.show_values, tl!("Show the values")));
        if widgets::pill_button(ui, tl!("Check all"), false).clicked() {
            s.confirmed = report.ids().map(str::to_string).collect();
        }
        if widgets::pill_button(ui, tl!("Uncheck all"), false).clicked() {
            s.confirmed.clear();
        }
    });
    egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
        for f in &report.files {
            let name = f.relative.to_string_lossy().into_owned();
            match &f.status {
                ScanStatus::Scanned { hits, pages_without_text, .. } => {
                    if hits.is_empty() && pages_without_text.is_empty() {
                        continue;
                    }
                    ui.label(egui::RichText::new(&name).strong());
                    for h in hits {
                        let mut on = s.confirmed.contains(&h.id);
                        let value = if s.show_values { h.text.clone() } else { redact_folder::mask(&h.text) };
                        let label = format!(
                            "{}  {}  {}",
                            crate::i18n::fmt(tl!("Page {n}"), &[("n", &(h.page + 1).to_string())]),
                            category_label(h.category),
                            value
                        );
                        if ui.add(widgets::checkbox(&mut on, label.as_str())).changed() {
                            if on {
                                s.confirmed.insert(h.id.clone());
                            } else {
                                s.confirmed.remove(&h.id);
                            }
                        }
                    }
                    if !pages_without_text.is_empty() {
                        ui.label(
                            egui::RichText::new(crate::i18n::fmt(
                                tl!("{n} pages have no text and were not searched (scanned images?). Run OCR a folder first."),
                                &[("n", &pages_without_text.len().to_string())],
                            ))
                            .small()
                            .color(t.text_muted),
                        );
                    }
                }
                ScanStatus::Skipped(why) | ScanStatus::Failed(why) => {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            egui::RichText::new(if matches!(f.status, ScanStatus::Skipped(_)) { tl!("Skipped") } else { tl!("Could not be read") })
                                .strong(),
                        );
                        ui.label(name.as_str());
                        ui.label(egui::RichText::new(crate::i18n::t(why)).small().color(t.text_muted));
                    });
                }
            }
        }
    });
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        if widgets::pill_button(ui, tl!("Save report (CSV)…"), false).clicked() {
            save_report = true;
        }
        ui.add(widgets::checkbox(&mut s.report_values, tl!("Include the values in the report (masked otherwise)")));
    });
    ui.add_space(6.0);
    ui.label(egui::RichText::new(tl!("Save the redacted copies in")).font(theme::semibold(12.5)));
    ui.horizontal(|ui| {
        match &s.output_dir {
            Some(f) => ui.monospace(f.display().to_string()),
            None => ui.label(egui::RichText::new(tl!("None chosen")).color(t.text_muted)),
        };
        if widgets::pill_button(ui, tl!("Choose folder…"), false).clicked() {
            pick_output = true;
        }
    });
    ui.label(
        egui::RichText::new(tl!("The originals are never changed, and a file already in that folder is never replaced.")).small().color(t.text_faint),
    );
    ui.add_space(8.0);
    let checked = s.confirmed.len();
    let ready = checked > 0 && s.output_dir.is_some();
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        let label = crate::i18n::fmt(tl!("Redact {n} checked items into copies"), &[("n", &checked.to_string())]);
        if ui.add_enabled_ui(ready, |ui| widgets::pill_button(ui, label.as_str(), true)).inner.clicked() {
            redact = true;
        }
        if widgets::pill_button(ui, tl!("Close"), false).clicked() {
            close = true;
        }
        if widgets::pill_button(ui, tl!("Another folder"), false).clicked() {
            let s = &mut app.redact_folder;
            s.scan = None;
            s.scanned_with = None;
            s.confirmed.clear();
            s.error = None;
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    {
        if pick_output {
            let dialog = rfd::AsyncFileDialog::new().set_title(tl!("Choose a folder for the redacted copies").to_string());
            app.ask_one(crate::pickers::Ask::Folder(dialog), None, |app, dir| app.redact_folder.output_dir = Some(dir));
        }
        if save_report {
            let dialog = rfd::AsyncFileDialog::new().add_filter("CSV", &["csv"]).set_file_name(format!("{}.csv", tl!("personal-information-report")));
            app.ask_one(crate::pickers::Ask::Save(dialog), None, |app, path| app.save_redact_folder_report(&path));
        }
    }
    #[cfg(target_arch = "wasm32")]
    let _ = (pick_output, save_report);
    if redact {
        app.start_redact_folder_apply();
    }
    close
}

/// After a redaction: what became of each file.
fn applied_view(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    let Some(report) = app.redact_folder.applied.clone() else { return false };
    ui.label(egui::RichText::new(apply_summary(&report)).font(theme::semibold(13.0)));
    ui.add_space(4.0);
    egui::ScrollArea::vertical().max_height(280.0).show(ui, |ui| {
        for f in &report.files {
            let (mark, detail) = match &f.status {
                ApplyStatus::Redacted { output, applied } => (
                    tl!("Redacted and verified"),
                    crate::i18n::fmt(tl!("{n} items, saved as {name}"), &[("n", &applied.to_string()), ("name", &output.display().to_string())]),
                ),
                ApplyStatus::Skipped(why) => (tl!("Skipped"), crate::i18n::t(why).to_string()),
                ApplyStatus::Failed(why) => (tl!("Not redacted"), crate::i18n::t(why).to_string()),
            };
            ui.horizontal_wrapped(|ui| {
                ui.label(egui::RichText::new(mark).strong());
                ui.label(f.relative.as_str());
                ui.label(egui::RichText::new(detail).small().color(t.text_muted));
            });
        }
    });
    ui.add_space(8.0);
    let mut close = false;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if widgets::pill_button(ui, tl!("Close"), true).clicked() {
            close = true;
        }
        if widgets::pill_button(ui, tl!("Back to the list"), false).clicked() {
            app.redact_folder.applied = None;
        }
    });
    close
}

impl PdfCraftApp {
    fn redact_folder_busy(&self) -> bool {
        self.redact_folder.run.as_ref().is_some_and(|r| r.lock().is_ok_and(|r| r.result.is_none()))
    }

    /// Run `work` on a worker thread (inline in tests), reporting through a fresh run.
    fn spawn_redact_folder(&mut self, work: impl FnOnce(Arc<Mutex<RedactFolderRun>>) -> Outcome + Send + 'static) {
        let run = Arc::new(Mutex::new(RedactFolderRun::default()));
        self.redact_folder.run = Some(run.clone());
        self.redact_folder.error = None;
        let lang = crate::i18n::current();
        let job = move || {
            crate::i18n::set_current(lang);
            let outcome = work(run.clone());
            if let Ok(mut r) = run.lock() {
                r.result = Some(outcome);
            }
        };
        if self.run_inline {
            job();
        } else if std::thread::Builder::new().name("pdfcraft-redact-folder".into()).spawn(job).is_err() {
            self.redact_folder.run = None;
            self.notify_tr("Could not start the search");
            return;
        }
        self.poll_redact_folder();
    }

    /// Scan the chosen folder for the checked kinds of personal information.
    pub fn start_redact_folder_scan(&mut self) {
        if self.redact_folder_busy() {
            return;
        }
        let s = &self.redact_folder;
        let Some(folder) = s.folder.clone() else { return };
        let mut options = RedactFolderOptions::new(folder);
        options.recursive = s.recursive;
        options.categories = s.chosen_categories();
        // Copies written earlier into a folder inside this one are not searched again.
        options.skip = s.output_dir.clone();
        self.redact_folder.scanned_with = Some(options.clone());
        self.redact_folder.scan = None;
        self.redact_folder.applied = None;
        self.redact_folder.confirmed.clear();
        self.spawn_redact_folder(move |run| {
            let outcome = pdfcraft_engine::guard(|| redact_folder::scan(&options, |p| progress(&run, p))).unwrap_or_else(Err);
            Outcome::Scan(outcome)
        });
    }

    /// Redact the checked hits into copies in the chosen output folder.
    pub fn start_redact_folder_apply(&mut self) {
        if self.redact_folder_busy() {
            return;
        }
        let s = &self.redact_folder;
        let (Some(options), Some(output)) = (s.scanned_with.clone(), s.output_dir.clone()) else { return };
        // In report order, so the files are done in the order they are listed.
        let confirmed: Vec<String> =
            s.scan.as_ref().map(|r| r.ids().filter(|id| s.confirmed.contains(*id)).map(str::to_string).collect()).unwrap_or_default();
        if confirmed.is_empty() {
            return;
        }
        self.redact_folder.applied = None;
        self.spawn_redact_folder(move |run| {
            let outcome = pdfcraft_engine::guard(|| {
                redact_folder::apply(
                    &options,
                    &output,
                    &confirmed,
                    |path, bytes| {
                        if let Some(dir) = path.parent() {
                            std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                        }
                        crate::editing::write_atomically(&path.to_string_lossy(), bytes).map_err(|e| format!("{}: {e}", path.display()))
                    },
                    |p| progress(&run, p),
                )
            })
            .unwrap_or_else(Err);
            Outcome::Apply(outcome)
        });
    }

    /// Write the last scan's report as CSV to `path`.
    pub fn save_redact_folder_report(&mut self, path: &Path) {
        let Some(report) = &self.redact_folder.scan else { return };
        let bytes = redact_folder::report_csv(report, self.redact_folder.report_values, &csv_labels());
        match crate::editing::write_atomically(&path.to_string_lossy(), &bytes) {
            Ok(()) => self.notify(crate::i18n::fmt(tl!("Saved the report as {name}"), &[("name", &file_name(path))])),
            Err(e) => self.notify(format!("{}: {e}", path.display())),
        }
    }

    /// Take a finished run's result: shown in the dialog, and said in a notice if it is not open.
    pub(crate) fn poll_redact_folder(&mut self) {
        let Some(run) = self.redact_folder.run.clone() else { return };
        let result = run.lock().ok().and_then(|mut r| r.result.take());
        let Some(result) = result else {
            if let Some(ctx) = &self.ctx {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
            return;
        };
        self.redact_folder.run = None;
        let notice = match result {
            Outcome::Scan(Ok(report)) => {
                let line = scan_summary(&report);
                self.redact_folder.scan = Some(report);
                line
            }
            Outcome::Apply(Ok(report)) => {
                let line = apply_summary(&report);
                self.redact_folder.applied = Some(report);
                line
            }
            Outcome::Scan(Err(e)) | Outcome::Apply(Err(e)) => {
                self.redact_folder.error = Some(e.clone());
                crate::i18n::t(&e).to_string()
            }
        };
        if !matches!(self.dialog, Some(crate::Dialog::RedactFolder)) {
            self.notify(notice);
        }
    }
}

/// Report progress; `false` once the person pressed Stop.
fn progress(run: &Mutex<RedactFolderRun>, p: pdfcraft_engine::ocr_folder::Progress<'_>) -> bool {
    match run.lock() {
        Ok(mut r) => {
            r.done = p.done;
            r.total = p.total;
            r.current = file_name(p.current);
            !r.cancel
        }
        Err(_) => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_checked_and_the_values_are_masked_by_default() {
        let s = RedactFolderState::default();
        assert!(s.confirmed.is_empty() && !s.show_values && !s.report_values);
        assert_eq!(s.chosen_categories(), PII_DEFAULT_CATEGORIES.to_vec());
    }
}
