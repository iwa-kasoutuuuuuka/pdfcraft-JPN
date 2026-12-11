//! Scan & OCR ▸ Name invoices and receipts (帳票のファイル名づけ): read the date, total and
//! counterparty of every PDF in a folder, review them in an editable table, then copy the files
//! under new names with an index.
//!
//! The reading and copying are `pdfcraft_engine::filing`, on a worker thread. Nothing is copied
//! until the user presses Copy after reviewing; the originals are only read.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use egui::{Align, Layout};
use pdfcraft_engine::filing::{self, ApplyOptions, ApplyReport, ExtractOptions, FolderFields, Row, RowStatus};

use crate::theme::{self, Tokens};
use crate::{PdfCraftApp, widgets};

/// The longest list of names kept in the settings, in bytes.
pub(crate) const MAX_LIST_BYTES: usize = 512 * 1024;

/// One file in the review table: the values as text, as the user edits them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReviewRow {
    /// Copy this one.
    pub include: bool,
    pub path: PathBuf,
    /// The path below the folder read, for display.
    pub relative: String,
    pub date: String,
    pub counterparty: String,
    pub amount: String,
    /// Why fields are empty or need checking, or why the file was not read (English).
    pub notes: Vec<String>,
    /// The file could not be read at all.
    pub unread: bool,
}

impl ReviewRow {
    fn from_fields(path: PathBuf, relative: String, result: &Result<filing::Fields, String>) -> Self {
        match result {
            Ok(f) => ReviewRow {
                include: true,
                path,
                relative,
                date: f.date.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default(),
                counterparty: f.counterparty.clone().unwrap_or_default(),
                amount: f.amount.map(|a| a.to_string()).unwrap_or_default(),
                notes: f.notes.iter().map(|n| (*n).to_string()).collect(),
                unread: false,
            },
            Err(why) => ReviewRow { include: false, path, relative, notes: vec![why.clone()], unread: true, ..Default::default() },
        }
    }

    /// The date typed is not a date.
    pub fn bad_date(&self) -> bool {
        !self.date.trim().is_empty() && filing::parse_date(&self.date).is_none()
    }

    /// The amount typed is not an amount.
    pub fn bad_amount(&self) -> bool {
        !self.amount.trim().is_empty() && filing::parse_amount(&self.amount).is_none()
    }

    /// The row as the engine names it.
    pub fn row(&self) -> Row {
        Row {
            source: self.path.clone(),
            date: filing::parse_date(&self.date),
            counterparty: self.counterparty.trim().to_string(),
            amount: filing::parse_amount(&self.amount),
        }
    }
}

/// The dialog's choices, the review table and the run.
pub struct FilingState {
    pub folder: Option<PathBuf>,
    pub recursive: bool,
    /// The registered counterparties, one per line (kept in the settings).
    pub companies: String,
    /// The user's own company names, one per line (kept in the settings).
    pub own_names: String,
    pub output_dir: Option<PathBuf>,
    pub template: String,
    pub write_index: bool,
    pub rows: Vec<ReviewRow>,
    pub run: Option<Arc<Mutex<FilingRun>>>,
    /// The last copy's outcome, shown until the next starts.
    pub report: Option<Result<ApplyReport, String>>,
    /// Why the folder could not be read.
    pub read_error: Option<String>,
}

impl Default for FilingState {
    fn default() -> Self {
        Self {
            folder: None,
            recursive: false,
            companies: String::new(),
            own_names: String::new(),
            output_dir: None,
            template: filing::DEFAULT_TEMPLATE.into(),
            write_index: true,
            rows: Vec::new(),
            run: None,
            report: None,
            read_error: None,
        }
    }
}

/// What the worker shares with the interface.
#[derive(Default)]
pub struct FilingRun {
    pub done: usize,
    pub total: usize,
    pub current: String,
    pub cancel: bool,
    pub read: Option<Result<FolderFields, String>>,
    pub copied: Option<Result<ApplyReport, String>>,
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name().map_or_else(|| path.to_string_lossy().into_owned(), |n| n.to_string_lossy().into_owned())
}

