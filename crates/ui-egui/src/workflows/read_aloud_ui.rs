//! View ▸ Read Out Loud (pdfcraft-JPN): read this page, the document from this page on, or the
//! selected text with a Windows speech voice; pause, resume and stop from a bar at the foot of the
//! window; choose the voice, speed, pitch and volume in Reading options.
//!
//! The reading itself is `pdfcraft_engine::read_aloud` (text in reading order, ruby left out,
//! speech and playback on its own thread). Off Windows the commands are hidden
//! ([`read_aloud::supported`]) and refused.

use craft::ui::contract::{Bind, Entry, Show as _};
use craft::ui::pickers::Select;
use egui::{Align2, vec2};
use pdfcraft_engine::read_aloud::{self, DocumentPassages, Passage, ReadState, Reader, SpeechOptions, VoiceInfo};

use crate::PdfCraftApp;
use crate::dialogs::jpn_theme as theme;
use crate::dialogs::jpn_widgets as widgets;

/// The Read Out Loud commands, in the order View ▸ Read Out Loud lists them.
pub(crate) const COMMANDS: &[&str] = &[
    "a11y.read_aloud_page",
    "a11y.read_aloud_to_end",
    "a11y.read_aloud_selection",
    "a11y.read_aloud_pause",
    "a11y.read_aloud_stop",
    "a11y.read_aloud_options",
];

/// Whether `id` is a Read Out Loud command.
pub(crate) fn is_read_aloud(id: &str) -> bool {
    COMMANDS.contains(&id)
}

/// Whether the command `id` is offered here: Read Out Loud only where it can run.
pub(crate) fn offered(id: &str) -> bool {
    read_aloud::supported() || !is_read_aloud(id)
}

/// The reader and the choices, kept while the app runs.
#[derive(Default)]
pub struct ReadAloud {
    reader: Option<Reader>,
    pub(crate) options: SpeechOptions,
    /// The voices, read when Reading options first opens.
    voices: Option<Result<Vec<VoiceInfo>, String>>,
    pub(crate) options_open: bool,
}

impl ReadAloud {
    /// Reading (or paused).
    pub(crate) fn running(&self) -> bool {
        self.reader.as_ref().is_some_and(|r| r.status().state.running())
    }
}

impl PdfCraftApp {
    /// Run a Read Out Loud command; `None` for any other id.
    pub(crate) fn run_read_aloud_command(&mut self, id: &str) -> Option<()> {
        if !is_read_aloud(id) {
            return None;
        }
        if !read_aloud::supported() {
            self.notify(tl!("Read Out Loud needs Windows: it speaks with the Windows speech voices").to_string());
            return Some(());
        }
        match id {
            "a11y.read_aloud_page" | "a11y.read_aloud_to_end" => {
                let Some((i, doc_id)) = self.active_ids() else { return Some(()) };
                let Some(doc) = self.session.get(doc_id) else { return Some(()) };
                let n = doc.info.pages.len();
                let current = self.views.get(i).map_or(0, |v| v.current()).min(n.saturating_sub(1));
                let pages: Vec<usize> = if id == "a11y.read_aloud_page" { vec![current] } else { (current..n).collect() };
                let passages = DocumentPassages::new(doc.export_source(), &pages);
                self.start_reading(Box::new(passages));
            }
            "a11y.read_aloud_selection" => {
                let passages = self.selection_passages();
                if passages.is_empty() {
                    self.notify(tl!("Select the text to read first").to_string());
                } else {
                    self.start_reading(Box::new(passages.into_iter()));
                }
            }
            "a11y.read_aloud_pause" => {
                if let Some(r) = &self.read_aloud.reader {
                    r.toggle_pause();
                }
            }
            "a11y.read_aloud_stop" => {
                if let Some(r) = self.read_aloud.reader.take() {
                    r.stop();
                }
            }
            _ => self.read_aloud.options_open = true,
        }
        Some(())
    }

    /// The selected text as passages, ruby left out; empty without a selection.
    fn selection_passages(&self) -> Vec<Passage> {
        let Some(view) = self.active.and_then(|i| self.views.get(i)) else { return Vec::new() };
        if let Some((page, text, glyphs)) = view.selected_glyphs() {
            return read_aloud::glyph_passages(page, &text, &glyphs);
        }
        // A column selection or Select All: its text as it was copied.
        view.selected_text().map(|t| read_aloud::text_passages(view.current(), &t)).unwrap_or_default()
    }

    fn start_reading(&mut self, passages: Box<dyn Iterator<Item = Passage> + Send>) {
        if let Some(old) = self.read_aloud.reader.take() {
            old.stop();
        }
        match Reader::start(passages, self.read_aloud.options.clone(), Box::new(|| {})) {
            Ok(r) => self.read_aloud.reader = Some(r),
            Err(e) => self.notify_fmt("Read Out Loud stopped: {why}", &[("why", crate::i18n::t(&e))]),
        }
    }

