//! Scan & OCR ▸ Export tables to Excel in the real shell (egui_kittest).

use std::io::Read as _;
use std::path::Path;
use std::sync::Arc;

use crate::support::AppHarness as _;
use craft::host::{InlineJobs, Picked, ScriptedFiles};
use egui_kittest::Harness;
use pdfcraft_engine::ocr::PlacedWord;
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

/// A page whose recognised text is a two-by-two table with a code that starts with 0.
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
    let words = vec![word("番号", 20.0, 20.0), word("年齢", 100.0, 20.0), word("0042", 20.0, 34.0), word("30", 100.0, 34.0)];
    s.apply(id, Edit::AddOcrText { page: 0, words }).unwrap();
    s.save_bytes(id).unwrap().to_vec()
}

/// The text of the deflated part `name` of a zip written by PdfCraft.
fn part(zip: &[u8], name: &str) -> String {
    let at = |i: usize, n: usize| zip[i..i + n].iter().rev().fold(0usize, |v, b| v << 8 | *b as usize);
    let mut i = 0;
    while zip[i..].starts_with(b"PK\x03\x04") {
        let (size, name_len, extra) = (at(i + 18, 4), at(i + 26, 2), at(i + 28, 2));
        let data = i + 30 + name_len + extra;
        if &zip[i + 30..i + 30 + name_len] == name.as_bytes() {
            let mut s = String::new();
            flate2::read::DeflateDecoder::new(&zip[data..data + size]).read_to_string(&mut s).unwrap();
            return s;
        }
        i = data + size;
    }
    panic!("no part {name}");
}

#[test]
fn export_tables_to_excel_writes_the_chosen_workbook() {
    let target = Path::new("/out/表.xlsx");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![target.into()])]));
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
    assert!(h.execute("ocr.export_tables_xlsx"));
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Some(Dialog::ExportTablesCsv)), "{:?}", h.state().dialog);
    h.state_mut().table_csv_draft.ocr_if_needed = false;
    h.state_mut().table_csv_draft.numbers = true;
    let ctx = h.ctx.clone();
    h.state_mut().start_table_csv_export(&ctx);
    let written = files.clone();
    crate::support::wait_until(&mut h, "the workbook", move |_| written.file(target).is_some());
    h.run_steps(2);
    let book = files.file(target).unwrap();
    let sheet = part(&book, "xl/worksheets/sheet1.xml");
    // The code keeps its leading zeros; the plain number became a number.
    assert!(sheet.contains(">0042</t>") && sheet.contains("<v>30</v>"), "{sheet}");
    let toast = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(toast.starts_with("Exported 1 tables as sheets of"), "{toast}");
    // The CSV command switches the same dialog back to CSV.
    assert_eq!(format!("{:?}", h.state().table_csv_draft.format), "Xlsx");
    assert!(h.execute("ocr.export_tables_csv"));
    assert_eq!(format!("{:?}", h.state().table_csv_draft.format), "Csv");
}
