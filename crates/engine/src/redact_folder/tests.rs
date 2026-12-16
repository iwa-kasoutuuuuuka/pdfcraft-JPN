use super::*;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-redact-folder-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn pdf(text: &str) -> Vec<u8> {
    Session::new().create_from_text("t", text).unwrap().to_vec()
}

/// A one-page PDF with nothing on the page: a scan without a text layer, as far as search sees.
fn blank_pdf() -> Vec<u8> {
    let objs = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 300] /Contents 4 0 R >>",
        "<< /Length 0 >>\nstream\n\nendstream",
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

fn text_of(bytes: &[u8]) -> String {
    let mut r = PageRenderer::new(Arc::new(bytes.to_vec()), RenderConfig::default());
    (0..r.page_count()).map(|p| page_text(&mut r, p).map(|t| t.plain_text()).unwrap_or_default()).collect::<Vec<_>>().join("\n")
}

fn options(dir: &Path) -> RedactFolderOptions {
    let mut o = RedactFolderOptions::new(dir);
    o.recursive = true;
    o
}

/// The scan lists every hit with an id, counts the pages it could not search, keeps going past a
/// damaged file, and leaves every file as it was.
#[test]
fn the_scan_reports_hits_and_pages_without_text_and_changes_nothing() {
    let dir = temp("scan");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let a = pdf("Phone 090-1234-5678 or 03-5555-0000\nMail taro.yamada@example.co.jp");
    let b = pdf("Zip 100-0001\nDate 2024-11-11");
    std::fs::write(dir.join("a.pdf"), &a).unwrap();
    std::fs::write(dir.join("sub").join("b.pdf"), &b).unwrap();
    std::fs::write(dir.join("broken.pdf"), b"%PDF-1.4 broken").unwrap();
    std::fs::write(dir.join("scan.pdf"), blank_pdf()).unwrap();
    let report = scan(&options(&dir), |_| true).unwrap();
    assert_eq!((report.scanned, report.skipped, report.failed), (3, 0, 1), "{report:?}");
    assert_eq!(report.hits, 4, "{report:?}");
    assert_eq!(report.pages_without_text, 1);
    let file = |name: &str| report.files.iter().find(|f| relative_text(&f.relative).as_deref() == Some(name)).unwrap();
    let texts: Vec<&str> = file("a.pdf").hits().iter().map(|h| h.text.as_str()).collect();
    assert_eq!(texts, ["090-1234-5678", "03-5555-0000", "taro.yamada@example.co.jp"]);
    assert_eq!(file("sub/b.pdf").hits()[0].category, PiiCategory::PostalCode);
    assert!(matches!(&file("scan.pdf").status, ScanStatus::Scanned { pages_without_text, .. } if pages_without_text == &[0]));
    // Ids name the file, the page and the place, and are told apart.
    let ids: Vec<&str> = report.ids().collect();
    assert!(ids.iter().all(|id| parse_id(id).is_some()), "{ids:?}");
    assert!(ids[0].starts_with("a.pdf#1:"), "{ids:?}");
    assert_eq!(parse_id(ids[3]).unwrap().relative, "sub/b.pdf");
    assert_eq!(ids.iter().collect::<std::collections::HashSet<_>>().len(), 4);
    assert_eq!(std::fs::read(dir.join("a.pdf")).unwrap(), a, "the scan changes nothing");
    // Nothing to look for, and a folder that is not one, are the caller's mistakes.
    let mut none = options(&dir);
    none.categories.clear();
    assert!(scan(&none, |_| true).is_err());
    assert!(scan(&options(&dir.join("a.pdf")), |_| true).unwrap_err().contains("not a folder"));
    // A stop ends the scan.
    let mut calls = 0;
    let stopped = scan(&options(&dir), |_| {
        calls += 1;
        calls < 2
    })
    .unwrap();
    assert!(stopped.cancelled);
    std::fs::remove_dir_all(dir).unwrap();
}

