use super::*;
use crate::Session;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-folder-search-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

/// A one-page PDF whose text reads `text`, in any script: each character is drawn with a code of
/// a standard font that the font's ToUnicode map names as that character, so no font file is
/// needed and the text extracted is exactly `text`.
fn pdf_reading(text: &str) -> Vec<u8> {
    let mut chars: Vec<char> = Vec::new();
    for c in text.chars() {
        if c != ' ' && !chars.contains(&c) {
            chars.push(c);
        }
    }
    assert!(chars.len() <= 26, "at most 26 different characters");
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
    let mut pdf = String::from("%PDF-1.7\n");
    pdf.push_str("1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n");
    pdf.push_str("2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n");
    pdf.push_str("3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 600 300] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj\n");
    pdf.push_str(&format!("4 0 obj << /Length {} >> stream\n{content}\nendstream endobj\n", content.len()));
    pdf.push_str("5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica /ToUnicode 6 0 R >> endobj\n");
    pdf.push_str(&format!("6 0 obj << /Length {} >> stream\n{cmap}\nendstream endobj\n", cmap.len()));
    pdf.push_str("trailer << /Root 1 0 R >>\n%%EOF");
    pdf.into_bytes()
}

fn typed(text: &str) -> Vec<u8> {
    Session::new().create_from_text("t", text).unwrap().to_vec()
}

/// A page that is only a picture: no text layer.
fn scan() -> Vec<u8> {
    let mut s = Session::new();
    let text = s.create_from_text("t", "Scanned words on a picture").unwrap();
    let id = s.open("text.pdf", None, text, None).unwrap();
    let png = crate::export::Exporter::new(s.get(id).unwrap()).png(0, 72.0).unwrap();
    s.create_from_images(&[("scan.png".into(), png)]).unwrap().to_vec()
}

fn locked(text: &str) -> Vec<u8> {
    let mut doc = pdfcraft_cos::Document::open(Arc::new(typed(text))).unwrap();
    doc.set_encryption(&pdfcraft_cos::NewEncryption {
        algorithm: pdfcraft_cos::Algorithm::Aes256,
        user_password: "pw",
        owner_password: "owner",
        permissions: -1,
        encrypt_metadata: true,
        seed: [7; 32],
    })
    .unwrap();
    pdfcraft_cos::write_full(&doc, &Default::default()).unwrap()
}

fn status<'a>(report: &'a SearchReport, name: &str) -> &'a FileStatus {
    &report.files.iter().find(|f| f.path.ends_with(name)).unwrap_or_else(|| panic!("{name} not in {report:?}")).status
}

fn found_in(report: &SearchReport) -> Vec<(String, usize, String)> {
    report.hits.iter().map(|h| (h.relative.to_string_lossy().replace('\\', "/"), h.page, h.text.clone())).collect()
}

#[test]
fn japanese_variants_match_across_files_when_asked() {
    let dir = temp("variants");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    std::fs::write(dir.join("old.pdf"), pdf_reading("東京大學の資料")).unwrap();
    std::fs::write(dir.join("kana.pdf"), pdf_reading("カタカナの見本")).unwrap();
    std::fs::write(dir.join("wide.pdf"), pdf_reading("請求番号ＡＢＣ１２３")).unwrap();
    std::fs::write(dir.join("sub").join("new.pdf"), pdf_reading("東京大学の案内")).unwrap();
    std::fs::write(dir.join("note.txt"), "東京大学").unwrap();

    let mut options = SearchOptions::new(&dir, "東京大学");
    let report = search(&options, |_| true).unwrap();
    // Old kanji fold to new; subfolders only when asked.
    assert_eq!(found_in(&report), [("old.pdf".to_string(), 0, "東京大學".to_string())]);
    assert_eq!(report.searched, 3, "{report:?}");
    assert_eq!(report.hits[0].after, "の資料");
    options.recursive = true;
    let report = search(&options, |_| true).unwrap();
    assert_eq!(report.hits.len(), 2, "{report:?}");
    assert_eq!(report.files_with_hits(), 2);
    // Without the folding, only the exact spelling.
    options.ignore_variants = false;
    let report = search(&options, |_| true).unwrap();
    assert_eq!(found_in(&report), [("sub/new.pdf".to_string(), 0, "東京大学".to_string())]);

    // Hiragana finds katakana; half-width ASCII finds full-width.
    let report = search(&SearchOptions::new(&dir, "かたかな"), |_| true).unwrap();
    assert_eq!(found_in(&report), [("kana.pdf".to_string(), 0, "カタカナ".to_string())]);
    let report = search(&SearchOptions::new(&dir, "abc123"), |_| true).unwrap();
    assert_eq!(found_in(&report), [("wide.pdf".to_string(), 0, "ＡＢＣ１２３".to_string())]);
    assert_eq!(report.hits[0].before, "請求番号");
}

