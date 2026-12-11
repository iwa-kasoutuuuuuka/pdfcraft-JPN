//! `scanner_list`, `scan_create` and `page_insert_scan` end to end, with a fake scanner: no
//! hardware is listed or started.

use std::path::Path;
use std::sync::{Arc, Mutex};

use pdfcraft_automation::{Automation, Content, ToolError};
use pdfcraft_engine::scanner::{ScanControl, ScanError, ScanOutcome, ScanRequest, ScanSource, ScannerBackend, ScannerInfo};
use serde_json::{Value, json};

/// A 120 x 60 grey PNG.
fn png() -> Vec<u8> {
    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, 120, 60);
        enc.set_color(png::ColorType::Grayscale);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().unwrap();
        w.write_image_data(&vec![200u8; 120 * 60]).unwrap();
    }
    out
}

#[derive(Default)]
struct Fake {
    scanners: usize,
    pages: usize,
    requests: Mutex<Vec<ScanRequest>>,
}

impl ScannerBackend for Fake {
    fn devices(&self) -> Result<Vec<ScannerInfo>, ScanError> {
        Ok((0..self.scanners)
            .map(|i| ScannerInfo {
                id: format!("fake-{i}"),
                name: format!("Fake {i}"),
                sources: vec![ScanSource::Flatbed, ScanSource::Feeder],
                duplex: true,
            })
            .collect())
    }

    fn scan(&self, request: &ScanRequest, folder: &Path, control: &ScanControl) -> Result<ScanOutcome, ScanError> {
        self.requests.lock().unwrap().push(request.clone());
        let mut files = Vec::new();
        for i in 0..self.pages {
            let p = folder.join(format!("Scan_{i:04}.png"));
            std::fs::write(&p, png()).unwrap();
            files.push(p);
            control.set_pages(i + 1);
        }
        Ok(ScanOutcome { files, dpi: Some(144.0) })
    }
}

fn ok(a: &mut Automation, tool: &str, args: Value) -> Value {
    match a.call(tool, &args) {
        Ok(mut c) => match c.remove(0) {
            Content::Json(v) => v,
            other => panic!("{tool}: expected JSON, got {other:?}"),
        },
        Err(e) => panic!("{tool} {args}: {e}"),
    }
}

fn with_fake(fake: &Arc<Fake>) -> Automation {
    Automation::new().with_scanner(Some(fake.clone() as Arc<dyn ScannerBackend>))
}

#[test]
fn scanning_is_off_until_the_host_allows_it() {
    let mut a = Automation::new();
    let listed = ok(&mut a, "scanner_list", json!({}));
    assert_eq!(listed["available"], false);
    assert!(listed["reason"].as_str().unwrap().contains("--scanner"));
    let refused = a.call("scan_create", &json!({ "device": "any" }));
    assert!(matches!(&refused, Err(ToolError::Failed(m)) if m.contains("--scanner")), "{refused:?}");
    // Allowed, but no scanner support on this platform.
    let mut a = Automation::new().with_scanner(None);
    assert_eq!(ok(&mut a, "scanner_list", json!({}))["available"], false);
    assert!(matches!(a.call("scan_create", &json!({})), Err(ToolError::Failed(_))));
}

#[test]
fn scanners_are_listed_without_scanning() {
    let fake = Arc::new(Fake { scanners: 1, pages: 2, ..Fake::default() });
    let mut a = with_fake(&fake);
    let listed = ok(&mut a, "scanner_list", json!({}));
    assert_eq!(listed["available"], true);
    assert_eq!(listed["scanners"], json!([{ "id": "fake-0", "name": "Fake 0", "sources": ["flatbed", "feeder"], "duplex": true }]));
    assert!(fake.requests.lock().unwrap().is_empty());
}

