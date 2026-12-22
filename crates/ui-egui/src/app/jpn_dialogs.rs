//! The modal for the dialogs of this fork's own features (pdfcraft-JPN, [`Dialog`]). Upstream's
//! dialogs open on the dialog host (`crate::dialogs::host`); these draw their bodies in a plain modal.

use crate::dialogs::jpn_theme::Tokens;
use crate::{Dialog, PdfCraftApp};

/// Draws the open fork dialog, if any, and acts on the button pressed this pass.
pub(crate) fn show(app: &mut PdfCraftApp, ctx: &egui::Context) {
    let Some(dialog) = app.dialog else { return };
    let t = Tokens::get(ctx);
    let mut close = false;
    let (mut vertical, mut ocr_export, mut table_csv) = (false, false, false);
    let modal = egui::Modal::new(egui::Id::unique(("jpn-dialog", dialog as u8))).show(ctx, |ui| {
        ui.set_width(match dialog {
            Dialog::CreateVertical | Dialog::BlankPages => 640.0,
            Dialog::ConvertDates => 620.0,
            _ => 520.0,
        });
        match dialog {
            Dialog::CreateVertical => (vertical, close) = crate::vertical_ui::body(ui, app),
            Dialog::ConvertDates => close = crate::era_dates_ui::body(ui, app),
            Dialog::ExportOcrText => {
                let (go, cancel) = crate::ocr_export_ui::body(ui, app, &t);
                (ocr_export, close) = (go, go || cancel);
            }
            Dialog::ExportTablesCsv => {
                let (go, cancel) = crate::table_csv_ui::body(ui, app, &t);
                (table_csv, close) = (go, go || cancel);
            }
            Dialog::BlankPages => close = crate::blank_pages_ui::body(ui, app, &t),
            Dialog::OcrFolder => close = crate::ocr_folder_ui::body(ui, app, &t),
            Dialog::RedactFolder => close = crate::redact_folder_ui::body(ui, app, &t),
            Dialog::SearchFolder => close = crate::folder_search_ui::body(ui, app, &t),
            Dialog::NameInvoices => close = crate::filing_ui::body(ui, app, &t),
            #[cfg(not(target_arch = "wasm32"))]
            Dialog::Scanner => close = crate::scanner_ui::body(ui, app, &t),
            // The web build has no scanner dialog.
            #[cfg(target_arch = "wasm32")]
            Dialog::Scanner => close = true,
        }
    });
    // Closing the vertical document dialog without creating keeps the draft, so typed or loaded
    // text comes back when it is opened again; creating clears it.
    if vertical && app.finish_vertical_document() {
        close = true;
    }
    if ocr_export {
        app.start_ocr_export(ctx);
    }
    if table_csv {
        app.start_table_csv_export(ctx);
    }
    // The shared runtime keeps Escape from egui unless a text field here has the keyboard, so
    // `Modal::should_close` alone misses it: take the Escape no component in the dialog claimed.
    let escaped = craft::ui::runtime::keys::with_window_intents(ctx, false, |window| window.take_exact(&craft::behavior::Intent::Cancel));
    // A body may have opened another dialog: only the one drawn here is closed.
    if (close || escaped || modal.should_close()) && app.dialog == Some(dialog) {
        app.dialog = None;
    }
}