/// One line of the copy summary.
pub(crate) fn summary_line(report: &ApplyReport) -> String {
    let mut msg = crate::i18n::fmt(
        tl!("{copied} copied, {skipped} skipped, {failed} failed"),
        &[("copied", &report.copied.to_string()), ("skipped", &report.skipped.to_string()), ("failed", &report.failed.to_string())],
    );
    if report.cancelled {
        msg.push_str(tl!("; stopped before the end"));
    }
    msg
}

fn running(ui: &mut egui::Ui, run: &Arc<Mutex<FilingRun>>, t: &Tokens) -> Option<bool> {
    let (done, total, current, finished) =
        run.lock().map_or((0, 0, String::new(), true), |r| (r.done, r.total, r.current.clone(), r.read.is_some() || r.copied.is_some()));
    if finished {
        return None;
    }
    let fraction = if total == 0 { 0.0 } else { done as f32 / total as f32 };
    ui.add(
        egui::ProgressBar::new(fraction)
            .text(crate::i18n::fmt(tl!("File {d} of {t}"), &[("d", &(done + 1).min(total.max(1)).to_string()), ("t", &total.max(1).to_string())])),
    );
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
    Some(close)
}

/// Dialog body; returns true to close.
pub(crate) fn body(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    ui.set_width(960.0);
    ui.label(egui::RichText::new(tl!("Name Invoices and Receipts")).font(theme::semibold(18.0)));
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(tl!(
            "Reads the date, total and counterparty of each PDF, lets you check them, then copies the files under new names. The originals are not changed."
        ))
        .small()
        .color(t.text_faint),
    );
    ui.add_space(8.0);
    if let Some(run) = app.filing.run.clone() {
        if let Some(close) = running(ui, &run, t) {
            return close;
        }
        app.poll_filing();
    }
    if let Some(report) = app.filing.report.clone() {
        return summary(ui, app, &report, t);
    }
    if !app.filing.rows.is_empty() {
        return review(ui, app, t);
    }
    choose(ui, app, t)
}

/// Step 1: the folder and the name lists.
fn choose(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    let mut pick_folder = false;
    let mut start = false;
    let mut close = false;
    let s = &mut app.filing;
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
    ui.columns(2, |cols| {
        if let [left, right] = cols {
            left.label(egui::RichText::new(tl!("Registered counterparties (one per line)")).font(theme::semibold(12.5)));
            left.add(egui::TextEdit::multiline(&mut s.companies).desired_rows(6).desired_width(f32::INFINITY).hint_text("株式会社サンプル商事"));
            left.label(egui::RichText::new(tl!("Checked first, and written in names as you write them here.")).small().color(t.text_faint));
            right.label(egui::RichText::new(tl!("Your own company names (one per line)")).font(theme::semibold(12.5)));
            right.add(egui::TextEdit::multiline(&mut s.own_names).desired_rows(6).desired_width(f32::INFINITY));
            right.label(egui::RichText::new(tl!("Never taken as the counterparty.")).small().color(t.text_faint));
        }
    });
    ui.add_space(4.0);
    ui.label(
        egui::RichText::new(tl!(
            "Only text in the files is read: make scanned files searchable with OCR a folder first. Anything not read with confidence is left empty for you to fill in."
        ))
        .small()
        .color(t.text_faint),
    );
    if let Some(e) = &s.read_error {
        ui.label(egui::RichText::new(crate::i18n::t(e).to_string()).color(t.text));
    }
    ui.add_space(8.0);
    let ready = s.folder.is_some();
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if ui.add_enabled_ui(ready, |ui| widgets::pill_button(ui, tl!("Read the files"), true)).inner.clicked() {
            start = true;
        }
        if widgets::pill_button(ui, tl!("Cancel"), false).clicked() {
            close = true;
        }
    });
    #[cfg(not(target_arch = "wasm32"))]
    if pick_folder {
        let dialog = rfd::AsyncFileDialog::new().set_title(tl!("Choose the folder of invoices and receipts").to_string());
        app.ask_one(crate::pickers::Ask::Folder(dialog), None, |app, dir| app.filing.folder = Some(dir));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = pick_folder;
    if start {
        app.start_filing_read();
    }
    close
}

