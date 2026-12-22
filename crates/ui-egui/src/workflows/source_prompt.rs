//! Passwords of the protected files whose pages Insert pages and Replace pages take.

use std::collections::VecDeque;
use std::sync::Arc;

use pdfcraft_engine::{Edit, SourcePassword, SourceProblem};

use super::files::PickTarget;
use crate::{CombineLock, PdfCraftApp};

/// Asks for the password of a picked file before its pages are used.
pub struct SourcePrompt {
    pub name: String,
    pub input: String,
    /// What is typed is shown instead of masked.
    pub show: bool,
    pub error: Option<String>,
    /// Which password the file needs next.
    pub lock: CombineLock,
    bytes: Arc<Vec<u8>>,
    /// The document the pages go into, as it was when the password was asked for.
    target: Option<PickTarget>,
    then: Then,
}

/// What a picked file is used for once its password is known.
enum Then {
    Replace,
    /// Insert its pages at `at`.
    Insert {
        at: usize,
        run: InsertRun,
    },
}

/// A protected file waiting for its password, and where its pages go.
struct LockedFile {
    name: String,
    bytes: Arc<Vec<u8>>,
    lock: CombineLock,
    at: usize,
}

/// One use of Insert pages: the pages inserted so far (`start..end`), and the protected files
/// still to insert among them, in order.
pub(super) struct InsertRun {
    start: usize,
    end: usize,
    locked: VecDeque<LockedFile>,
}

impl InsertRun {
    pub(super) fn new(start: usize) -> Self {
        Self { start, end: start, locked: VecDeque::new() }
    }

    /// Where the next file's pages go.
    pub(super) fn end(&self) -> usize {
        self.end
    }

    /// `pages` more pages were inserted.
    pub(super) fn inserted(&mut self, pages: usize) {
        self.end = self.end.saturating_add(pages);
    }

    /// Leave a protected file for later, to be inserted here.
    pub(super) fn wait_for(&mut self, name: String, bytes: Arc<Vec<u8>>, lock: CombineLock) {
        self.locked.push_back(LockedFile { name, bytes, lock, at: self.end });
    }
}

/// The password `bytes` needs before its pages can be copied; `None` when a password wouldn't help
/// (or none is needed).
pub(crate) fn needed_password(bytes: &Arc<Vec<u8>>) -> Option<CombineLock> {
    match pdfcraft_engine::combine_source_check(bytes, None) {
        Err(SourceProblem::Password | SourceProblem::WrongPassword) => Some(CombineLock::Open),
        Err(SourceProblem::NotPermitted) => Some(CombineLock::Permissions),
        Err(SourceProblem::Unreadable(_)) | Ok(()) => None,
    }
}

impl PdfCraftApp {
    /// Ask for the password of the file whose pages replace the selected ones.
    pub(crate) fn ask_replace_password(&mut self, name: String, bytes: Arc<Vec<u8>>, lock: CombineLock) {
        self.ask_source_password(LockedFile { name, bytes, lock, at: 0 }, Then::Replace);
    }

    fn ask_source_password(&mut self, file: LockedFile, then: Then) {
        let target = self.pick_target(self.active_ids().map(|(_, id)| id));
        let LockedFile { name, bytes, lock, .. } = file;
        self.source_prompt = Some(SourcePrompt { name, input: String::new(), show: false, error: None, lock, bytes, target, then });
    }

    /// Select what Insert pages has inserted so far, then ask for the next protected file's
    /// password, if one is waiting.
    pub(super) fn continue_insert(&mut self, mut run: InsertRun) {
        if run.end > run.start
            && let Some(view) = self.active.and_then(|i| self.views.get_mut(i))
        {
            view.select_pages(&(run.start..run.end).collect::<Vec<_>>());
        }
        if let Some(file) = run.locked.pop_front() {
            let at = file.at;
            self.ask_source_password(file, Then::Insert { at, run });
        }
    }

    /// Insert all pages of `bytes` at `at`. Returns how many, or `None` (the user is told why).
    pub(super) fn insert_source(
        &mut self,
        ctx: &egui::Context,
        name: String,
        bytes: Arc<Vec<u8>>,
        at: usize,
        password: Option<SourcePassword>,
    ) -> Option<usize> {
        let pages = match self.session.page_count_of(&name, &bytes, password.as_ref()) {
            Ok(pages) => pages,
            Err(e) => {
                self.notify_error(e);
                return None;
            }
        };
        let edit = Edit::InsertPagesFrom { name, bytes, pages: None, at, field_conflicts: pdfcraft_engine::FieldConflicts::Rename, password };
        self.apply_edit(ctx, edit).then_some(pages)
    }

    /// Leave a file out. The protected files picked with it are still asked for.
    fn skip_source(&mut self, prompt: SourcePrompt) {
        if let Then::Insert { run, .. } = prompt.then
            && !run.locked.is_empty()
            && self.still_pick_target(prompt.target)
        {
            self.continue_insert(run);
        }
    }

    /// Answer the password prompt of a picked file (`None` leaves the file out).
    pub fn submit_source_password(&mut self, ctx: &egui::Context, password: Option<String>) {
        let Some(mut p) = self.source_prompt.take() else { return };
        let Some(password) = password else {
            self.skip_source(p);
            return;
        };
        match pdfcraft_engine::combine_source_check(&p.bytes, Some(&password)) {
            Ok(()) => {}
            // It opens, but its pages may not be copied: that takes the permissions password.
            Err(SourceProblem::NotPermitted) if p.lock == CombineLock::Open => {
                p.lock = CombineLock::Permissions;
                p.input.clear();
                p.error = None;
                self.source_prompt = Some(p);
                return;
            }
            Err(SourceProblem::NotPermitted | SourceProblem::Password | SourceProblem::WrongPassword) => {
                p.input.clear();
                p.error = Some("Incorrect password. Try again.".to_string());
                self.source_prompt = Some(p);
                return;
            }
            Err(e @ SourceProblem::Unreadable(_)) => {
                self.notify_fmt("Couldn't use {name}: {e}", &[("name", &p.name), ("e", &e.to_string())]);
                self.skip_source(p);
                return;
            }
        }
        // The positions are those of the document the files were picked for (#167).
        if !self.still_pick_target(p.target) {
            return;
        }
        let password = Some(SourcePassword::from(password.as_str()));
        match p.then {
            Then::Replace => self.open_replace_dialog(ctx, p.name, p.bytes, password),
            Then::Insert { at, mut run } => {
                if let Some(pages) = self.insert_source(ctx, p.name, p.bytes, at, password) {
                    run.inserted(pages);
                    // The files still waiting were picked after this one, so they move along.
                    for file in &mut run.locked {
                        file.at = file.at.saturating_add(pages);
                    }
                }
                self.continue_insert(run);
            }
        }
    }
}
