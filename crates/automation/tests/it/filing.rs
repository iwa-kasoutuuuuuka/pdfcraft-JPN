//! `docs_extract_fields` and `docs_rename_apply` (帳票のファイル名づけと索引簿), end to end on
//! synthetic invoices whose text layer is written as OCR writes it.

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
    let dir = std::env::temp_dir().join(format!("pdfcraft-filing-tools-{name}-{}", std::process::id()));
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

/// A one-page PDF whose text layer holds `lines`.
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

fn file<'a>(r: &'a Value, name: &str) -> &'a Value {
    r["files"].as_array().unwrap().iter().find(|f| f["file"] == name).unwrap_or_else(|| panic!("{name} not in {r}"))
}

#[test]
fn docs_extract_fields_reads_the_fields_and_leaves_unread_ones_empty() {
    let dir = workdir("extract");
    std::fs::create_dir_all(dir.join("in/sub")).unwrap();
    let a_pdf = invoice(&[
        "請求書",
        "株式会社ユーザー商会 御中",
        "ご請求金額 ¥110,000-",
        "発行日 令和6年5月1日",
        "お支払期限 令和6年5月31日",
        "(株)サンプル商事",
        "TEL 03-1234-5678",
    ]);
    std::fs::write(dir.join("in/a.pdf"), &a_pdf).unwrap();
    std::fs::write(dir.join("in/b.pdf"), invoice(&["領収書", "金 5,500円也", "株式会社ミドリ", "株式会社アオバ"])).unwrap();
    std::fs::write(dir.join("in/scan.pdf"), blank()).unwrap();
    std::fs::write(dir.join("in/broken.pdf"), b"%PDF-1.4 truncated").unwrap();
    std::fs::write(dir.join("in/sub/c.pdf"), invoice(&["合計 ¥1,100", "日付 2024/6/1", "ハヤテ運輸株式会社"])).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();

    let r =
        ok(&mut a, "docs_extract_fields", json!({ "folder": "in", "companies": ["株式会社サンプル商事"], "own_names": ["株式会社ユーザー商会"] }));
    assert_eq!((r["count"].as_u64(), r["complete"].as_u64(), r["unread"].as_u64()), (Some(4), Some(1), Some(2)), "{r}");
    let fa = file(&r, "a.pdf");
    assert_eq!(
        (fa["date"].as_str(), fa["amount"].as_u64(), fa["counterparty"].as_str()),
        (Some("2024-05-01"), Some(110_000), Some("株式会社サンプル商事")),
        "{fa}"
    );
    assert_eq!(fa["counterparty_from"], "registered");
    assert_eq!(fa["date_text"], "令和6年5月1日");
    assert_eq!(fa["proposed_name"], "20240501_株式会社サンプル商事_110000.pdf");
    // b: no date, two names and nothing telling them apart: empty with notes, never guessed.
    let fb = file(&r, "b.pdf");
    assert_eq!(fb["amount"], 5500, "{fb}");
    assert!(fb["date"].is_null() && fb["counterparty"].is_null() && fb["proposed_name"].is_null(), "{fb}");
    let notes = fb["notes"].to_string();
    assert!(notes.contains("No date") && notes.contains("Several names"), "{notes}");
    assert!(file(&r, "scan.pdf")["error"].as_str().unwrap().contains("OCR a folder"), "{r}");
    assert!(!file(&r, "broken.pdf")["error"].as_str().unwrap().is_empty());
    // Subfolders only when asked; the pattern helper is marked.
    let r = ok(&mut a, "docs_extract_fields", json!({ "folder": "in", "recursive": true, "template": "{counterparty}-{original}" }));
    let fc = file(&r, "sub/c.pdf");
    assert_eq!((fc["counterparty"].as_str(), fc["counterparty_from"].as_str()), (Some("ハヤテ運輸株式会社"), Some("pattern")), "{fc}");
    assert_eq!(fc["proposed_name"], "ハヤテ運輸株式会社-c.pdf");
    // Read only: nothing was written.
    assert_eq!(std::fs::read_dir(dir.join("in")).unwrap().count(), 5);
    assert_eq!(std::fs::read(dir.join("in/a.pdf")).unwrap(), a_pdf);
    for (args, needle) in [
        (json!({ "folder": "../x" }), "outside"),
        (json!({ "folder": "in/a.pdf" }), "not a folder"),
        (json!({ "folder": "in", "template": "{who}" }), "{who}"),
        (json!({ "folder": "in", "recursive": true, "max_files": 2 }), "more than 2"),
    ] {
        let err = a.call("docs_extract_fields", &args).unwrap_err();
        assert!(err.to_string().contains(needle), "{args}: {err}");
    }
}

