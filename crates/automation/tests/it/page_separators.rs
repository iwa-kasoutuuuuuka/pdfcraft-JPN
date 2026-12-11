//! `page_find_blank`, `page_find_separators`, `separator_sheet_create` and `doc_split` at
//! separators, end to end: a seal alone is not blank, finding changes nothing, and splitting leaves
//! the separator pages out.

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
    let dir = std::env::temp_dir().join(format!("pdfcraft-separators-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn page_count(a: &mut Automation, doc: u64) -> u64 {
    ok(a, "doc_info", json!({ "doc": doc }))["document"]["pages"].as_u64().unwrap()
}

fn pages_of(path: &std::path::Path) -> usize {
    let mut s = Session::new();
    let id = s.open("p.pdf", None, std::sync::Arc::new(std::fs::read(path).unwrap()), None).unwrap();
    s.get(id).unwrap().info.pages.len()
}

#[test]
fn blank_pages_are_found_without_changes_and_split_at_or_deleted() {
    let dir = workdir("blank");
    let bytes = Session::new().create_blank(595.0, 842.0, 5).unwrap();
    std::fs::write(dir.join("batch.pdf"), bytes.as_ref()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "batch.pdf" }))["doc"].as_u64().unwrap();
    // Page 2 carries only a seal (a Stamp comment), page 4 only a page number.
    ok(&mut a, "page_add_seal", json!({ "doc": doc, "page": 2, "at": [400, 600], "name": "SATO" }));
    ok(&mut a, "doc_header_footer", json!({ "doc": doc, "pages": [4], "footer_center": "<<- 1 ->>" }));
    let found = ok(&mut a, "page_find_blank", json!({ "doc": doc }));
    assert_eq!(found["blank_pages"], json!([1, 3, 5]), "{found}");
    // The seal's appearance carries its name as text, so it is "text" (or "marks"), never blank.
    assert_ne!(found["pages"][1]["verdict"], "blank");
    assert_eq!(found["pages"][3]["verdict"], "text");
    assert_eq!(page_count(&mut a, doc), 5);
    // Split at the blank pages: what is between them, the blank pages left out.
    let split = ok(&mut a, "doc_split", json!({ "doc": doc, "separators": [1, 3, 5], "out_dir": "parts" }));
    let files = split["files"].as_array().unwrap();
    assert_eq!(files.iter().map(|f| (f["first_page"].as_u64().unwrap(), f["last_page"].as_u64().unwrap())).collect::<Vec<_>>(), vec![(2, 2), (4, 4)]);
    assert!(files.iter().all(|f| pages_of(std::path::Path::new(f["path"].as_str().unwrap())) == 1));
    // Delete them: the user's step, through the existing tool.
    ok(&mut a, "page_delete", json!({ "doc": doc, "pages": [1, 3, 5] }));
    assert_eq!(page_count(&mut a, doc), 2);
    // Out-of-range settings are refused with what is allowed.
    let e = a.call("page_find_blank", &json!({ "doc": doc, "tolerance_ppm": 5000 })).unwrap_err().to_string();
    assert!(e.contains("between 0 and 1000"), "{e}");
    let e = a.call("doc_split", &json!({ "doc": doc, "separators": [1], "every": 2, "out_dir": "x" })).unwrap_err().to_string();
    assert!(e.contains("exactly one"), "{e}");
}

#[test]
fn qr_separator_sheets_split_a_batch_and_name_the_parts() {
    let dir = workdir("qr");
    let mut a = Automation::new().with_root(&dir).unwrap();
    let made = ok(&mut a, "separator_sheet_create", json!({ "names": ["請求書A社", null], "out": "sheets.pdf", "open": false }));
    assert_eq!(made["sheets"], 2);
    let bytes = Session::new().create_from_text("Report", "Report text").unwrap();
    std::fs::write(dir.join("scan.pdf"), bytes.as_ref()).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "scan.pdf" }))["doc"].as_u64().unwrap();
    // [sheet 請求書A社, blank, sheet, Report]
    ok(&mut a, "page_insert_file", json!({ "doc": doc, "path": "sheets.pdf", "at": 1 }));
    ok(&mut a, "page_insert_blank", json!({ "doc": doc, "at": 2 }));
    let found = ok(&mut a, "page_find_separators", json!({ "doc": doc }));
    assert_eq!(found["separators"], json!([{ "page": 1, "name": "請求書A社" }, { "page": 3, "name": null }]), "{found}");
    assert_eq!(found["parts"], json!([{ "first_page": 2, "last_page": 2, "name": "請求書A社" }, { "first_page": 4, "last_page": 4, "name": null }]));
    let split = ok(&mut a, "doc_split", json!({ "doc": doc, "qr_separators": true, "out_dir": "out" }));
    let names: Vec<String> = split["files"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| std::path::Path::new(f["path"].as_str().unwrap()).file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names, vec!["scan-請求書A社.pdf", "scan-part2.pdf"]);
    assert_eq!(page_count(&mut a, doc), 4);
    // A document without sheets says so, and writes nothing.
    std::fs::write(dir.join("plain.pdf"), Session::new().create_blank(595.0, 842.0, 2).unwrap().as_ref()).unwrap();
    let plain = ok(&mut a, "doc_open", json!({ "path": "plain.pdf" }))["doc"].as_u64().unwrap();
    let e = a.call("doc_split", &json!({ "doc": plain, "qr_separators": true, "out_dir": "y" })).unwrap_err().to_string();
    assert!(e.contains("no separator sheet"), "{e}");
    assert!(!dir.join("y").exists());
}
