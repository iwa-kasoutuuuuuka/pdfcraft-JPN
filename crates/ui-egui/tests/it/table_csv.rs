//! Scan & OCR ▸ Export tables to CSV in the real shell (egui_kittest).

use std::path::Path;
use std::sync::Arc;

use crate::support::AppHarness as _;
use craft::host::{InlineJobs, Picked, ScriptedFiles};
use egui_kittest::Harness;
use pdfcraft_engine::ocr::PlacedWord;
use pdfcraft_engine::table_csv::CsvLayout;
use pdfcraft_engine::{Edit, Session};
use pdfcraft_ui_egui::Dialog;

/// One blank 200 x 300 pt page.
fn blank() -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 200 300] >>".to_string(),
        "<< /Type /Page /Parent 2 0 R >>".to_string(),
    ];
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

/// A page whose recognised text is a two-by-two table.
fn table_pdf() -> Vec<u8> {
    let word = |text: &str, x: f64, top: f64| PlacedWord {
        text: text.into(),
        origin: [x, 290.0 - top],
        across: [10.0 * text.chars().count() as f64, 0.0],
        up: [0.0, 10.0],
        confidence: None,
        source: "test".into(),
    };
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("t.pdf", None, Arc::new(blank()), None).unwrap();
    let words = vec![word("氏名", 20.0, 20.0), word("年齢", 100.0, 20.0), word("山田", 20.0, 34.0), word("30", 100.0, 34.0)];
    s.apply(id, Edit::AddOcrText { page: 0, words }).unwrap();
    s.save_bytes(id).unwrap().to_vec()
}

#[test]
fn export_tables_to_csv_writes_the_chosen_file() {
    let target = Path::new("/out/表.csv");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![target.into()]), Picked::Paths(vec![target.into()])]));
    let service = files.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host_with(Arc::new(InlineJobs), service));
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, "t.pdf", None, table_pdf()).unwrap();
        app.run_inline = true;
        app
    });
    h.run_steps(4);
    assert!(h.execute("ocr.export_tables_csv"));
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Some(Dialog::ExportTablesCsv)), "{:?}", h.state().dialog);
    h.state_mut().table_csv_draft.ocr_if_needed = false;
    h.state_mut().table_csv_draft.layout = CsvLayout::OneFile;
    let ctx = h.ctx.clone();
    h.state_mut().start_table_csv_export(&ctx);
    let written = files.clone();
    crate::support::wait_until(&mut h, "the CSV file", move |_| written.file(target).is_some());
    h.run_steps(2);
    assert_eq!(String::from_utf8(files.file(target).unwrap()).unwrap(), "\u{feff}氏名,年齢\r\n山田,30\r\n");
    let toast = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(toast.starts_with("Exported 1 tables as 1 CSV files"), "{toast}");
    // One file per table, beside the chosen name.
    h.state_mut().table_csv_draft.layout = CsvLayout::PerTable;
    let ctx = h.ctx.clone();
    h.state_mut().start_table_csv_export(&ctx);
    let written = files.clone();
    crate::support::wait_until(&mut h, "the per-table file", move |_| written.file(Path::new("/out/表_p1_t1.csv")).is_some());
}
