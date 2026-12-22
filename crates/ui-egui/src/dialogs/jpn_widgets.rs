//! pdfcraft-JPN: the small egui controls the fork's own dialogs and panels are built from.

use egui::{Response, Stroke, vec2};

use super::jpn_theme::{Tokens, semibold};

/// A dialog's row of buttons, the primary one first, against the right edge. The row takes one
/// line: a right-to-left layout placed straight in a dialog takes all the height left to it, and
/// what comes after it is drawn below the window.
pub(crate) fn button_row<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    ui.horizontal(|ui| ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), add).inner).inner
}

/// Rounded pill button; `primary` fills with the accent.
pub(crate) fn pill_button(ui: &mut egui::Ui, label: &str, primary: bool) -> Response {
    let mut text = egui::RichText::new(label);
    let mut fill = None;
    if primary {
        let selection = ui.visuals().selection;
        text = text.color(selection.stroke.color);
        fill = Some(selection.bg_fill);
    }
    let mut button = egui::Button::new(text).corner_radius(14.0).min_size(vec2(0.0, 28.0));
    if let Some(fill) = fill {
        button = button.fill(fill);
    }
    ui.add(button)
}

/// Outlines the fields and boxes of a dialog or panel so they show against its fill.
pub(crate) fn begin_dialog(ui: &mut egui::Ui) {
    let edge = ui.visuals().weak_text_color();
    let widgets = &mut ui.visuals_mut().widgets;
    widgets.inactive.bg_stroke = Stroke::new(1.0, edge);
    ui.spacing_mut().interact_size.y = ui.spacing().interact_size.y.max(26.0);
}

/// A single-line field tall enough to read and to click.
pub(crate) fn line(text: &mut dyn egui::TextBuffer) -> egui::TextEdit<'_> {
    egui::TextEdit::singleline(text).margin(egui::Margin::symmetric(8, 4)).min_size(vec2(0.0, 26.0))
}

pub(crate) fn checkbox<'a>(checked: &'a mut bool, atoms: impl egui::IntoAtoms<'a>) -> egui::Checkbox<'a> {
    #[expect(clippy::disallowed_methods, reason = "the fork's one place that makes a check box")]
    let widget = egui::Checkbox::new(checked, atoms);
    widget
}

pub(crate) fn checkbox_without_text(checked: &mut bool) -> egui::Checkbox<'_> {
    #[expect(clippy::disallowed_methods, reason = "the fork's one place that makes a check box")]
    let widget = egui::Checkbox::without_text(checked);
    widget
}

/// A radio button selected while `*current == alternative`; a click selects it.
pub(crate) fn radio_value<'a, V: PartialEq>(ui: &mut egui::Ui, current: &mut V, alternative: V, atoms: impl egui::IntoAtoms<'a>) -> Response {
    #[expect(clippy::disallowed_methods, reason = "the fork's one place that makes a radio button")]
    let widget = egui::RadioButton::new(*current == alternative, atoms);
    let mut response = ui.add(widget);
    if response.clicked() && *current != alternative {
        *current = alternative;
        response.mark_changed();
    }
    response
}

pub(crate) fn section_title(ui: &mut egui::Ui, text: &str) {
    let color = Tokens::get(ui.ctx()).text_faint;
    ui.add_space(10.0);
    ui.label(egui::RichText::new(crate::i18n::upper_label(text)).font(semibold(10.5)).color(color));
    ui.add_space(2.0);
}
