//! Edit ▸ Search a folder: find a word or phrase in every PDF of a folder, with Japanese notation
//! variants ignored by default. The dialog takes the folder and the query, runs the search on a
//! worker thread with its progress and Stop, then lists the matches by file with the text around
//! them; clicking one opens its file at that page.
//!
//! The search is `pdfcraft_engine::folder_search`. It only reads the files. The worker reports
//! through a shared [`SearchRun`], which the dialog reads while it is open and
//! [`PdfCraftApp::poll_folder_search`] reads when it is not.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use egui::text::LayoutJob;
use egui::{Align, Color32, FontId, Layout, TextFormat};
use pdfcraft_engine::folder_search::{FileStatus, SearchOptions, SearchReport};

use crate::theme::{self, Tokens};
use crate::{PdfCraftApp, widgets};

/// Results listed in the dialog; the rest are counted.
const SHOWN: usize = 2000;

/// The dialog's choices, the running search and its last result.
pub struct FolderSearchState {
    pub folder: Option<PathBuf>,
    pub query: String,
    pub recursive: bool,
    pub case_sensitive: bool,
    pub whole_words: bool,
    pub ignore_variants: bool,
    /// Put the cursor in the query box when the dialog next shows.
    pub focus: bool,
    pub run: Option<Arc<Mutex<SearchRun>>>,
    /// The last finished search, shown until the next starts.
    pub report: Option<Result<SearchReport, String>>,
}

impl Default for FolderSearchState {
    fn default() -> Self {
        Self {
            folder: None,
            query: String::new(),
            recursive: true,
            case_sensitive: false,
            whole_words: false,
            ignore_variants: true,
            focus: true,
            run: None,
            report: None,
        }
    }
}

/// What the worker shares with the interface.
#[derive(Default)]
pub struct SearchRun {
    pub done: usize,
    pub total: usize,
    pub hits: usize,
    pub current: String,
    pub cancel: bool,
    pub result: Option<Result<SearchReport, String>>,
}

fn file_name(path: &Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

/// One line of the summary.
pub(crate) fn summary_line(report: &SearchReport) -> String {
    let mut msg = crate::i18n::fmt(
        tl!("Matches: {n} · files with matches: {f} · files searched: {s}"),
        &[("n", &report.hits.len().to_string()), ("f", &report.files_with_hits().to_string()), ("s", &report.searched.to_string())],
    );
    if report.truncated {
        msg.push_str(tl!("; only the first results are listed"));
    }
    if report.cancelled {
        msg.push_str(tl!("; stopped before the end"));
    }
    msg
}

/// Dialog body; returns true to close.
pub(crate) fn body(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    ui.set_width(600.0);
    ui.label(egui::RichText::new(tl!("Search a Folder")).font(theme::semibold(18.0)));
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(tl!("Finds a word or phrase in every PDF of a folder. The files are only read, never changed."))
            .small()
            .color(t.text_faint),
    );
    ui.add_space(8.0);
    // Running: progress and Stop.
    if let Some(run) = app.folder_search.run.clone() {
        let (done, total, hits, current, finished) =
            run.lock().map_or((0, 0, 0, String::new(), true), |r| (r.done, r.total, r.hits, r.current.clone(), r.result.is_some()));
        if !finished {
            let fraction = if total == 0 { 0.0 } else { done as f32 / total as f32 };
            ui.add(egui::ProgressBar::new(fraction).text(crate::i18n::fmt(
                tl!("File {d} of {t} · matches so far: {n}"),
                &[("d", &(done + 1).min(total.max(1)).to_string()), ("t", &total.max(1).to_string()), ("n", &hits.to_string())],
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
                if widgets::pill_button(ui, tl!("Close"), false).on_hover_text(tl!("The search continues in the background")).clicked() {
                    close = true;
                }
            });
            ui.ctx().request_repaint_after(std::time::Duration::from_millis(200));
            return close;
        }
        app.poll_folder_search();
    }
    if let Some(report) = app.folder_search.report.clone() {
        return results(ui, app, t, report);
    }
    options(ui, app, t)
}

/// The choices and Search.
fn options(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    let mut pick_folder = false;
    let mut start = false;
    let mut close = false;
    let s = &mut app.folder_search;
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
    let l = ui.label(tl!("What word or phrase would you like to search for?"));
    let r = ui
        .add(widgets::line(&mut s.query).id(egui::Id::unique("folder-search-query")).hint_text(tl!("Search")).desired_width(f32::INFINITY))
        .accessible_name(tl!("Search"))
        .labelled_by(l.id);
    if s.focus {
        r.request_focus();
        s.focus = false;
    }
    let entered = r.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
    ui.horizontal(|ui| {
        ui.add(widgets::checkbox(&mut s.whole_words, tl!("Whole words only")));
        ui.add(widgets::checkbox(&mut s.case_sensitive, tl!("Case-sensitive")));
    });
    ui.add(widgets::checkbox(&mut s.ignore_variants, tl!("Ignore Japanese variants")));
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(tl!("Password-protected and damaged files are listed and skipped. Scans without a text layer can't be searched until OCR a folder makes them searchable."))
            .small()
            .color(t.text_faint),
    );
    ui.add_space(8.0);
    let ready = s.folder.is_some() && !s.query.trim().is_empty();
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if ui.add_enabled_ui(ready, |ui| widgets::pill_button(ui, tl!("Search"), true)).inner.clicked() {
            start = true;
        }
        if widgets::pill_button(ui, tl!("Cancel"), false).clicked() {
            close = true;
        }
    });
    // The folder picker exists only on the desktop (the web build has no folders to choose).
    #[cfg(not(target_arch = "wasm32"))]
    if pick_folder {
        let dialog = rfd::AsyncFileDialog::new().set_title(tl!("Choose the folder of PDF files").to_string());
        app.ask_one(crate::pickers::Ask::Folder(dialog), None, |app, dir| app.folder_search.folder = Some(dir));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = pick_folder;
    if start || (entered && ready) {
        app.start_folder_search();
        close = false;
    }
    close
}

