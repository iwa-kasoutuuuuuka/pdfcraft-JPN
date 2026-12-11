//! `folder_search`: every match in the PDFs of a folder, with Japanese notation variants folded,
//! end to end on synthetic documents.

use pdfcraft_automation::{Automation, Content, ToolError};
use pdfcraft_engine::{Session, export};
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
    let dir = std::env::temp_dir().join(format!("pdfcraft-folder-search-tool-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A one-page PDF whose text reads `text` in any script, through a ToUnicode map on a standard
/// font (no font file needed).
fn pdf_reading(text: &str) -> Vec<u8> {
    let mut chars: Vec<char> = Vec::new();
    for c in text.chars().filter(|&c| c != ' ') {
        if !chars.contains(&c) {
            chars.push(c);
        }
    }
    assert!(chars.len() <= 26);
    let code = |c: char| if c == ' ' { 0x20u8 } else { 0x41 + chars.iter().position(|x| *x == c).unwrap() as u8 };
    let shown: String = text.chars().map(|c| code(c) as char).collect();
    let mut bfchar = String::from("<20> <0020>\n");
    for &c in &chars {
        let mut units = [0u16; 2];
        let hex: String = c.encode_utf16(&mut units).iter().map(|u| format!("{u:04X}")).collect();
        bfchar.push_str(&format!("<{:02X}> <{hex}>\n", code(c)));
    }
    let cmap = format!(
        "/CIDInit /ProcSet findresource begin 12 dict begin begincmap /CMapName /T def /CMapType 2 def\n\
         1 begincodespacerange <00> <FF> endcodespacerange\n{} beginbfchar\n{bfchar}endbfchar\n\
         endcmap CMapName currentdict /CMap defineresource pop end end",
        chars.len() + 1
    );
    let content = format!("BT /F1 14 Tf 20 150 Td ({shown}) Tj ET");
    format!(
        "%PDF-1.7\n1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n\
         3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 600 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj\n\
         4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n\
         5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R >> endobj\n\
         6 0 obj << /Length {} >> stream\n{cmap}\nendstream endobj\ntrailer << /Root 1 0 R >>\n%%EOF",
        content.len(),
        cmap.len()
    )
    .into_bytes()
}

fn scan_pdf(sentence: &str) -> Vec<u8> {
    let mut s = Session::new();
    let text = s.create_from_text("t", sentence).unwrap();
    let id = s.open("text.pdf", None, text, None).unwrap();
    let png = export::Exporter::new(s.get(id).unwrap()).png(0, 72.0).unwrap();
    s.create_from_images(&[("scan.png".into(), png)]).unwrap().to_vec()
}

fn status<'a>(report: &'a Value, name: &str) -> &'a str {
    report["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"].as_str().unwrap().replace('\\', "/").ends_with(name))
        .unwrap_or_else(|| panic!("{name} not in {report}"))["status"]
        .as_str()
        .unwrap()
}

#[test]
fn folder_search_finds_japanese_variants_across_files_and_reports_the_rest() {
    let dir = workdir("variants");
    std::fs::create_dir_all(dir.join("in/sub")).unwrap();
    let old = pdf_reading("東京大學の資料");
    std::fs::write(dir.join("in/old.pdf"), &old).unwrap();
    std::fs::write(dir.join("in/sub/new.pdf"), pdf_reading("案内 東京大学")).unwrap();
    std::fs::write(dir.join("in/broken.pdf"), b"%PDF-1.4 truncated").unwrap();
    std::fs::write(dir.join("in/scan.pdf"), scan_pdf("A scanned page")).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();

    let r = ok(&mut a, "folder_search", json!({ "folder": "in", "query": "東京大学" }));
    assert_eq!(r["count"], 1, "{r}");
    let hit = &r["hits"][0];
    assert_eq!((hit["relative"].as_str(), hit["page"].as_u64(), hit["text"].as_str()), (Some("old.pdf"), Some(1), Some("東京大學")), "{r}");
    assert_eq!(hit["after"], "の資料");
    assert_eq!((status(&r, "old.pdf"), status(&r, "broken.pdf"), status(&r, "scan.pdf")), ("searched", "failed", "no_text"));
    assert_eq!((r["searched"].as_u64(), r["no_text"].as_u64(), r["failed"].as_u64()), (Some(1), Some(1), Some(1)));
    assert!(r["hint"].as_str().unwrap().contains("ocr_folder"), "{r}");
    assert_eq!(r["truncated"], false);

    let r = ok(&mut a, "folder_search", json!({ "folder": "in", "query": "東京大学", "recursive": true }));
    assert_eq!((r["count"].as_u64(), r["files_with_hits"].as_u64()), (Some(2), Some(2)), "{r}");
    let r = ok(&mut a, "folder_search", json!({ "folder": "in", "query": "東京大学", "recursive": true, "ignore_variants": false }));
    assert_eq!(r["count"], 1, "{r}");
    assert_eq!(r["hits"][0]["before"], "案内 ", "{r}");
    let r = ok(&mut a, "folder_search", json!({ "folder": "in", "query": "東京", "recursive": true, "max_results": 1 }));
    assert_eq!((r["count"].as_u64(), r["truncated"].as_bool()), (Some(1), Some(true)), "{r}");
    // Read only: the sources are as they were.
    assert_eq!(std::fs::read(dir.join("in/old.pdf")).unwrap(), old);

    // Refusals: outside the root, not a folder, nothing to find, too many files.
    for (args, needle) in [
        (json!({ "folder": "../elsewhere", "query": "x" }), "outside"),
        (json!({ "folder": "in/old.pdf", "query": "x" }), "folder"),
        (json!({ "folder": "in", "query": " " }), "empty"),
        (json!({ "folder": "in", "query": "x", "max_files": 1, "recursive": true }), "more than 1 PDF"),
        (json!({ "folder": "in", "query": "x", "max_results": 0 }), "max_results"),
    ] {
        let err = a.call("folder_search", &args).unwrap_err();
        assert!(err.to_string().contains(needle) || matches!(err, ToolError::InvalidArgs(_)), "{args}: {err}");
    }
}
