//! pdfcraft-JPN: the few colour and font names the fork's own dialogs use, read from the egui
//! style the shared framework installs.

use egui::{Color32, FontFamily, FontId};

#[derive(Clone, Copy, Debug)]
pub(crate) struct Tokens {
    pub text: Color32,
    pub text_muted: Color32,
    pub text_faint: Color32,
}

impl Tokens {
    pub(crate) fn get(ctx: &egui::Context) -> Self {
        let style = ctx.global_style();
        let visuals = &style.visuals;
        let text = visuals.text_color();
        Self { text, text_muted: text.gamma_multiply(0.75), text_faint: visuals.weak_text_color() }
    }
}

pub(crate) fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name("semibold".into()))
}