#[test]
fn damaged_locked_and_scanned_files_are_reported_and_the_rest_searched() {
    let dir = temp("mixed");
    std::fs::write(dir.join("a.pdf"), b"not a pdf").unwrap();
    std::fs::write(dir.join("b.pdf"), b"%PDF-1.4 broken").unwrap();
    std::fs::write(dir.join("c.pdf"), typed("The invoice total is due")).unwrap();
    std::fs::write(dir.join("d.pdf"), locked("The invoice is secret")).unwrap();
    std::fs::write(dir.join("e.pdf"), scan()).unwrap();
    let report = search(&SearchOptions::new(&dir, "INVOICE"), |_| true).unwrap();
    assert!(matches!(status(&report, "a.pdf"), FileStatus::Failed(why) if !why.is_empty()), "{report:?}");
    assert!(matches!(status(&report, "b.pdf"), FileStatus::Failed(_)), "{report:?}");
    assert_eq!(status(&report, "c.pdf"), &FileStatus::Searched { pages: 1, hits: 1, unreadable_pages: 0 });
    assert!(matches!(status(&report, "d.pdf"), FileStatus::Skipped(why) if why.contains("password")), "{report:?}");
    assert_eq!(status(&report, "e.pdf"), &FileStatus::NoText { pages: 1 });
    assert_eq!((report.searched, report.no_text, report.skipped, report.failed), (1, 1, 1, 2));
    assert_eq!(found_in(&report), [("c.pdf".to_string(), 0, "invoice".to_string())]);
    assert_eq!((report.hits[0].before.as_str(), report.hits[0].after.as_str()), ("The ", " total is due"));
    assert!(!report.truncated && !report.cancelled);
}

#[test]
fn results_stop_at_the_limit_and_a_stop_ends_the_search() {
    let dir = temp("limit");
    for name in ["1.pdf", "2.pdf", "3.pdf"] {
        std::fs::write(dir.join(name), typed("tax tax tax")).unwrap();
    }
    let mut options = SearchOptions::new(&dir, "tax");
    let report = search(&options, |_| true).unwrap();
    assert_eq!((report.hits.len(), report.truncated), (9, false));
    options.max_results = 4;
    let report = search(&options, |_| true).unwrap();
    assert_eq!(report.hits.len(), 4);
    assert!(report.truncated, "{report:?}");
    assert_eq!(report.files.len(), 2, "the search ends once the results are full");
    // Exactly at the limit is also full: more may follow.
    options.max_results = 3;
    assert!(search(&options, |_| true).unwrap().truncated);

    options.max_results = 100;
    let mut calls = 0;
    let report = search(&options, |p| {
        calls += 1;
        p.done < 1
    })
    .unwrap();
    assert!(report.cancelled);
    assert_eq!(report.files.len(), 1, "{report:?}");
}

#[test]
fn a_search_that_cannot_start_says_why() {
    let dir = temp("refused");
    for name in ["1.pdf", "2.pdf", "3.pdf"] {
        std::fs::write(dir.join(name), b"x").unwrap();
    }
    assert!(search(&SearchOptions::new(&dir, "  "), |_| true).unwrap_err().contains("empty"));
    assert!(search(&SearchOptions::new(&dir, "a".repeat(MAX_QUERY_CHARS + 1)), |_| true).unwrap_err().contains("longer"));
    let mut options = SearchOptions::new(&dir, "x");
    options.max_files = 2;
    assert!(search(&options, |_| true).unwrap_err().contains("more than 2 PDF files"));
    options.max_files = 10;
    options.max_file_bytes = 0;
    let report = search(&options, |_| true).unwrap();
    assert_eq!(report.failed, 3, "an oversize file fails alone: {report:?}");
    assert!(search(&SearchOptions::new(dir.join("nope"), "x"), |_| true).is_err());
}

#[test]
fn snippets_are_one_line_and_bounded() {
    assert_eq!(snippet("a\n b  c", 10, false), "a b c");
    assert_eq!(snippet("abcdef", 3, false), "abc");
    assert_eq!(snippet("abcdef", 3, true), "def");
    assert_eq!(snippet("日本語の文", 2, true), "の文");
}
