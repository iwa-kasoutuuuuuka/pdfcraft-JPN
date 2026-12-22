//! Scan & OCR ▸ Name invoices and receipts in the real shell (egui_kittest): read a folder,
//! correct a value in the review table, copy under the new names with the index.

use std::sync::Arc;

use crate::support::AppHarness as _;
use egui_kittest::{Harness, kittest::Queryable};
use pdfcraft_engine::ocr::PlacedWord;
use pdfcraft_engine::{Edit, Session};
use pdfcraft_ui_egui::Dialog;

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-ui-filing-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn blank() -> Vec<u8> {
    let objs =
        ["<< /Type /Catalog /Pages 2 0 R >>", "<< /Type /Pages /Kids [3 0 R] /Count 1 /MediaBox [0 0 595 842] >>", "<< /Type /Page /Parent 2 0 R >>"];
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

/// A one-page PDF whose text layer (as OCR writes it) holds `lines`.
fn invoice(lines: &[&str]) -> Vec<u8> {
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("t.pdf", None, Arc::new(blank()), None).unwrap();
    let mut words = Vec::new();
    for (k, line) in lines.iter().enumerate() {
        let y = 800.0 - 18.0 * k as f64;
        let mut x = 40.0;
        for part in line.split(' ').filter(|p| !p.is_empty()) {
            let w = 10.0 * part.chars().count() as f64;
            words.push(PlacedWord { text: part.into(), origin: [x, y], across: [w, 0.0], up: [0.0, 10.0], confidence: None, source: "test".into() });
            x += w + 6.0;
        }
    }
    s.apply(id, Edit::AddOcrText { page: 0, words }).unwrap();
    s.save_bytes(id).unwrap().to_vec()
}

#[test]
fn name_invoices_reads_lets_the_user_correct_and_copies_under_new_names() {
    let dir = temp("flow");
    let input = dir.join("in");
    std::fs::create_dir_all(&input).unwrap();
    let a = invoice(&["ご請求金額 ¥110,000", "発行日 令和6年5月1日", "(株)サンプル商事", "TEL 03-1234-5678"]);
    // The total is not marked: the user fills it in.
    let b = invoice(&["領収書", "日付 2024/6/1", "株式会社ミドリ工業 TEL 03-0000-0000"]);
    std::fs::write(input.join("a.pdf"), &a).unwrap();
    std::fs::write(input.join("b.pdf"), &b).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.run_inline = true;
        app
    });
    h.run_steps(2);
    assert!(h.execute("ocr.name_invoices"));
    h.run_steps(2);
    assert_eq!(h.state().dialog, Some(Dialog::NameInvoices));
    h.state_mut().filing.folder = Some(input.clone());
    h.state_mut().filing.companies = "株式会社サンプル商事\n".into();
    h.state_mut().start_filing_read();
    h.run_steps(3);
    let rows = h.state().filing.rows.clone();
    assert_eq!(rows.len(), 2, "{rows:?}");
    assert_eq!((rows[0].date.as_str(), rows[0].counterparty.as_str(), rows[0].amount.as_str()), ("2024-05-01", "株式会社サンプル商事", "110000"));
    assert_eq!((rows[1].date.as_str(), rows[1].counterparty.as_str(), rows[1].amount.as_str()), ("2024-06-01", "株式会社ミドリ工業", ""));
    assert!(rows[1].notes.iter().any(|n| n.contains("No total")), "{rows:?}");
    // The review table shows the proposed name and why the total is empty.
    h.get_by_label("20240501_株式会社サンプル商事_110000.pdf");
    h.get_by_label("No total was found / Counterparty read from a company-name pattern: check it");
    // The user corrects the second row, typing a value that is not an amount first.
    h.state_mut().filing.rows[1].amount = "abc".into();
    h.run_steps(2);
    h.get_by_label("Fix the values shown in red, or untick their rows.");
    h.state_mut().filing.rows[1].amount = "¥3,300".into();
    h.state_mut().filing.output_dir = Some(dir.join("out"));
    h.run_steps(2);
    h.state_mut().start_filing_apply();
    h.run_steps(3);
    let report = h.state().filing.report.clone().unwrap().unwrap();
    assert_eq!((report.copied, report.skipped, report.failed), (2, 0, 0), "{report:?}");
    h.get_by_label("2 copied, 0 skipped, 0 failed");
    assert_eq!(std::fs::read(dir.join("out/20240501_株式会社サンプル商事_110000.pdf")).unwrap(), a);
    assert_eq!(std::fs::read(dir.join("out/20240601_株式会社ミドリ工業_3300.pdf")).unwrap(), b);
    assert!(dir.join("out/索引簿.csv").exists());
    // The originals are untouched.
    assert_eq!(std::fs::read(input.join("a.pdf")).unwrap(), a);
    assert_eq!(std::fs::read(input.join("b.pdf")).unwrap(), b);
    // The registered list is kept in the settings.
    let saved = h.state().settings_snapshot();
    let mut fresh = crate::support::test_app(crate::support::host());
    fresh.apply_settings(&saved);
    assert_eq!(fresh.filing.companies, "株式会社サンプル商事\n");
}
