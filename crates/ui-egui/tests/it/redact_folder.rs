//! Protect ▸ Redact a folder in the real shell (egui_kittest): the scan lists masked hits and says
//! what it cannot find, nothing is checked until the person checks it, and only the checked hit is
//! redacted, into a verified copy in another folder.

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::Session;
use pdfcraft_ui_egui::Dialog;

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-ui-redact-folder-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn redact_a_folder_scans_then_redacts_only_the_checked_hit_into_a_copy() {
    let dir = temp("flow");
    let src = dir.join("in");
    std::fs::create_dir_all(&src).unwrap();
    let original = Session::new().create_from_text("t", "Phone 090-1234-5678 or 03-5555-0000").unwrap().to_vec();
    std::fs::write(src.join("a.pdf"), &original).unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.run_inline = true;
        app
    });
    h.run_steps(2);
    assert!(h.execute("redact.folder"));
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Some(Dialog::RedactFolder)), "{:?}", h.state().dialog);
    h.get_by_label_contains("OCR misread");
    h.state_mut().redact_folder.folder = Some(src.clone());
    h.state_mut().start_redact_folder_scan();
    h.run_steps(3);
    let report = h.state().redact_folder.scan.clone().expect("the scan finished");
    assert_eq!(report.hits, 2, "{report:?}");
    assert!(h.state().redact_folder.confirmed.is_empty(), "nothing is checked by default");
    // The list shows the values masked, and still says what the scan cannot find.
    h.get_by_label_contains("***-****-**78");
    h.get_by_label_contains("OCR misread");
    assert!(h.query_by_label_contains("090-1234-5678").is_none());
    // Nothing checked: nothing to redact.
    h.state_mut().redact_folder.output_dir = Some(dir.join("out"));
    h.state_mut().start_redact_folder_apply();
    h.run_steps(2);
    assert!(h.state().redact_folder.applied.is_none());
    // The person checks the mobile number in the list.
    h.get_by_label_contains("***-****-**78").click();
    h.run_steps(2);
    assert_eq!(h.state().redact_folder.confirmed.len(), 1);
    h.state_mut().start_redact_folder_apply();
    h.run_steps(3);
    let applied = h.state().redact_folder.applied.clone().expect("the redaction finished");
    assert_eq!((applied.redacted, applied.failed), (1, 0), "{applied:?}");
    h.get_by_label_contains("Redacted and verified");
    assert!(dir.join("out").join("a.pdf").exists());
    assert_eq!(std::fs::read(src.join("a.pdf")).unwrap(), original, "the original is untouched");
    // Saving the report writes the masked CSV.
    let csv = dir.join("report.csv");
    h.state_mut().save_redact_folder_report(&csv);
    let text = std::fs::read_to_string(&csv).unwrap();
    assert!(text.contains("OCR misread") && !text.contains("090-1234-5678"), "{text}");
}