#[test]
fn values_are_masked_but_for_their_last_two_characters() {
    assert_eq!(mask("090-1234-5678"), "***-****-**78");
    assert_eq!(mask("1234 5678 9018"), "**** **** **18");
    assert_eq!(mask("taro@example.jp"), "****@*******.jp");
    assert_eq!(mask("〒１００－０００１"), "〒***－**０１");
    assert_eq!(mask("東京都千代田区丸の内1-1-1"), format!("{}-1-1", "*".repeat(11)));
    // Too short to show any of it.
    assert_eq!(mask("1234"), "****");
}

/// The CSV opens in a spreadsheet as it reads: byte order mark, CRLF, the warning first, the values
/// masked by default, and nothing a spreadsheet would run as a formula.
#[test]
fn the_csv_report_is_safe_for_a_spreadsheet_and_masks_by_default() {
    let dir = temp("csv");
    std::fs::write(dir.join("=cmd.pdf"), pdf("Phone 0312345678")).unwrap();
    std::fs::write(dir.join("scan.pdf"), blank_pdf()).unwrap();
    let report = scan(&options(&dir), |_| true).unwrap();
    assert_eq!(report.hits, 1, "{report:?}");
    let masked = String::from_utf8(report_csv(&report, false, &CsvLabels::default())).unwrap();
    assert!(masked.starts_with('\u{feff}'));
    let lines: Vec<&str> = masked.trim_start_matches('\u{feff}').split("\r\n").collect();
    assert!(lines[0].contains("OCR misread"), "{masked}");
    assert!(lines[1].contains("masked"), "{masked}");
    assert!(!masked.contains("0312345678"), "{masked}");
    assert!(masked.contains("********78"), "{masked}");
    assert!(masked.contains("'=cmd.pdf"), "a formula-looking name is defused: {masked}");
    assert!(masked.contains("No text on these pages"), "{masked}");
    assert!(!masked.replace("\r\n", "").contains('\n'), "every line ends in CRLF");
    let shown = String::from_utf8(report_csv(&report, true, &CsvLabels::default())).unwrap();
    assert!(shown.contains("'0312345678"), "the leading zero survives: {shown}");
    assert!(!shown.contains("are masked"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Only the confirmed hits are redacted, into a copy in another folder; the original stays, the
/// unconfirmed hit stays readable in the copy, and the copy passed the checks before it was
/// written. A copy never replaces a file, and a file changed since the scan is refused.
#[test]
fn confirmed_hits_are_redacted_into_checked_copies_and_the_originals_stay() {
    let dir = temp("apply");
    let src = dir.join("in");
    let out = dir.join("out");
    std::fs::create_dir_all(src.join("sub")).unwrap();
    let a = pdf("Phone 090-1234-5678 or 03-5555-0000\nName Taro");
    let b = pdf("Zip 100-0001 here");
    let c = pdf("Mail hanako@example.com");
    std::fs::write(src.join("a.pdf"), &a).unwrap();
    std::fs::write(src.join("sub").join("b.pdf"), &b).unwrap();
    std::fs::write(src.join("c.pdf"), &c).unwrap();
    let opts = options(&src);
    let report = scan(&opts, |_| true).unwrap();
    let id_of = |text: &str| report.files.iter().flat_map(|f| f.hits()).find(|h| h.text == text).unwrap().id.clone();
    // c.pdf is changed after the scan.
    let c_id = id_of("hanako@example.com");
    std::fs::write(src.join("c.pdf"), pdf("Mail hanako@example.com again")).unwrap();
    let confirmed = vec![id_of("090-1234-5678"), id_of("100-0001"), c_id];
    let mut written = Vec::new();
    let applied = apply(
        &opts,
        &out,
        &confirmed,
        |path, bytes| {
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, bytes).unwrap();
            written.push(path.to_path_buf());
            Ok(())
        },
        |_| true,
    )
    .unwrap();
    assert_eq!((applied.redacted, applied.skipped, applied.failed, applied.applied), (2, 0, 1, 2), "{applied:?}");
    let failed = applied.files.iter().find(|f| f.relative == "c.pdf").unwrap();
    assert!(matches!(&failed.status, ApplyStatus::Failed(why) if why.contains("changed after the scan")), "{failed:?}");
    assert!(!out.join("c.pdf").exists(), "nothing is written for a refused file");
    let copy = text_of(&std::fs::read(out.join("a.pdf")).unwrap());
    assert!(!copy.contains("090-1234-5678") && !copy.contains("5678"), "{copy}");
    assert!(copy.contains("03-5555-0000") && copy.contains("Taro"), "the unconfirmed hit and the rest stay: {copy}");
    assert!(!text_of(&std::fs::read(out.join("sub").join("b.pdf")).unwrap()).contains("100-0001"));
    assert_eq!(std::fs::read(src.join("a.pdf")).unwrap(), a, "the original is untouched");
    assert_eq!(std::fs::read(src.join("sub").join("b.pdf")).unwrap(), b);
    assert_eq!(written.len(), 2);
    // Again: the copies exist, so they are left alone.
    let again = apply(&opts, &out, &confirmed[..1], |_, _| panic!("nothing is written over a copy"), |_| true).unwrap();
    assert_eq!(again.skipped, 1, "{again:?}");
    // The run's own mistakes.
    assert!(apply(&opts, &src, &confirmed, |_, _| Ok(()), |_| true).unwrap_err().contains("another folder"));
    assert!(apply(&opts, &out, &[], |_, _| Ok(()), |_| true).is_err());
    assert!(apply(&opts, &out, &["nonsense".into()], |_, _| Ok(()), |_| true).unwrap_err().contains("not a hit id"));
    let outside = confirmed[0].replacen("a.pdf", "../a.pdf", 1);
    assert!(apply(&opts, &out, &[outside], |_, _| Ok(()), |_| true).unwrap_err().contains("outside the folder"));
    std::fs::remove_dir_all(dir).unwrap();
}

/// The check refuses a copy that still shows a value, and one with a mark left unapplied.
#[test]
fn the_check_refuses_a_copy_that_still_shows_the_value_or_a_mark() {
    let bytes = Arc::new(pdf("Phone 090-1234-5678"));
    let expect = [(0, squash("090-1234-5678"), 0)];
    assert_eq!(verify(&bytes, 1, &expect), Err("not verified: text that was to be removed can still be read"));
    assert_eq!(verify(&bytes, 2, &expect), Err("not verified: the redacted copy has a different number of pages"));
    // Allowed once (an unconfirmed hit of the same value): passes.
    assert_eq!(verify(&bytes, 1, &[(0, squash("090-1234-5678"), 1)]), Ok(()));
    // A mark that was never applied.
    let mut s = Session::new();
    let id = s.open("m.pdf", None, bytes.clone(), None).unwrap();
    let shape = Shape::Redact { quads: vec![[10.0, 10.0, 50.0, 10.0, 50.0, 30.0, 10.0, 30.0]], overlay: String::new(), look: Default::default() };
    let mark =
        Edit::AddAnnotation(NewAnnotation { page: 0, style: Style::default_for(&shape), shape, contents: String::new(), author: String::new() });
    s.apply(id, mark).unwrap();
    let marked = s.save_bytes(id).unwrap();
    assert_eq!(verify(&marked, 1, &[]), Err("not verified: redaction marks were left unapplied"));
}

#[test]
fn ids_are_parsed_strictly() {
    let id = hit_id("sub/a#b.pdf", 0, &(3..9), PiiCategory::Phone, "0123456789abcdef");
    assert_eq!(id, "sub/a#b.pdf#1:3-9:phone@0123456789abcdef");
    let parsed = parse_id(&id).unwrap();
    assert_eq!((parsed.relative.as_str(), parsed.page, parsed.glyphs, parsed.category), ("sub/a#b.pdf", 0, 3..9, PiiCategory::Phone));
    for bad in
        ["a.pdf#0:3-9:phone@0123456789abcdef", "a.pdf#1:9-3:phone@0123456789abcdef", "a.pdf#1:3-9:nope@0123456789abcdef", "a.pdf#1:3-9:phone@xyz"]
    {
        assert!(parse_id(bad).is_none(), "{bad}");
    }
    for bad in ["../a.pdf", "a/../b.pdf", "C:/a.pdf", "a\\b.pdf", "/a.pdf", ""] {
        assert!(safe_parts(bad).is_none(), "{bad}");
    }
    assert_eq!(safe_parts("sub/a.pdf"), Some(vec!["sub", "a.pdf"]));
}