/// Synthetic scans: invoices typeset with a craft-fonts face (Edit::AddText), rendered at 200 dpi, made into
/// image-only PDFs, made searchable with `ocr_folder` and read. Needs craft-fonts and an OCR
/// engine that reads Japanese, so it runs only when asked:
/// `cargo test -p pdfcraft-automation --test it filing::accuracy_on_scanned -- --ignored --nocapture`.
#[test]
#[ignore = "needs craft-fonts and a Japanese OCR engine; prints accuracy"]
fn accuracy_on_scanned_synthetic_invoices() {
    use pdfcraft_engine::export;
    let dir = workdir("scanned");
    std::fs::create_dir_all(dir.join("scans")).unwrap();
    let companies = ["株式会社サンプル商事", "ミドリ工業株式会社", "合同会社アオバ企画", "株式会社ヒカリ印刷", "カエデ技研株式会社"];
    let mut truth = Vec::new();
    for k in 0..20u64 {
        let company = companies[(k % 5) as usize];
        let total = 1100 * (k + 3) * 7;
        let (y, m, d) = (2023 + (k % 3) as i32, 1 + (k % 12) as u32, 1 + (k * 3 % 28) as u32);
        let date = if k % 2 == 0 { format!("{y}年{m}月{d}日") } else { format!("令和{}年{m}月{d}日", y - 2018) };
        let grouped = {
            let s = total.to_string();
            let mut out = String::new();
            for (i, c) in s.chars().enumerate() {
                if i > 0 && (s.len() - i).is_multiple_of(3) {
                    out.push(',');
                }
                out.push(c);
            }
            out
        };
        let text = format!(
            "請求書\n\n株式会社ユーザー商会 御中\n\n発行日 {date}\n\nご請求金額 ¥{grouped}-\n\nお支払期限 {y}年12月31日\n\n{company}\n東京都千代田区1-2-3\nTEL 03-1234-5678\n\n小計 ¥{}\n消費税 ¥{}\n合計 ¥{grouped}",
            total / 11 * 10,
            total / 11
        );
        let mut s = Session::new();
        let id = s.open("t.pdf", None, Arc::new(blank()), None).unwrap();
        let added = pdfcraft_engine::AddedText { text, rect: [50.0, 50.0, 545.0, 800.0], size: 14.0, ..Default::default() };
        if let Err(e) = s.apply(id, Edit::AddText { page: 0, text: added }) {
            eprintln!("skipped: the invoice could not be typeset ({e}); craft-fonts is needed");
            return;
        }
        let png = export::Exporter::new(s.get(id).unwrap()).png(0, 200.0).unwrap();
        let scan = s.create_from_images(&[("scan.png".into(), png)]).unwrap().to_vec();
        let name = format!("{k:02}.pdf");
        std::fs::write(dir.join("scans").join(&name), scan).unwrap();
        truth.push((name, format!("{y:04}-{m:02}-{d:02}"), total, company.to_string()));
    }
    let mut a = Automation::new().with_root(&dir).unwrap();
    let ocr = ok(&mut a, "ocr_folder", json!({ "folder": "scans", "output_dir": "ocr" }));
    eprintln!("ocr_folder: ok {} skipped {} failed {}", ocr["ok"], ocr["skipped"], ocr["failed"]);
    if ocr["ok"] == 0 {
        eprintln!("skipped: no OCR engine read the scans");
        return;
    }
    let r = ok(&mut a, "docs_extract_fields", json!({ "folder": "ocr", "own_names": ["株式会社ユーザー商会"] }));
    let mut tally = [[0usize; 3]; 3];
    for (name, date, total, company) in &truth {
        let Some(f) = r["files"].as_array().unwrap().iter().find(|f| f["file"] == name.as_str()) else { continue };
        for (i, ok_) in [
            (0, f["date"].as_str().map(|d| d == date)),
            (1, f["amount"].as_u64().map(|v| v == *total)),
            (2, f["counterparty"].as_str().map(|c| c == company)),
        ] {
            let slot = match ok_ {
                Some(true) => 0,
                None => 1,
                Some(false) => 2,
            };
            tally[i][slot] += 1;
        }
    }
    for (i, field) in ["date", "total", "counterparty (pattern only)"].iter().enumerate() {
        let [right, empty, wrong] = tally[i];
        eprintln!("{field}: right {right}, empty {empty}, wrong {wrong} of {}", truth.len());
    }
}