    /// Whether a Read Out Loud command can run now.
    pub(crate) fn read_aloud_enabled(&self, id: &str) -> bool {
        if !read_aloud::supported() {
            return false;
        }
        match id {
            "a11y.read_aloud_pause" | "a11y.read_aloud_stop" => self.read_aloud.running(),
            "a11y.read_aloud_selection" => self
                .active
                .and_then(|i| self.views.get(i))
                .is_some_and(|v| !v.organize && (v.all_text_active() || v.selected_text().is_some_and(|t| !t.is_empty()))),
            _ => true,
        }
    }

    /// Why a Read Out Loud command can't run, for the user.
    pub(crate) fn read_aloud_disabled_reason(&self, id: &str) -> Option<String> {
        if !is_read_aloud(id) {
            return None;
        }
        Some(match id {
            _ if !read_aloud::supported() => tl!("Read Out Loud needs Windows: it speaks with the Windows speech voices").to_string(),
            "a11y.read_aloud_pause" | "a11y.read_aloud_stop" => tl!("Nothing is being read aloud").to_string(),
            "a11y.read_aloud_selection" if self.active.is_some() => tl!("Select the text to read first").to_string(),
            _ => tl!("Open a document first").to_string(),
        })
    }
}

/// The reading bar while something is read, the end of a reading, and Reading options (each
/// frame).
pub(crate) fn show(app: &mut PdfCraftApp, ctx: &egui::Context) {
    if let Some(status) = app.read_aloud.reader.as_ref().map(Reader::status) {
        match status.state {
            ReadState::Finished | ReadState::Stopped => {
                if status.state == ReadState::Finished && status.spoken == 0 {
                    app.notify(tl!("There is no text to read here. Scanned pages need OCR (Scan & OCR ▸ Recognize text) first.").to_string());
                }
                app.read_aloud.reader = None;
            }
            ReadState::Failed(why) => {
                app.notify_fmt("Read Out Loud stopped: {why}", &[("why", crate::i18n::t(&why))]);
                app.read_aloud.reader = None;
            }
            _ => {
                bar(app, ctx, &status);
                ctx.request_repaint_after(std::time::Duration::from_millis(200));
            }
        }
    }
    if app.read_aloud.options_open {
        options_window(app, ctx);
    }
}

fn bar(app: &mut PdfCraftApp, ctx: &egui::Context, status: &read_aloud::ReadStatus) {
    let mut command = None;
    egui::Area::new(egui::Id::unique("read-aloud-bar")).anchor(Align2::CENTER_BOTTOM, vec2(0.0, -48.0)).order(egui::Order::Foreground).show(
        ctx,
        |ui| {
            egui::Frame::popup(ui.style()).show(ui, |ui| {
                ui.horizontal(|ui| {
                    let page = status.page.map(|p| (p + 1).to_string()).unwrap_or_default();
                    let label = match status.state {
                        ReadState::Paused => tl!("Paused").to_string(),
                        ReadState::Preparing if status.spoken == 0 => tl!("Preparing read-aloud text…").to_string(),
                        _ => crate::i18n::fmt(tl!("Reading page {page}…"), &[("page", &page)]),
                    };
                    ui.label(egui::RichText::new(label).font(theme::semibold(13.0)));
                    ui.add_space(8.0);
                    let paused = status.state == ReadState::Paused;
                    if widgets::pill_button(ui, if paused { tl!("Resume reading") } else { tl!("Pause reading") }, false).clicked() {
                        command = Some("a11y.read_aloud_pause");
                    }
                    if widgets::pill_button(ui, tl!("Stop reading"), true).clicked() {
                        command = Some("a11y.read_aloud_stop");
                    }
                    if widgets::pill_button(ui, tl!("Reading options…"), false).clicked() {
                        command = Some("a11y.read_aloud_options");
                    }
                });
            });
        },
    );
    if let Some(id) = command {
        app.execute(ctx, id);
    }
}

fn voice_label(v: &VoiceInfo) -> String {
    format!("{} ({})", v.name, v.language)
}