#[test]
fn a_scan_becomes_a_new_document_one_page_per_image() {
    let fake = Arc::new(Fake { scanners: 1, pages: 3, ..Fake::default() });
    let mut a = with_fake(&fake);
    let made = ok(&mut a, "scan_create", json!({ "source": "feeder", "dpi": 200, "colour": "grey", "duplex": true }));
    assert_eq!(made["pages"], 3);
    let doc = &made["document"];
    assert_eq!(doc["pages"], 3);
    assert_eq!(doc["name"], "Scan.pdf");
    let req = fake.requests.lock().unwrap()[0].clone();
    assert_eq!((req.device.as_str(), req.source, req.dpi, req.duplex), ("fake-0", ScanSource::Feeder, 200, true));
    // 120 pixels at the scanner's 144 dpi are 60 points.
    let id = doc["doc"].as_u64().unwrap();
    let info = ok(&mut a, "doc_info", json!({ "doc": id }));
    let w = info["pages"][0]["width"].as_f64().unwrap();
    assert!((w - 60.0).abs() < 0.01, "{w}");
}

#[test]
fn a_scan_is_written_inside_the_root() {
    let root = std::env::temp_dir().join(format!("pdfcraft-scan-tool-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let fake = Arc::new(Fake { scanners: 1, pages: 1, ..Fake::default() });
    let mut a = with_fake(&fake).with_root(&root).unwrap();
    let made = ok(&mut a, "scan_create", json!({ "out": "scan.pdf" }));
    assert_eq!(made["pages"], 1);
    assert!(made.get("document").is_none());
    assert!(std::fs::read(root.join("scan.pdf")).unwrap().starts_with(b"%PDF-"));
    // An output outside the root is refused before the scanner moves.
    assert!(a.call("scan_create", &json!({ "out": "../escape.pdf" })).is_err());
    assert_eq!(fake.requests.lock().unwrap().len(), 1);
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn scanned_pages_are_inserted_and_undo_removes_them() {
    let fake = Arc::new(Fake { scanners: 1, pages: 2, ..Fake::default() });
    let mut a = with_fake(&fake);
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank", "pages": 2, "width": 300, "height": 400 }))["doc"].as_u64().unwrap();
    let out = ok(&mut a, "page_insert_scan", json!({ "doc": doc, "at": 2 }));
    assert_eq!((out["inserted"].clone(), out["pages"].clone()), (json!(2), json!(4)));
    // The scanned pages are pages 2 and 3, between the blank ones.
    let info = ok(&mut a, "doc_info", json!({ "doc": doc }));
    let widths: Vec<f64> = info["pages"].as_array().unwrap().iter().map(|p| p["width"].as_f64().unwrap().round()).collect();
    assert_eq!(widths, [300.0, 60.0, 60.0, 300.0]);
    ok(&mut a, "edit_undo", json!({ "doc": doc }));
    assert_eq!(ok(&mut a, "doc_info", json!({ "doc": doc }))["pages"].as_array().unwrap().len(), 2);
}

#[test]
fn bad_arguments_never_reach_the_scanner() {
    let fake = Arc::new(Fake { scanners: 2, pages: 1, ..Fake::default() });
    let mut a = with_fake(&fake);
    let doc = ok(&mut a, "doc_create", json!({ "from": "blank" }))["doc"].as_u64().unwrap();
    for (tool, args) in [
        // Two scanners and no device.
        ("scan_create", json!({})),
        ("scan_create", json!({ "device": "fake-0", "dpi": 9000 })),
        ("scan_create", json!({ "device": "fake-0", "source": "glass" })),
        ("scan_create", json!({ "device": "fake-0", "colour": "sepia" })),
        ("scan_create", json!({ "device": "fake-0", "duplex": true })),
        ("page_insert_scan", json!({ "doc": doc, "at": 9, "device": "fake-0" })),
        ("page_insert_scan", json!({ "doc": 999, "at": 1, "device": "fake-0" })),
    ] {
        assert!(matches!(a.call(tool, &args), Err(ToolError::InvalidArgs(_) | ToolError::Failed(_))), "{tool} {args}");
    }
    assert!(fake.requests.lock().unwrap().is_empty());
}

#[test]
fn a_scan_with_no_pages_says_so() {
    let fake = Arc::new(Fake { scanners: 1, pages: 0, ..Fake::default() });
    let mut a = with_fake(&fake);
    let got = a.call("scan_create", &json!({}));
    assert!(matches!(&got, Err(ToolError::Failed(m)) if m.contains("no pages")), "{got:?}");
}