#[test]
fn docs_rename_apply_copies_under_new_names_with_an_index_and_never_replaces() {
    let dir = workdir("apply");
    std::fs::create_dir_all(dir.join("in")).unwrap();
    let a_pdf = invoice(&["ご請求金額 ¥110,000", "発行日 2024/5/1", "(株)サンプル商事"]);
    let b_pdf = invoice(&["領収書"]);
    std::fs::write(dir.join("in/a.pdf"), &a_pdf).unwrap();
    std::fs::write(dir.join("in/b.pdf"), &b_pdf).unwrap();
    let mut a = Automation::new().with_root(&dir).unwrap();
    let rows = json!([
        { "file": "a.pdf", "date": "2024-05-01", "counterparty": "株式会社サンプル商事", "amount": 110000 },
        // Reviewed by hand: an era date, a written amount, a name Windows can't hold as is.
        { "file": "b.pdf", "date": "令和6年6月1日", "counterparty": "A/B:商会?", "amount": "¥5,500" },
        // The same file again under the same name: numbered, not replaced.
        { "file": "a.pdf", "date": "2024-05-01", "counterparty": "株式会社サンプル商事", "amount": 110000 },
        // A field the name needs is empty: skipped.
        { "file": "b.pdf", "counterparty": "X", "amount": 1 },
    ]);
    let r = ok(&mut a, "docs_rename_apply", json!({ "folder": "in", "output_dir": "out", "rows": rows }));
    assert_eq!((r["copied"].as_u64(), r["skipped"].as_u64(), r["failed"].as_u64()), (Some(3), Some(1), Some(0)), "{r}");
    let out = dir.join("out");
    assert_eq!(std::fs::read(out.join("20240501_株式会社サンプル商事_110000.pdf")).unwrap(), a_pdf);
    assert_eq!(std::fs::read(out.join("20240501_株式会社サンプル商事_110000_2.pdf")).unwrap(), a_pdf);
    assert_eq!(std::fs::read(out.join("20240601_A／B：商会？_5500.pdf")).unwrap(), b_pdf);
    assert_eq!(r["rows"][3]["status"], "skipped");
    assert_eq!(r["rows"][3]["reason"], "The date is empty");
    let csv = String::from_utf8(std::fs::read(out.join("索引簿.csv")).unwrap()).unwrap();
    assert!(csv.starts_with('\u{feff}') && csv.contains("2024-06-01,A/B:商会?,5500,20240601_A／B：商会？_5500.pdf,b.pdf\r\n"), "{csv}");
    // The originals are as they were.
    assert_eq!(std::fs::read(dir.join("in/a.pdf")).unwrap(), a_pdf);
    assert_eq!(std::fs::read(dir.join("in/b.pdf")).unwrap(), b_pdf);
    // A second run never replaces: new numbers and a second index; or no index at all.
    let r = ok(
        &mut a,
        "docs_rename_apply",
        json!({ "folder": "in", "output_dir": "out", "rows": [{ "file": "a.pdf", "date": "2024-05-01", "counterparty": "株式会社サンプル商事", "amount": 110000 }], "index": "一覧" }),
    );
    assert!(r["rows"][0]["output"].as_str().unwrap().ends_with("_110000_3.pdf"), "{r}");
    assert!(r["index"].as_str().unwrap().ends_with("一覧.csv"), "{r}");
    let r = ok(
        &mut a,
        "docs_rename_apply",
        json!({ "folder": "in", "output_dir": "out2", "rows": [{ "file": "b.pdf", "date": "2024-06-01", "counterparty": "C", "amount": 1 }], "index": false, "template": "{original}_{date}" }),
    );
    assert!(r["index"].is_null(), "{r}");
    assert!(dir.join("out2/b_20240601.pdf").exists());
    // Refusals say what is allowed, and copy nothing.
    let one = json!([{ "file": "a.pdf", "date": "2024-05-01", "counterparty": "C", "amount": 1 }]);
    for (args, needle) in [
        (json!({ "folder": "in", "output_dir": "in", "rows": one }), "originals"),
        (json!({ "folder": "in", "output_dir": "../x", "rows": one }), "outside"),
        (json!({ "folder": "in", "output_dir": "o3", "rows": [{ "file": "../in/a.pdf" }] }), "below folder"),
        (json!({ "folder": "in", "output_dir": "o3", "rows": [{ "file": "a.pdf", "date": "2024-02-30" }] }), "not a date"),
        (json!({ "folder": "in", "output_dir": "o3", "rows": [{ "file": "a.pdf", "amount": -1 }] }), "amount"),
        (json!({ "folder": "in", "output_dir": "o3", "rows": [] }), "rows"),
        (json!({ "folder": "in", "output_dir": "o3", "rows": one, "template": "{x}" }), "{x}"),
        (json!({ "folder": "in", "output_dir": "o3", "rows": [{ "file": "nope.pdf" }] }), "not found"),
    ] {
        let err = a.call("docs_rename_apply", &args).unwrap_err();
        assert!(err.to_string().contains(needle), "{args}: {err}");
    }
    assert!(!dir.join("o3").exists() || std::fs::read_dir(dir.join("o3")).unwrap().count() == 0);
}
