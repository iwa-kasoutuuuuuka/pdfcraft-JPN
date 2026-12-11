//! `export_tables_xlsx` end to end: a synthetic PDF with a recognised Japanese table (leading
//! zeros, a formula-looking cell, a grouped number) and a ruled one, written as one workbook with a
//! sheet per table, cells as text unless numbers are asked for.

use std::io::Read as _;
use std::sync::Arc;

use pdfcraft_automation::{Automation, Content};
use pdfcraft_engine::ocr::PlacedWord;
use pdfcraft_engine::{Edit, Session};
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
    let dir = std::env::temp_dir().join(format!("pdfcraft-table-xlsx-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// 200 x 300 pt pages, each drawing its content stream.
fn pages_pdf(contents: &[&str]) -> Vec<u8> {
    let n = contents.len();
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + 2 * i)).collect();
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 200 300] >>", kids.join(" ")),
    ];
    for (i, c) in contents.iter().enumerate() {
        objs.push(format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R >>", 4 + 2 * i));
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

/// A recognised word, its top-left at (`x`, `top`) from the top of the page, 10 pt a character.
fn word(text: &str, x: f64, top: f64) -> PlacedWord {
    let w = 10.0 * text.chars().count() as f64;
    PlacedWord { text: text.into(), origin: [x, 290.0 - top], across: [w, 0.0], up: [0.0, 10.0], confidence: None, source: "test".into() }
}

/// Page 1: an unruled table of codes, amounts and notes. Page 2: a ruled 2 x 2 grid.
fn tables_pdf() -> Vec<u8> {
    let grid = "1 w 10 290 m 190 290 l S 10 270 m 190 270 l S 10 230 m 190 230 l S 10 290 m 10 230 l S 100 290 m 100 230 l S 190 290 m 190 230 l S";
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("tables.pdf", None, Arc::new(pages_pdf(&["", grid])), None).unwrap();
    let page1 = vec![
        word("番号", 10.0, 20.0),
        word("金額", 70.0, 20.0),
        word("備考", 140.0, 20.0),
        word("007", 10.0, 34.0),
        word("1,200", 70.0, 34.0),
        word("=1+1", 140.0, 34.0),
    ];
    let page2 = vec![word("項目", 15.0, 15.0), word("内容", 105.0, 15.0), word("住所", 15.0, 35.0), word("東京都", 105.0, 35.0)];
    s.apply(id, Edit::AddOcrText { page: 0, words: page1 }).unwrap();
    s.apply(id, Edit::AddOcrText { page: 1, words: page2 }).unwrap();
    s.save_bytes(id).unwrap().to_vec()
}

/// The text of the deflated part `name` of a zip written by PdfCraft (local headers carry sizes).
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
fn export_tables_xlsx_writes_a_sheet_per_table_with_text_cells_and_optional_numbers() {
    let dir = workdir("export");
    std::fs::write(dir.join("tables.pdf"), tables_pdf()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "tables.pdf" }))["doc"].as_u64().unwrap();

    let r = ok(&mut a, "export_tables_xlsx", json!({ "doc": doc, "path": "表.xlsx" }));
    assert_eq!(
        r["tables"],
        json!([
            { "sheet": "p1_t1", "page": 1, "index": 1, "rows": 2, "columns": 3, "ruled": false },
            { "sheet": "p2_t1", "page": 2, "index": 1, "rows": 2, "columns": 2, "ruled": true }
        ]),
        "{r}"
    );
    assert_eq!(r["numbers"], false);
    let book = std::fs::read(dir.join("表.xlsx")).unwrap();
    let workbook = part(&book, "xl/workbook.xml");
    assert!(workbook.contains("<sheet name=\"p1_t1\" sheetId=\"1\"") && workbook.contains("<sheet name=\"p2_t1\" sheetId=\"2\""), "{workbook}");
    let first = part(&book, "xl/worksheets/sheet1.xml");
    // Text by default: the leading zeros, the grouped number and the formula stay as written.
    for cell in ["番号", "007", "1,200", "=1+1"] {
        assert!(first.contains(&format!("t=\"inlineStr\"><is><t xml:space=\"preserve\">{cell}</t>")), "{cell}: {first}");
    }
    assert!(!first.contains("<f>") && !first.contains("<v>"), "{first}");
    assert!(part(&book, "xl/worksheets/sheet2.xml").contains(">東京都</t>"));

    // numbers: the plain number becomes one; the code and the formula stay text.
    let r = ok(&mut a, "export_tables_xlsx", json!({ "doc": doc, "path": "n.xlsx", "numbers": true, "pages": [1] }));
    assert_eq!(r["tables"].as_array().map(Vec::len), Some(1), "{r}");
    let first = part(&std::fs::read(dir.join("n.xlsx")).unwrap(), "xl/worksheets/sheet1.xml");
    assert!(first.contains("<c r=\"B2\"><v>1200</v></c>"), "{first}");
    assert!(first.contains(">007</t>") && first.contains(">=1+1</t>") && !first.contains("<f>"), "{first}");

    // Paths outside the root are refused before anything is read.
    assert!(a.call("export_tables_xlsx", &json!({ "doc": doc, "path": "../escape.xlsx" })).is_err());
    assert!(!dir.parent().unwrap().join("escape.xlsx").exists());
}

#[test]
fn a_document_without_tables_writes_no_workbook_and_says_so() {
    let dir = workdir("none");
    let mut s = Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("prose.pdf", None, Arc::new(pages_pdf(&[""])), None).unwrap();
    s.apply(id, Edit::AddOcrText { page: 0, words: vec![word("表のない普通の文章です", 10.0, 20.0)] }).unwrap();
    std::fs::write(dir.join("prose.pdf"), s.save_bytes(id).unwrap().as_slice()).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let doc = ok(&mut a, "doc_open", json!({ "path": "prose.pdf" }))["doc"].as_u64().unwrap();
    let r = ok(&mut a, "export_tables_xlsx", json!({ "doc": doc, "path": "none.xlsx" }));
    assert_eq!((r["tables"].clone(), r["file"].clone()), (json!([]), Value::Null), "{r}");
    assert!(r["warnings"].to_string().contains("no tables"), "{r}");
    assert!(!dir.join("none.xlsx").exists());
}