/// The summary and the matches by file; clicking one opens it at its page.
fn results(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens, report: Result<SearchReport, String>) -> bool {
    let mut open: Option<(PathBuf, usize)> = None;
    match &report {
        Err(e) => {
            ui.label(egui::RichText::new(e.as_str()).color(t.text));
        }
        Ok(report) => {
            ui.label(egui::RichText::new(summary_line(report)).font(theme::semibold(13.0)));
            let mut notes = Vec::new();
            if report.no_text > 0 {
                notes.push(crate::i18n::fmt(
                    tl!("Files with no text (scans): {n}. Scan & OCR ▸ OCR a folder makes them searchable."),
                    &[("n", &report.no_text.to_string())],
                ));
            }
            if report.skipped + report.failed > 0 {
                notes.push(crate::i18n::fmt(
                    tl!("Files that could not be searched: {n} (listed below)"),
                    &[("n", &(report.skipped + report.failed).to_string())],
                ));
            }
            for note in notes {
                ui.label(egui::RichText::new(note).small().color(t.text_muted));
            }
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(360.0).auto_shrink([false, true]).show(ui, |ui| {
                let mut last: Option<&Path> = None;
                for hit in report.hits.iter().take(SHOWN) {
                    if last != Some(hit.path.as_path()) {
                        ui.add_space(4.0);
                        ui.label(egui::RichText::new(hit.relative.display().to_string()).font(theme::semibold(12.5)))
                            .on_hover_text(hit.path.display().to_string());
                        last = Some(hit.path.as_path());
                    }
                    let font = FontId::new(12.5, egui::FontFamily::Proportional);
                    let plain = TextFormat { font_id: font.clone(), color: t.text_muted, ..Default::default() };
                    let mut job = LayoutJob::default();
                    job.append(&crate::i18n::fmt(tl!("p. {page}"), &[("page", &(hit.page + 1).to_string())]), 0.0, plain.clone());
                    job.append(&format!("  …{}", hit.before), 0.0, plain.clone());
                    job.append(
                        &hit.text,
                        0.0,
                        TextFormat {
                            font_id: theme::semibold(12.5),
                            color: t.text,
                            background: Color32::from_rgba_unmultiplied(255, 214, 0, 90),
                            ..Default::default()
                        },
                    );
                    job.append(&format!("{}…", hit.after), 0.0, plain);
                    job.wrap.max_width = ui.available_width();
                    if ui.add(egui::Button::selectable(false, job).wrap()).on_hover_text(tl!("Open this page")).clicked() {
                        open = Some((hit.path.clone(), hit.page));
                    }
                }
                let problems: Vec<_> = report
                    .files
                    .iter()
                    .filter(|f| matches!(f.status, FileStatus::Skipped(_) | FileStatus::Failed(_) | FileStatus::NoText { .. }))
                    .collect();
                if !problems.is_empty() {
                    ui.add_space(8.0);
                    ui.label(egui::RichText::new(tl!("Files not searched")).font(theme::semibold(12.5)));
                    for f in problems {
                        let (mark, detail) = match &f.status {
                            FileStatus::NoText { .. } => (tl!("No text"), String::new()),
                            FileStatus::Skipped(why) => (tl!("Skipped"), why.clone()),
                            FileStatus::Failed(why) => (tl!("Could not be read"), why.clone()),
                            FileStatus::Searched { .. } => continue,
                        };
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(mark).strong());
                            ui.label(f.relative.display().to_string());
                            ui.label(egui::RichText::new(detail).small().color(t.text_muted));
                        });
                    }
                }
            });
        }
    }
    ui.add_space(8.0);
    let mut close = false;
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if widgets::pill_button(ui, tl!("Close"), true).clicked() {
            close = true;
        }
        if widgets::pill_button(ui, tl!("New search"), false).clicked() {
            app.folder_search.report = None;
            app.folder_search.focus = true;
        }
    });
    if let Some((path, page)) = open {
        // The results stay: Edit ▸ Search a folder shows them again.
        app.open_folder_search_hit(&path, page);
        close = true;
    }
    close
}

