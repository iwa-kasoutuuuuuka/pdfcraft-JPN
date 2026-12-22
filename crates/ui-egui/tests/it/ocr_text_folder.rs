//! Scan & OCR ▸ Export recognized text and ▸ OCR a folder in the real shell (egui_kittest).

use std::path::Path;
use std::sync::Arc;

use crate::support::AppHarness as _;
use craft::host::{InlineJobs, Picked, ScriptedFiles};
use egui_kittest::Harness;
use pdfcraft_engine::ocr::PlacedWord;
use pdfcraft_engine::text_export::TextFormat;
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

/// A page whose text layer says 日本語の文章 (a recognised scan).
fn japanese() -> Vec<u8> {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("ja.pdf", None, Arc::new(blank()), None).unwrap();
    let word = PlacedWord {
        text: "日本語の文章です".into(),
        origin: [20.0, 250.0],
        across: [96.0, 0.0],
        up: [0.0, 12.0],
        confidence: None,
        source: "test".into(),
    };
    s.apply(id, Edit::AddOcrText { page: 0, words: vec![word] }).unwrap();
    s.save_bytes(id).unwrap().to_vec()
}

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-ocr-text-ui-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn export_recognized_text_saves_a_word_file_to_the_chosen_path() {
    let target = Path::new("/out/out.docx");
    let txt = Path::new("/out/out.txt");
    let files = Arc::new(ScriptedFiles::answering([Picked::Paths(vec![target.into()]), Picked::Paths(vec![txt.into()])]));
    let service = files.clone();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host_with(Arc::new(InlineJobs), service));
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.open_bytes(&cc.egui_ctx, "ja.pdf", None, japanese()).unwrap();
        app.run_inline = true;
        app
    });
    h.run_steps(4);
    assert!(h.execute("ocr.export_text"));
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Some(Dialog::ExportOcrText)), "{:?}", h.state().dialog);
    assert_eq!(h.state().ocr_export_draft.format, TextFormat::Docx);
    h.state_mut().ocr_export_draft.ocr_if_needed = false;
    let ctx = h.ctx.clone();
    h.state_mut().start_ocr_export(&ctx);
    let written = files.clone();
    crate::support::wait_until(&mut h, "the Word file", move |_| written.file(target).is_some());
    h.run_steps(2);
    assert!(files.file(target).unwrap().starts_with(b"PK"), "a Word package");
    let toast = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(toast.starts_with("Exported the text of 1 pages"), "{toast}");
    // Plain text through the same dialog.
    h.state_mut().ocr_export_draft.format = TextFormat::Txt;
    let ctx = h.ctx.clone();
    h.state_mut().start_ocr_export(&ctx);
    let written = files.clone();
    crate::support::wait_until(&mut h, "the text file", move |_| written.file(txt).is_some());
    assert_eq!(String::from_utf8(files.file(txt).unwrap()).unwrap().trim(), "日本語の文章です");
}

#[test]
fn ocr_a_folder_reports_each_file_and_keeps_going_past_a_bad_one() {
    let dir = temp("folder");
    let typed = Session::new().create_from_text("t", "Already typed").unwrap().to_vec();
    std::fs::write(dir.join("typed.pdf"), &typed).unwrap();
    std::fs::write(dir.join("broken.pdf"), b"%PDF-1.4 truncated").unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.run_inline = true;
        app
    });
    h.run_steps(2);
    assert!(h.execute("ocr.folder"));
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Some(Dialog::OcrFolder)), "{:?}", h.state().dialog);
    h.state_mut().ocr_folder.folder = Some(dir.clone());
    h.state_mut().start_ocr_folder();
    h.run_steps(3);
    assert!(h.state().ocr_folder.run.is_none(), "finished");
    let report = h.state().ocr_folder.report.clone().unwrap().unwrap();
    assert_eq!((report.ok, report.skipped, report.failed), (0, 1, 1), "{report:?}");
    assert_eq!(std::fs::read(dir.join("typed.pdf")).unwrap(), typed, "the original is untouched");
    assert!(!dir.join("typed_ocr.pdf").exists());
}

/// The dialog says the originals are never replaced: an empty suffix with overwrite on starts no run
/// and leaves the source as it was.
#[test]
fn ocr_a_folder_refuses_to_write_results_onto_the_originals() {
    let dir = temp("onto-sources");
    let typed = Session::new().create_from_text("t", "Already typed").unwrap().to_vec();
    std::fs::write(dir.join("typed.pdf"), &typed).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.run_inline = true;
        app
    });
    h.run_steps(2);
    assert!(h.execute("ocr.folder"));
    h.run_steps(2);
    let s = &mut h.state_mut().ocr_folder;
    s.folder = Some(dir.clone());
    s.suffix = "  ".into();
    s.overwrite = true;
    s.skip_with_text = false;
    h.state_mut().start_ocr_folder();
    h.run_steps(2);
    assert!(h.state().ocr_folder.report.is_none(), "no run started");
    let toast = crate::support::shown_notice(&h).unwrap_or_default();
    assert!(toast.contains("replace the original"), "{toast}");
    assert_eq!(std::fs::read(dir.join("typed.pdf")).unwrap(), typed, "the original is untouched");
}