fn options_window(app: &mut PdfCraftApp, ctx: &egui::Context) {
    let voices = app.read_aloud.voices.get_or_insert_with(read_aloud::voices).clone();
    let mut open = true;
    let mut close = false;
    egui::Window::new(tl!("Reading options")).id(egui::Id::unique("read-aloud-options")).collapsible(false).resizable(false).open(&mut open).show(
        ctx,
        |ui| {
            let o = &mut app.read_aloud.options;
            ui.horizontal(|ui| {
                ui.label(tl!("Voice"));
                let automatic = tl!("Automatic (a Japanese voice for Japanese text)");
                let list = voices.as_deref().unwrap_or_default();
                // 0 is the automatic choice, 1.. the installed voices.
                let entries: Vec<Entry<usize>> = std::iter::once(Entry::new(0, automatic))
                    .chain(list.iter().enumerate().map(|(i, v)| Entry::new(i + 1, voice_label(v))))
                    .collect();
                let at = o.voice.as_ref().and_then(|id| list.iter().position(|v| &v.id == id)).map_or(0, |i| i + 1);
                if let Some(chosen) = Select::new(tl!("Voice"), Bind::given(at), &entries).show(ui).value() {
                    o.voice = chosen.checked_sub(1).and_then(|i| list.get(i)).map(|v| v.id.clone());
                }
            });
            match &voices {
                Err(e) => {
                    ui.label(egui::RichText::new(crate::i18n::t(e).to_string()).small());
                }
                Ok(list) if list.is_empty() => {
                    ui.label(
                        egui::RichText::new(tl!("No speech voice is installed. Add one in Windows Settings ▸ Time & language ▸ Speech.")).small(),
                    );
                }
                Ok(_) => {}
            }
            let slider = |ui: &mut egui::Ui, label: &str, value: &mut f64, range: std::ops::RangeInclusive<f64>| {
                ui.horizontal(|ui| {
                    ui.label(label);
                    ui.add(egui::Slider::new(value, range).fixed_decimals(1));
                });
            };
            slider(ui, tl!("Speed"), &mut o.rate, SpeechOptions::RATE);
            slider(ui, tl!("Pitch"), &mut o.pitch, SpeechOptions::PITCH);
            slider(ui, tl!("Volume"), &mut o.volume, SpeechOptions::VOLUME);
            ui.label(egui::RichText::new(tl!("Changes apply the next time reading starts.")).small());
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if widgets::pill_button(ui, tl!("Reset"), false).clicked() {
                    *o = SpeechOptions::default();
                }
                if widgets::pill_button(ui, tl!("Close"), true).clicked() {
                    close = true;
                }
            });
        },
    );
    if !open || close {
        app.read_aloud.options_open = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_menu::CommandRef;

    fn app() -> PdfCraftApp {
        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(&egui::Context::default(), "language", "en").unwrap();
        let pdf = pdfcraft_engine::Session::new().create_from_text("t", "Hello. This is read aloud.").unwrap();
        app.open_bytes(&egui::Context::default(), "a.pdf", None, pdf.to_vec()).unwrap();
        // Never audible in tests.
        app.read_aloud.options.volume = 0.0;
        app
    }

    fn toast(app: &mut PdfCraftApp) -> String {
        crate::notices::texts(app, &egui::Context::default()).join("; ")
    }

    /// View ▸ Read Out Loud and the palette offer it only where it runs.
    #[test]
    fn read_aloud_is_offered_only_where_it_runs() {
        let app = app();
        let ctx = egui::Context::default();
        let listed = app.menu_bar(&ctx).find(&CommandRef::new("a11y.read_aloud_page")).is_some();
        assert_eq!(listed, read_aloud::supported());
        for id in COMMANDS {
            assert!(pdfcraft_engine::commands::command(id).is_some(), "{id} is registered");
            assert_eq!(offered(id), read_aloud::supported());
        }
        assert!(offered("file.open"));
    }

    /// Reading starts, can be stopped, and pause / stop / selection say why when they can't run.
    #[test]
    fn read_aloud_commands_run_and_explain_themselves() {
        let mut app = app();
        if !read_aloud::supported() {
            assert!(!app.execute(&egui::Context::default(), "a11y.read_aloud_page"));
            let said = toast(&mut app);
            assert!(said.contains("needs Windows"), "{said}");
            return;
        }
        assert!(!app.execute(&egui::Context::default(), "a11y.read_aloud_pause"));
        assert_eq!(toast(&mut app), "Nothing is being read aloud");
        assert!(!app.execute(&egui::Context::default(), "a11y.read_aloud_selection"));
        assert_eq!(toast(&mut app), "Select the text to read first");
        assert!(app.execute(&egui::Context::default(), "a11y.read_aloud_options"));
        assert!(app.read_aloud.options_open);
        if read_aloud::voices().unwrap_or_default().is_empty() {
            eprintln!("skipping the reading: no Windows speech voice installed");
            return;
        }
        assert!(app.execute(&egui::Context::default(), "a11y.read_aloud_page"));
        assert!(app.read_aloud.reader.is_some());
        if app.read_aloud.running() {
            assert!(app.execute(&egui::Context::default(), "a11y.read_aloud_pause"));
            assert!(app.execute(&egui::Context::default(), "a11y.read_aloud_stop"));
        }
        assert!(app.read_aloud.reader.is_none() || !app.read_aloud.running());
        // From this page to the end, then stopped.
        assert!(app.execute(&egui::Context::default(), "a11y.read_aloud_to_end"));
        assert!(app.execute(&egui::Context::default(), "a11y.read_aloud_stop") || !app.read_aloud.running());
    }
}