/// Step 2: the editable table, where the copies go, and Copy.
fn review(ui: &mut egui::Ui, app: &mut PdfCraftApp, t: &Tokens) -> bool {
    let mut pick_output = false;
    let mut copy = false;
    let mut back = false;
    let mut close = false;
    let s = &mut app.filing;
    let template_problem = filing::check_template(&s.template).err();
    let complete =
        s.rows.iter().filter(|r| !r.unread && !r.bad_date() && !r.bad_amount() && filing::preview_name(&s.template, &r.row()).is_ok()).count();
    ui.label(crate::i18n::fmt(
        tl!("{n} files read; {complete} have every field the name needs. Check each value; empty ones were not read with confidence."),
        &[("n", &s.rows.len().to_string()), ("complete", &complete.to_string())],
    ));
    ui.add_space(4.0);
    let template = s.template.clone();
    egui::ScrollArea::both().max_height(340.0).auto_shrink([false, true]).show(ui, |ui| {
        egui::Grid::new("filing_review").striped(true).num_columns(7).spacing([8.0, 4.0]).show(ui, |ui| {
            for h in ["", tl!("File"), tl!("Date"), tl!("Counterparty"), tl!("Amount (yen)"), tl!("New name"), tl!("Notes")] {
                ui.label(egui::RichText::new(h).strong());
            }
            ui.end_row();
            for r in &mut s.rows {
                ui.add_enabled(!r.unread, widgets::checkbox_without_text(&mut r.include));
                ui.label(r.relative.as_str());
                if r.unread {
                    for _ in 0..4 {
                        ui.label("");
                    }
                } else {
                    let red = |bad: bool| if bad { Some(egui::Color32::from_rgb(200, 40, 40)) } else { None };
                    let bad_date = r.bad_date();
                    ui.add(egui::TextEdit::singleline(&mut r.date).desired_width(96.0).hint_text("YYYY-MM-DD").text_color_opt(red(bad_date)));
                    ui.add(egui::TextEdit::singleline(&mut r.counterparty).desired_width(200.0));
                    let bad_amount = r.bad_amount();
                    ui.add(egui::TextEdit::singleline(&mut r.amount).desired_width(90.0).text_color_opt(red(bad_amount)));
                    let preview = if bad_date || bad_amount { Err(String::new()) } else { filing::preview_name(&template, &r.row()) };
                    match preview {
                        Ok(name) => ui.label(egui::RichText::new(name).small()),
                        Err(why) => ui.label(egui::RichText::new(crate::i18n::t(&why).to_string()).small().color(t.text_muted)),
                    };
                }
                let notes: Vec<&str> = r.notes.iter().map(|n| crate::i18n::t(n)).collect();
                ui.label(egui::RichText::new(notes.join(" / ")).small().color(t.text_muted));
                ui.end_row();
            }
        });
    });
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(tl!("Save the copies in"));
        match &s.output_dir {
            Some(f) => ui.monospace(f.display().to_string()),
            None => ui.label(egui::RichText::new(tl!("None chosen")).color(t.text_muted)),
        };
        if widgets::pill_button(ui, tl!("Choose folder…"), false).clicked() {
            pick_output = true;
        }
    });
    ui.horizontal(|ui| {
        ui.label(tl!("Name"));
        ui.add(egui::TextEdit::singleline(&mut s.template).desired_width(280.0));
        ui.label(egui::RichText::new("{date} {counterparty} {amount} {original}").small().color(t.text_faint));
    });
    if template_problem.is_some() {
        ui.label(egui::RichText::new(tl!("The name may use only {date}, {counterparty}, {amount} and {original}")).small().color(t.text));
    }
    ui.add(widgets::checkbox(&mut s.write_index, tl!("Write an index (CSV) of the copies")));
    ui.label(
        egui::RichText::new(tl!(
            "A name already in use gets _2, _3 and so on; no file is replaced. Rows with an empty field the name needs are skipped."
        ))
        .small()
        .color(t.text_faint),
    );
    ui.add_space(8.0);
    let bad = s.rows.iter().any(|r| r.include && (r.bad_date() || r.bad_amount()));
    if bad {
        ui.label(egui::RichText::new(tl!("Fix the values shown in red, or untick their rows.")).small().color(t.text));
    }
    let ready = s.output_dir.is_some() && template_problem.is_none() && !bad && s.rows.iter().any(|r| r.include);
    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
        if ui.add_enabled_ui(ready, |ui| widgets::pill_button(ui, tl!("Copy under the new names"), true)).inner.clicked() {
            copy = true;
        }
        if widgets::pill_button(ui, tl!("Cancel"), false).clicked() {
            close = true;
        }
        if widgets::pill_button(ui, tl!("Back"), false).clicked() {
            back = true;
        }
    });
    if back {
        app.filing.rows.clear();
    }
    #[cfg(not(target_arch = "wasm32"))]
    if pick_output {
        let dialog = rfd::AsyncFileDialog::new().set_title(tl!("Choose a folder for the renamed copies").to_string());
        app.ask_one(crate::pickers::Ask::Folder(dialog), None, |app, dir| app.filing.output_dir = Some(dir));
    }
    #[cfg(target_arch = "wasm32")]
    let _ = pick_output;
    if copy {
        app.start_filing_apply();
    }
    close
}

