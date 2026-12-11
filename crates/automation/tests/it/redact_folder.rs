//! `redact_folder_scan` (personal information in a folder of PDFs, reported and optionally written
//! as CSV) and `redact_folder_apply` (the confirmed hits redacted into checked copies), end to end.

use pdfcraft_automation::{Automation, Content};
use pdfcraft_engine::Session;
use serde_json::{Value, json};

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    match a.call(tool, &args) {
        Ok(mut c) => match c.remove(0) {
            Content::Json(v) => v,
            other => panic!("{tool}: expected JSON, got {other:?}"),
        },
        Err(e) => panic!("{tool} {args}: {e}"),
    }
}

fn workdir(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-redact-folder-it-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn text_of(a: &mut Automation, path: &str) -> String {
    let doc = ok(a, "doc_open", json!({ "path": path }))["doc"].as_u64().unwrap();
    let pages = ok(a, "text_extract", json!({ "doc": doc }))["pages"].as_array().cloned().unwrap();
    pages.iter().map(|p| p["text"].as_str().unwrap().to_string()).collect::<Vec<_>>().join("\n")
}

/// The scan masks the values and writes an Excel-safe CSV; only the confirmed hit is redacted, into
/// a copy in another folder that passed the audit; the originals stay; nothing outside the root.
#[test]
fn redact_folder_scans_reports_and_redacts_only_confirmed_hits_into_copies() {
    let dir = workdir("e2e");
    std::fs::create_dir_all(dir.join("in").join("sub")).unwrap();
    let a_pdf = Session::new().create_from_text("a", "Phone 090-1234-5678 or 03-5555-0000").unwrap().to_vec();
    let b_pdf = Session::new().create_from_text("b", "Mail hanako@example.com").unwrap().to_vec();
    std::fs::write(dir.join("in").join("a.pdf"), &a_pdf).unwrap();
    std::fs::write(dir.join("in").join("sub").join("b.pdf"), &b_pdf).unwrap();
    std::fs::write(dir.join("in").join("broken.pdf"), b"%PDF-1.4 broken").unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();

    let scan = ok(&mut a, "redact_folder_scan", json!({ "folder": "in", "recursive": true, "report": "report.csv" }));
    assert_eq!((scan["hits"].as_u64(), scan["scanned"].as_u64(), scan["failed"].as_u64()), (Some(3), Some(2), Some(1)), "{scan}");
    assert_eq!(scan["masked"], true);
    assert!(scan["not_detected"].as_str().unwrap().contains("OCR misread"));
    let body = scan.to_string();
    assert!(!body.contains("090-1234-5678") && body.contains("***-****-**78"), "masked by default: {body}");
    let csv = std::fs::read_to_string(dir.join("report.csv")).unwrap();
    assert!(csv.starts_with('\u{feff}') && csv.contains("\r\n") && csv.contains("OCR misread"), "{csv}");
    assert!(!csv.contains("090-1234-5678"), "{csv}");
    // The report is never written over.
    assert!(a.call("redact_folder_scan", &json!({ "folder": "in", "report": "report.csv" })).is_err());
    let shown = ok(&mut a, "redact_folder_scan", json!({ "folder": "in", "recursive": true, "show_values": true }));
    assert!(shown.to_string().contains("090-1234-5678"));

    let hits: Vec<Value> = scan["files"].as_array().unwrap().iter().flat_map(|f| f["hits"].as_array().cloned().unwrap_or_default()).collect();
    let mobile = hits.iter().find(|h| h["text"].as_str().unwrap().ends_with("78")).unwrap()["id"].as_str().unwrap().to_string();
    let applied = ok(&mut a, "redact_folder_apply", json!({ "folder": "in", "output_dir": "out", "hits": [mobile] }));
    assert_eq!((applied["redacted"].as_u64(), applied["failed"].as_u64()), (Some(1), Some(0)), "{applied}");
    assert_eq!(applied["files"][0]["verified"], true);
    let copy = text_of(&mut a, "out/a.pdf");
    assert!(!copy.contains("090-1234-5678") && copy.contains("03-5555-0000"), "{copy}");
    assert!(!dir.join("out").join("sub").join("b.pdf").exists(), "an unconfirmed file gets no copy");
    assert_eq!(std::fs::read(dir.join("in").join("a.pdf")).unwrap(), a_pdf, "the original is untouched");
    let copy_doc = ok(&mut a, "doc_open", json!({ "path": "out/a.pdf" }))["doc"].clone();
    let audit = ok(&mut a, "doc_audit_redactions", json!({ "doc": copy_doc }));
    assert_eq!(audit["count"], 0, "{audit}");

    // Mistakes the caller can act on: the folder itself as output, an id that is not one, a path
    // outside the root.
    assert!(a.call("redact_folder_apply", &json!({ "folder": "in", "output_dir": "in", "hits": [hits[0]["id"]] })).is_err());
    assert!(a.call("redact_folder_apply", &json!({ "folder": "in", "output_dir": "out2", "hits": ["nope"] })).is_err());
    assert!(a.call("redact_folder_scan", &json!({ "folder": "../" })).is_err());
    assert!(a.call("redact_folder_scan", &json!({ "folder": "in", "categories": ["nope"] })).is_err());
    std::fs::remove_dir_all(dir).unwrap();
}
