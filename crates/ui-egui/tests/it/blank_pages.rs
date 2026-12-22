//! Organize pages ▸ Blank pages and separator sheets in the real shell (egui_kittest): the blank
//! page is shown as a candidate, nothing changes until the user deletes it, and splitting at it
//! leaves it out of the files.

use std::path::Path;
use std::sync::Arc;

use crate::support::AppHarness as _;
use craft::host::{InlineJobs, Picked, ScriptedFiles};
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_ui_egui::{Dialog, PdfCraftApp};

/// Three 200 x 300 pt pages: text, nothing, a page number only.
fn batch() -> Vec<u8> {
    let contents = ["BT /F1 12 Tf 20 250 Td (Invoice) Tj ET", "", "BT /F1 9 Tf 95 20 Td (- 3 -) Tj ET"];
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [4 0 R 6 0 R 8 0 R] /Count 3 /MediaBox [0 0 200 300] >>".to_string(),
        "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>".to_string(),
    ];
    for (i, c) in contents.iter().enumerate() {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >> >> >>", 5 + 2 * i));
        objs.push(format!("<< /Length {} >>\nstream\n{c}\nendstream", c.len() + 1));
    }
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n{o}\nendobj\n", i + 1).as_bytes());
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn pages(h: &Harness<'_, PdfCraftApp>) -> usize {
    let app = h.state();
    app.active_ids().and_then(|(_, id)| app.session.get(id)).map_or(0, |d| d.info.pages.len())
}

#[test]
fn blank_pages_are_shown_then_deleted_or_split_at_only_when_asked() {
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec!["/out".into()])]));
    let service = files.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host_with(Arc::new(InlineJobs), service));
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, "scan.pdf", None, batch()).unwrap();
        app.run_inline = true;
        app
    });
    h.run_steps(4);
    assert!(h.execute("page.find_blank"));
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Some(Dialog::BlankPages)), "{:?}", h.state().dialog);
    h.state_mut().start_find_pages(vec![0, 1, 2]);
    h.run_steps(3);
    let found = h.state().blank_pages.found.as_ref().expect("a finished search");
    // Only the empty page: the page with text and the page number alone are not blank.
    assert_eq!(found.candidates.iter().map(|f| f.page).collect::<Vec<_>>(), vec![1]);
    assert!(found.candidates[0].thumb.is_some());
    // The dialog stays on the screen: a button row once took all the height left to it, pushing
    // everything after it out of the window.
    for label in ["Find", "Delete checked pages", "Create separator sheet", "Close"] {
        let below = h.query_all_by_label(label).map(|n| n.rect().max.y).fold(0.0_f32, f32::max);
        assert!(below > 0.0 && below <= 900.0, "{label} is drawn at y = {below}");
    }
    // Finding changed nothing.
    assert_eq!(pages(&h), 3);

    // Split at the blank page: two files, the blank page in neither.
    h.state_mut().split_at_checked();
    let written = files.clone();
    crate::support::wait_until(&mut h, "the split files", move |_| {
        written.file(Path::new("/out/scan (page 1).pdf")).is_some() && written.file(Path::new("/out/scan (page 3).pdf")).is_some()
    });
    assert_eq!(pages(&h), 3);

    // Find again and delete: one undoable step.
    h.state_mut().start_find_pages(vec![0, 1, 2]);
    h.run_steps(2);
    let ctx = h.ctx.clone();
    h.state_mut().delete_checked_pages(&ctx);
    h.run_steps(2);
    assert_eq!(pages(&h), 2);
    h.undo();
    h.run_steps(2);
    assert_eq!(pages(&h), 3);
}

#[test]
fn a_separator_sheet_is_made_and_opened_without_a_document() {
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app
    });
    h.run_steps(2);
    assert!(h.execute("page.separator_sheet"));
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Some(Dialog::BlankPages)));
    h.state_mut().blank_pages.sheet_name = "Invoices".into();
    h.state_mut().create_separator_sheet();
    crate::support::wait_until(&mut h, "the sheet", |app| !app.views.is_empty());
    let app = h.state();
    let doc = app.active_ids().and_then(|(_, id)| app.session.get(id)).expect("the sheet is open");
    assert_eq!((doc.name.as_str(), doc.info.pages.len()), ("Separator sheet - Invoices.pdf", 1));
}