/// Step 3: what was copied.
fn summary(ui: &mut egui::Ui, app: &mut PdfCraftApp, report: &Result<ApplyReport, String>, t: &Tokens) -> bool {
    match report {
        Err(e) => {
            ui.label(egui::RichText::new(crate::i18n::t(e).to_string()).color(t.text));
        }
        Ok(report) => {
            ui.label(egui::RichText::new(summary_line(report)).font(theme::semibold(13.0)));
            if let Some(index) = &report.index {
                ui.label(crate::i18n::fmt(tl!("Index: {name}"), &[("name", &file_name(index))]));
            }
            ui.add_space(4.0);
            egui::ScrollArea::vertical().max_height(300.0).show(ui, |ui| {
                for r in &report.rows {
                    let (mark, detail) = match &r.status {
                        RowStatus::Copied(path) => (tl!("Copied"), file_name(path)),
                        RowStatus::Skipped(why) => (tl!("Skipped"), crate::i18n::t(why).to_string()),
                        RowStatus::Failed(why) => (tl!("Failed"), why.clone()),
                    };
                    ui.horizontal_wrapped(|ui| {
                        ui.label(egui::RichText::new(mark).strong());
                        ui.label(file_name(&r.row.source));
                        ui.label(egui::RichText::new(detail).small().color(t.text_muted));
                    });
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
        if widgets::pill_button(ui, tl!("Another folder"), false).clicked() {
            app.filing.report = None;
            app.filing.rows.clear();
        }
    });
    close
}

impl PdfCraftApp {
    fn filing_busy(&self) -> bool {
        self.filing.run.as_ref().is_some_and(|r| r.lock().is_ok_and(|r| r.read.is_none() && r.copied.is_none()))
    }

    /// Run `work` on a worker thread (inline in tests) with a fresh shared run.
    fn spawn_filing(&mut self, work: impl FnOnce(Arc<Mutex<FilingRun>>) + Send + 'static) {
        let run = Arc::new(Mutex::new(FilingRun::default()));
        self.filing.run = Some(run.clone());
        let lang = crate::i18n::current();
        let job = move || {
            crate::i18n::set_current(lang);
            work(run);
        };
        if self.run_inline {
            job();
        } else if std::thread::Builder::new().name("pdfcraft-filing".into()).spawn(job).is_err() {
            self.filing.run = None;
            self.notify_tr("Could not start reading the files");
            return;
        }
        self.poll_filing();
    }

    /// Read the fields of the chosen folder's PDFs, on a worker thread.
    pub fn start_filing_read(&mut self) {
        if self.filing_busy() {
            return;
        }
        let Some(folder) = self.filing.folder.clone() else { return };
        let recursive = self.filing.recursive;
        let options = ExtractOptions::from_lists(&self.filing.companies, &self.filing.own_names);
        self.filing.read_error = None;
        self.filing.report = None;
        self.spawn_filing(move |run| {
            let progress = run.clone();
            let outcome = pdfcraft_engine::guard(|| {
                filing::extract_folder(&folder, recursive, filing::MAX_FILES, &options, |done, total, current| match progress.lock() {
                    Ok(mut r) => {
                        r.done = done;
                        r.total = total;
                        r.current = file_name(current);
                        !r.cancel
                    }
                    Err(_) => false,
                })
            })
            .unwrap_or_else(Err);
            if let Ok(mut r) = run.lock() {
                r.read = Some(outcome);
            }
        });
    }

    /// Copy the ticked rows under their new names, on a worker thread.
    pub fn start_filing_apply(&mut self) {
        if self.filing_busy() {
            return;
        }
        let s = &self.filing;
        let Some(output_dir) = s.output_dir.clone() else { return };
        if s.rows.iter().any(|r| r.include && (r.bad_date() || r.bad_amount())) {
            self.notify_tr("Fix the values shown in red, or untick their rows.");
            return;
        }
        let rows: Vec<Row> = s.rows.iter().filter(|r| r.include && !r.unread).map(ReviewRow::row).collect();
        if rows.is_empty() {
            return;
        }
        let options =
            ApplyOptions { output_dir, template: s.template.clone(), index_name: s.write_index.then(|| filing::DEFAULT_INDEX_NAME.to_string()) };
        self.spawn_filing(move |run| {
            let progress = run.clone();
            let outcome = pdfcraft_engine::guard(|| {
                filing::apply(&rows, &options, |done, total| match progress.lock() {
                    Ok(mut r) => {
                        r.done = done;
                        r.total = total;
                        !r.cancel
                    }
                    Err(_) => false,
                })
            })
            .unwrap_or_else(Err);
            if let Ok(mut r) = run.lock() {
                r.copied = Some(outcome);
            }
        });
    }

    /// Take a finished run's result into the dialog, or a notice if the dialog is closed.
    pub(crate) fn poll_filing(&mut self) {
        let Some(run) = self.filing.run.clone() else { return };
        let taken = run.lock().ok().map(|mut r| (r.read.take(), r.copied.take()));
        let (read, copied) = match taken {
            Some((None, None)) | None => {
                if let Some(ctx) = &self.ctx {
                    ctx.request_repaint_after(std::time::Duration::from_millis(250));
                }
                return;
            }
            Some(both) => both,
        };
        self.filing.run = None;
        let open = matches!(self.dialog, Some(crate::Dialog::NameInvoices));
        if let Some(read) = read {
            match read {
                Ok(found) => {
                    self.filing.rows = found
                        .files
                        .iter()
                        .map(|f| ReviewRow::from_fields(f.path.clone(), f.relative.to_string_lossy().replace('\\', "/"), &f.result))
                        .collect();
                    if found.files.is_empty() {
                        self.filing.read_error = Some(tl!("No PDF files in this folder").to_string());
                    }
                    if !open {
                        self.notify_tr("The invoices were read: open Name invoices and receipts to check them");
                    }
                }
                Err(e) => {
                    if !open {
                        self.notify(e.clone());
                    }
                    self.filing.read_error = Some(e);
                }
            }
        }
        if let Some(copied) = copied {
            if !open {
                self.notify(match &copied {
                    Ok(report) => summary_line(report),
                    Err(e) => e.clone(),
                });
            }
            self.filing.report = Some(copied);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_flag_values_that_are_not_dates_or_amounts() {
        let mut r = ReviewRow { include: true, date: "2024-02-30".into(), amount: "12,000".into(), ..Default::default() };
        assert!(r.bad_date() && !r.bad_amount());
        r.date = "令和6年5月1日".into();
        r.amount = "abc".into();
        assert!(!r.bad_date() && r.bad_amount());
        r.date.clear();
        r.amount.clear();
        assert!(!r.bad_date() && !r.bad_amount(), "empty is not wrong, only unread");
        assert_eq!(r.row().date, None);
    }
}