impl PdfCraftApp {
    /// Start the search with the dialog's choices, on a worker thread (inline in tests).
    pub fn start_folder_search(&mut self) {
        if self.folder_search.run.as_ref().is_some_and(|r| r.lock().is_ok_and(|r| r.result.is_none())) {
            self.notify_tr("A folder search is already running");
            return;
        }
        let s = &self.folder_search;
        let Some(folder) = s.folder.clone() else { return };
        let mut options = SearchOptions::new(folder, s.query.trim());
        options.recursive = s.recursive;
        options.case_sensitive = s.case_sensitive;
        options.whole_words = s.whole_words;
        options.ignore_variants = s.ignore_variants;
        let run = Arc::new(Mutex::new(SearchRun::default()));
        self.folder_search.report = None;
        self.folder_search.run = Some(run.clone());
        let lang = crate::i18n::current();
        let work = move || {
            crate::i18n::set_current(lang);
            let progress = run.clone();
            let outcome = pdfcraft_engine::guard(|| {
                pdfcraft_engine::folder_search::search(&options, |p| match progress.lock() {
                    Ok(mut r) => {
                        r.done = p.done;
                        r.total = p.total;
                        r.hits = p.hits;
                        r.current = file_name(p.current);
                        !r.cancel
                    }
                    Err(_) => false,
                })
            })
            .unwrap_or_else(Err);
            if let Ok(mut r) = run.lock() {
                r.result = Some(outcome);
            }
        };
        if self.run_inline {
            work();
        } else {
            let spawned = std::thread::Builder::new().name("pdfcraft-folder-search".into()).spawn(work);
            if spawned.is_err() {
                // No worker: clear the run so the dialog does not wait for one forever.
                self.folder_search.run = None;
                self.notify_tr("Could not start the folder search");
                return;
            }
        }
        self.poll_folder_search();
    }

    /// Take a finished search's result: the list for the dialog, a notice if it is not open.
    pub(crate) fn poll_folder_search(&mut self) {
        let Some(run) = self.folder_search.run.clone() else { return };
        let result = run.lock().ok().and_then(|mut r| r.result.take());
        let Some(result) = result else {
            if let Some(ctx) = &self.ctx {
                ctx.request_repaint_after(std::time::Duration::from_millis(250));
            }
            return;
        };
        self.folder_search.run = None;
        let notice = match &result {
            Ok(report) => summary_line(report),
            Err(e) => e.clone(),
        };
        self.folder_search.report = Some(result);
        if !matches!(self.dialog, Some(crate::Dialog::SearchFolder)) {
            self.notify(notice);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_defaults_take_subfolders_and_ignore_japanese_variants() {
        let s = FolderSearchState::default();
        assert!(s.recursive && s.ignore_variants && !s.case_sensitive && !s.whole_words);
    }
}
