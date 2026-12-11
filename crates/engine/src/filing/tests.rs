use std::sync::Arc;

use super::synthetic::{self, Lcg, Tally};
use super::*;

fn d(y: i32, m: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(y, m, day).unwrap()
}

fn read(lines: &[&str]) -> Fields {
    extract_lines(lines, &ExtractOptions::default())
}

fn read_with(lines: &[&str], companies: &[&str], own: &[&str]) -> Fields {
    let options =
        ExtractOptions { companies: companies.iter().map(|s| s.to_string()).collect(), own_names: own.iter().map(|s| s.to_string()).collect() };
    extract_lines(lines, &options)
}

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-filing-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_labelled_issue_date_wins_and_due_dates_are_never_taken() {
    let f = read(&["請求書", "お支払期限 2024年5月31日", "発行日 令和6年5月1日"]);
    assert_eq!((f.date, f.date_text.as_str()), (Some(d(2024, 5, 1)), "令和6年5月1日"));
    // Both on one line: each date is labelled by the text in front of it.
    let f = read(&["発行日 R6.5.1 お支払期限 R6.5.31"]);
    assert_eq!(f.date, Some(d(2024, 5, 1)));
    // A label alone on its line names the next line's date; a due label alone hides it.
    assert_eq!(read(&["請求日", "２０２４年５月１日"]).date, Some(d(2024, 5, 1)));
    let f = read(&["お振込期限", "2024/6/30"]);
    assert_eq!(f.date, None);
    assert!(f.notes.contains(&NOTE_NO_DATE), "{f:?}");
    // One unlabelled date is taken; two different ones are not guessed between.
    assert_eq!(read(&["2024/05/01", "ありがとうございました"]).date, Some(d(2024, 5, 1)));
    let f = read(&["2024/05/01", "2024/05/03"]);
    assert_eq!(f.date, None);
    assert!(f.notes.contains(&NOTE_DATES_DIFFER));
    // A date that does not exist, or a year alone, is not a date.
    assert_eq!(read(&["発行日 平成31年5月1日"]).date, None);
    assert_eq!(read(&["2024年度"]).date, None);
    // An era's first year and full-width digits.
    assert_eq!(read(&["発行日 令和元年５月７日"]).date, Some(d(2019, 5, 7)));
}

#[test]
fn the_total_comes_from_the_most_telling_label() {
    let lines = ["小計 ¥100,000", "消費税(10%) ¥10,000", "合計 ¥110,000", "ご請求金額 ¥110,000-"];
    let f = read(&lines);
    assert_eq!(f.amount, Some(110_000), "{f:?}");
    // Subtotals, tax, breakdowns, earlier balances and amounts before tax are passed over.
    let f = read(&["前回ご請求額 50,000円", "10%対象 合計 100,000", "消費税合計 10,000", "合計金額(税抜) 100,000", "合計金額(税込) 110,000"]);
    assert_eq!(f.amount, Some(110_000), "{f:?}");
    // The amount after the label, not a count or a rate before it.
    assert_eq!(read(&["合計 3点 ¥1,650"]).amount, Some(1650));
    assert_eq!(read(&["合計 ¥1,100 (内消費税10% ¥100)"]).amount, Some(1100));
    // Full-width digits, the full-width yen sign, a backslash for yen, letter-spaced labels.
    assert_eq!(read(&["ご請求金額 ￥１１０，０００"]).amount, Some(110_000));
    assert_eq!(read(&["ご 請 求 金 額 \\33,000"]).amount, Some(33_000));
    // The label alone, the amount on the next line.
    assert_eq!(read(&["ご請求金額", "¥55,000-"]).amount, Some(55_000));
    // Receipts.
    assert_eq!(read(&["金 12,345円也"]).amount, Some(12_345));
    assert_eq!(read(&["領収書", "¥8,800-", "但 お品代として"]).amount, Some(8_800));
    // Two different totals at the same level are not guessed between.
    let f = read(&["合計 ¥1,000", "合計 ¥2,000"]);
    assert_eq!(f.amount, None);
    assert!(f.notes.contains(&NOTE_AMOUNTS_DIFFER));
    // A phone number, a registration number or a date is never the amount.
    for line in ["合計 TEL 03-1234-5678", "合計 T1234567890123", "合計 2024/5/1", "合計 10%"] {
        assert_eq!(read(&[line]).amount, None, "{line}");
    }
    // A price in a table is not a receipt amount.
    assert_eq!(read(&["¥500", "¥700"]).amount, None);
}

#[test]
fn registered_companies_come_first_and_the_addressee_is_never_the_counterparty() {
    let lines = ["請求書", "株式会社ユーザー商会 御中", "(株)サンプル商事", "〒100-0001 東京都千代田区", "TEL 03-1234-5678"];
    // Registered: written as registered, whatever the document's abbreviation or width.
    let f = read_with(&lines, &["株式会社サンプル商事", "株式会社ミドリ工業"], &[]);
    assert_eq!((f.counterparty.as_deref(), f.counterparty_from), (Some("株式会社サンプル商事"), Some(CounterpartyFrom::Registered)));
    assert!(!f.notes.contains(&NOTE_PATTERN));
    // Registered as the addressee only: not the counterparty.
    let f = read_with(&lines, &["株式会社ユーザー商会"], &[]);
    assert_eq!(f.counterparty_from, Some(CounterpartyFrom::Pattern), "{f:?}");
    assert_eq!(f.counterparty.as_deref(), Some("株式会社サンプル商事"));
    // The pattern helper, marked for checking.
    let f = read(&lines);
    assert_eq!(f.counterparty.as_deref(), Some("株式会社サンプル商事"));
    assert!(f.notes.contains(&NOTE_PATTERN));
    // The user's own name is never taken, with or without 御中.
    let f = read_with(&["株式会社ユーザー商会", "アオバ技研株式会社 TEL 03-0000-0000"], &[], &["株式会社ユーザー商会"]);
    assert_eq!(f.counterparty.as_deref(), Some("アオバ技研株式会社"));
    // Two names and nothing telling them apart: left empty.
    let f = read(&["株式会社ミドリ", "株式会社アオバ"]);
    assert_eq!(f.counterparty, None);
    assert!(f.notes.contains(&NOTE_COUNTERPARTIES_DIFFER));
    // The issuer's details decide between two.
    let f = read(&["株式会社ミドリ", "下記の通り", "ご請求", "申し上げます", "よろしく", "株式会社アオバ", "登録番号 T1234567890123"]);
    assert_eq!(f.counterparty.as_deref(), Some("株式会社アオバ"), "{f:?}");
    // A registered name inside a longer registered one is that one.
    let f = read_with(&["ABC商事株式会社"], &["ABC", "ABC商事株式会社"], &[]);
    assert_eq!(f.counterparty.as_deref(), Some("ABC商事株式会社"));
    // Nothing at all.
    let f = read(&["ありがとうございました"]);
    assert_eq!(f.counterparty, None);
    assert!(f.notes.contains(&NOTE_NO_COUNTERPARTY));
}

#[test]
fn name_lists_are_trimmed_deduplicated_and_bounded() {
    let o = ExtractOptions::from_lists(" 株式会社A \n\n株式会社A\n株式会社B\r\n", "自社");
    assert_eq!(o.companies, ["株式会社A", "株式会社B"]);
    assert_eq!(o.own_names, ["自社"]);
    let long = "あ".repeat(MAX_NAME_CHARS + 1);
    assert!(name_list(&long).is_empty());
    let many: String = (0..MAX_NAMES + 10).map(|i| format!("会社{i}\n")).collect();
    assert_eq!(name_list(&many).len(), MAX_NAMES);
}

#[test]
fn hostile_text_neither_panics_nor_takes_long() {
    let long = "株式会社".repeat(2000) + &"9".repeat(5000);
    let lines: Vec<String> =
        (0..MAX_LINES + 50).map(|i| if i % 2 == 0 { long.clone() } else { "合計 ¥,,,¥¥ 99999999999999999999 発行日 R99.99.99".into() }).collect();
    let started = std::time::Instant::now();
    let f = extract_lines(&lines, &ExtractOptions::default());
    assert_eq!(f.amount, None);
    assert!(started.elapsed().as_secs() < 30, "{:?}", started.elapsed());
    for s in ["", "¥", "合計", "金", "也", "(株)", "株式会社", "\u{0}", "合計 ¥1,1", "1,000,0000円"] {
        let _ = read(&[s]);
        let _ = parse_amount(s);
        let _ = parse_date(s);
    }
}

#[test]
fn typed_dates_and_amounts_are_read() {
    for s in ["2024-05-01", "2024/5/1", "20240501", "令和6年5月1日", "R6.5.1", "２０２４－０５－０１"] {
        assert_eq!(parse_date(s), Some(d(2024, 5, 1)), "{s}");
    }
    for s in ["", "2024", "2024-02-30", "20241301", "2024/5/1 2024/5/2", "x2024/5/1"] {
        assert_eq!(parse_date(s), None, "{s}");
    }
    for (s, v) in [("110000", 110_000), ("110,000", 110_000), ("¥110,000-", 110_000), ("１１０，０００円", 110_000), ("0", 0)] {
        assert_eq!(parse_amount(s), Some(v), "{s}");
    }
    for s in ["", "-5", "1.5", "abc", "9999999999999999"] {
        assert_eq!(parse_amount(s), None, "{s}");
    }
}

fn row(source: &Path, date: Option<NaiveDate>, counterparty: &str, amount: Option<u64>) -> Row {
    Row { source: source.to_path_buf(), date, counterparty: counterparty.into(), amount }
}

#[test]
fn names_are_safe_on_windows_and_never_too_long() {
    assert_eq!(safe_stem("a<b>c:d\"e/f\\g|h?i*j"), "a＜b＞c：d＂e／f＼g｜h？i＊j");
    assert_eq!(safe_stem(" ..x\u{0}\u{202E}y  z.. "), "xy z");
    assert_eq!(safe_stem("CON"), "_CON");
    assert_eq!(safe_stem("lpt1.x"), "_lpt1.x");
    assert_eq!(safe_stem("..."), "_");
    let long = safe_stem(&"あ".repeat(500));
    assert_eq!(long.chars().count(), MAX_STEM_BYTES / 3, "cut by bytes before characters");
    assert_eq!(safe_stem(&"a".repeat(500)).chars().count(), MAX_STEM_CHARS);
    let wide = safe_stem(&"𠀋".repeat(500));
    assert!(wide.len() <= MAX_STEM_BYTES, "{}", wide.len());
    // The counterparty is shortened first so the path fits.
    let deep = PathBuf::from("C:\\").join("d".repeat(200));
    let r = row(Path::new("a.pdf"), Some(d(2024, 5, 1)), &"長".repeat(100), Some(110_000));
    let stem = stem_for(DEFAULT_TEMPLATE, &r, &deep).unwrap();
    assert!(stem.starts_with("20240501_長") && stem.ends_with("_110000"), "{stem}");
    assert!(deep.join(format!("{stem}_999.pdf")).to_string_lossy().encode_utf16().count() <= MAX_PATH_UNITS);
    assert!(stem_for(DEFAULT_TEMPLATE, &r, &PathBuf::from("d".repeat(300))).unwrap_err().contains("too long"));
    // Templates.
    assert_eq!(
        preview_name("{date}-{amount}-{original}", &row(Path::new("x/scan 1.pdf"), Some(d(2024, 5, 1)), "", Some(5))).unwrap(),
        "20240501-5-scan 1.pdf"
    );
    assert!(check_template("{date}_{who}").unwrap_err().contains("{who}"));
    assert!(check_template("{date").is_err());
    assert!(check_template(" ").is_err());
    // A value holding a placeholder stays as written.
    assert_eq!(preview_name("{counterparty}_{amount}", &row(Path::new("a.pdf"), None, "{amount}", Some(7))).unwrap(), "{amount}_7.pdf");
    assert_eq!(preview_name(DEFAULT_TEMPLATE, &row(Path::new("a.pdf"), None, "A", Some(1))).unwrap_err(), SKIP_NO_DATE);
}

#[test]
fn apply_copies_under_new_names_and_never_touches_or_replaces_a_file() {
    let dir = temp("apply");
    let src = dir.join("in");
    let out = dir.join("out");
    std::fs::create_dir_all(&src).unwrap();
    std::fs::create_dir_all(&out).unwrap();
    for (name, bytes) in [("a.pdf", b"%PDF-a".as_slice()), ("b.pdf", b"%PDF-b"), ("c.pdf", b"%PDF-c"), ("d.pdf", b"%PDF-d")] {
        std::fs::write(src.join(name), bytes).unwrap();
    }
    // A file already sits under the first name.
    std::fs::write(out.join("20240501_株式会社A_1000.pdf"), b"keep").unwrap();
    let rows = vec![
        row(&src.join("a.pdf"), Some(d(2024, 5, 1)), "株式会社A", Some(1000)),
        row(&src.join("b.pdf"), Some(d(2024, 5, 1)), "株式会社A", Some(1000)),
        row(&src.join("c.pdf"), None, "株式会社C", Some(5)),
        row(&src.join("d.pdf"), Some(d(2024, 6, 1)), "=HYPERLINK(\"http://x\")", Some(7)),
        row(&src.join("missing.pdf"), Some(d(2024, 6, 1)), "X", Some(7)),
    ];
    let report = apply(&rows, &ApplyOptions::new(&out), |_, _| true).unwrap();
    assert_eq!((report.copied, report.skipped, report.failed), (3, 1, 1), "{report:?}");
    assert_eq!(std::fs::read(out.join("20240501_株式会社A_1000.pdf")).unwrap(), b"keep", "an existing file is never replaced");
    assert_eq!(std::fs::read(out.join("20240501_株式会社A_1000_2.pdf")).unwrap(), b"%PDF-a");
    assert_eq!(std::fs::read(out.join("20240501_株式会社A_1000_3.pdf")).unwrap(), b"%PDF-b");
    assert!(matches!(&report.rows[2].status, RowStatus::Skipped(why) if why == SKIP_NO_DATE));
    assert_eq!(std::fs::read(out.join("20240601_=HYPERLINK(＂http：／／x＂)_7.pdf")).unwrap(), b"%PDF-d");
    // The originals are as they were.
    for (name, bytes) in [("a.pdf", b"%PDF-a".as_slice()), ("b.pdf", b"%PDF-b"), ("c.pdf", b"%PDF-c"), ("d.pdf", b"%PDF-d")] {
        assert_eq!(std::fs::read(src.join(name)).unwrap(), bytes);
    }
    // No temporary file is left behind.
    assert!(std::fs::read_dir(&out).unwrap().all(|e| !e.unwrap().file_name().to_string_lossy().ends_with(".tmp")));
    // The index: BOM, headings, one row per copy, formulas defused.
    let index = report.index.clone().unwrap();
    assert_eq!(index, out.join(DEFAULT_INDEX_NAME));
    let csv = String::from_utf8(std::fs::read(&index).unwrap()).unwrap();
    assert!(csv.starts_with("\u{feff}取引日,取引先,金額,ファイル名,元のファイル\r\n"), "{csv}");
    assert_eq!(csv.lines().count(), 4, "{csv}");
    assert!(csv.contains("2024-05-01,株式会社A,1000,20240501_株式会社A_1000_2.pdf,a.pdf\r\n"), "{csv}");
    assert!(csv.contains("\"'=HYPERLINK(\"\"http://x\"\")\""), "{csv}");
    assert!(!csv.contains(",=") && !csv.contains(",\"="), "{csv}");
    // A second run adds new copies and a second index; nothing is replaced.
    let again = apply(&rows[..1], &ApplyOptions::new(&out), |_, _| true).unwrap();
    assert_eq!(again.index, Some(out.join("索引簿_2.csv")));
    assert_eq!(std::fs::read_to_string(&index).unwrap(), csv);
}

#[test]
fn apply_refuses_the_originals_folder_bad_templates_and_stops_when_asked() {
    let dir = temp("refuse");
    std::fs::write(dir.join("a.pdf"), b"%PDF").unwrap();
    let rows = vec![row(&dir.join("a.pdf"), Some(d(2024, 5, 1)), "A", Some(1))];
    assert!(apply(&rows, &ApplyOptions::new(&dir), |_, _| true).unwrap_err().contains("originals"));
    let mut o = ApplyOptions::new(dir.join("out"));
    o.template = "{when}".into();
    assert!(apply(&rows, &o, |_, _| true).is_err());
    let mut o = ApplyOptions::new(dir.join("out"));
    o.index_name = Some("../x.csv".into());
    assert!(apply(&rows, &o, |_, _| true).is_err());
    let o = ApplyOptions::new(dir.join("out"));
    let report = apply(&rows, &o, |_, _| false).unwrap();
    assert!(report.cancelled);
    assert_eq!((report.copied, report.skipped), (0, 1));
    assert!(report.index.is_none(), "no index without copies");
    assert_eq!(std::fs::read(dir.join("a.pdf")).unwrap(), b"%PDF");
}

#[test]
fn write_new_never_replaces() {
    let dir = temp("write-new");
    let p = dir.join("x.pdf");
    write_new(&p, b"one").unwrap();
    assert_eq!(write_new(&p, b"two").unwrap_err().kind(), std::io::ErrorKind::AlreadyExists);
    assert_eq!(std::fs::read(&p).unwrap(), b"one");
}

/// `n` blank A4 pages.
fn blank(n: usize) -> Vec<u8> {
    let kids: Vec<String> = (0..n).map(|i| format!("{} 0 R", 3 + i)).collect();
    let mut objs = vec![
        "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
        format!("<< /Type /Pages /Kids [{}] /Count {n} /MediaBox [0 0 595 842] >>", kids.join(" ")),
    ];
    objs.extend((0..n).map(|_| "<< /Type /Page /Parent 2 0 R >>".to_string()));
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

/// A PDF whose text layer (as OCR writes it) holds `lines`, one word per space-separated part.
pub(super) fn text_pdf(lines: &[String]) -> Vec<u8> {
    let mut s = crate::Session::new().with_clock(|| 1_700_000_000);
    let id = s.open("t.pdf", None, Arc::new(blank(1)), None).unwrap();
    let mut words = Vec::new();
    for (k, line) in lines.iter().enumerate() {
        let y = 800.0 - 18.0 * k as f64;
        let mut x = 40.0;
        for part in line.split(' ').filter(|p| !p.is_empty()) {
            let w = 10.0 * part.chars().count() as f64;
            words.push(pdfcraft_ocr::PlacedWord {
                text: part.into(),
                origin: [x, y],
                across: [w, 0.0],
                up: [0.0, 10.0],
                confidence: None,
                source: "test".into(),
            });
            x += w + 6.0;
        }
    }
    s.apply(id, crate::Edit::AddOcrText { page: 0, words }).unwrap();
    s.save_bytes(id).unwrap().to_vec()
}

#[test]
fn fields_are_read_from_a_pdf_text_layer_and_a_textless_file_says_so() {
    let lines: Vec<String> =
        ["請求書", "株式会社ユーザー商会 御中", "ご請求金額 ¥110,000-", "発行日 令和6年5月1日", "(株)サンプル商事", "TEL 03-1234-5678"]
            .iter()
            .map(|s| s.to_string())
            .collect();
    let f = extract_pdf("t.pdf", Arc::new(text_pdf(&lines)), &ExtractOptions::default()).unwrap();
    assert_eq!((f.date, f.amount, f.counterparty.as_deref()), (Some(d(2024, 5, 1)), Some(110_000), Some("株式会社サンプル商事")), "{f:?}");
    assert_eq!(extract_pdf("b.pdf", Arc::new(blank(1)), &ExtractOptions::default()).unwrap_err(), NOTE_NO_TEXT);
    assert!(extract_pdf("x.pdf", Arc::new(b"not a pdf".to_vec()), &ExtractOptions::default()).is_err());
}

#[test]
fn a_folder_is_read_file_by_file_and_a_bad_file_does_not_stop_it() {
    let dir = temp("folder");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    let lines: Vec<String> = ["領収書", "金 5,500円也", "日付 2024/5/1", "ミドリ工業株式会社", "〒100-0001"].iter().map(|s| s.to_string()).collect();
    std::fs::write(dir.join("a.pdf"), text_pdf(&lines)).unwrap();
    std::fs::write(dir.join("broken.pdf"), b"%PDF-1.4 truncated").unwrap();
    std::fs::write(dir.join("sub").join("c.pdf"), text_pdf(&lines)).unwrap();
    let mut seen = 0;
    let r = extract_folder(&dir, false, MAX_FILES, &ExtractOptions::default(), |_, _, _| {
        seen += 1;
        true
    })
    .unwrap();
    assert_eq!(r.files.len(), 2);
    assert!(seen >= 2);
    let a = r.files.iter().find(|f| f.relative == Path::new("a.pdf")).unwrap();
    let fields = a.result.as_ref().unwrap();
    assert_eq!((fields.amount, fields.counterparty.as_deref()), (Some(5500), Some("ミドリ工業株式会社")));
    assert!(r.files.iter().any(|f| f.relative == Path::new("broken.pdf") && f.result.is_err()));
    assert_eq!(extract_folder(&dir, true, MAX_FILES, &ExtractOptions::default(), |_, _, _| true).unwrap().files.len(), 3);
    let stopped = extract_folder(&dir, true, MAX_FILES, &ExtractOptions::default(), |_, _, _| false).unwrap();
    assert!(stopped.cancelled && stopped.files.is_empty());
    assert!(extract_folder(&dir, true, 1, &ExtractOptions::default(), |_, _, _| true).unwrap_err().contains("more than 1"));
}

/// Accuracy on synthetic invoices and receipts. Run with `--nocapture` to see the numbers. The
/// bars are what is promised: almost nothing wrong (an empty field is reviewed; a wrong one may
/// not be), and most fields read.
#[test]
fn accuracy_on_synthetic_invoices() {
    let all: Vec<String> = {
        let mut r = Lcg::new(7);
        (0..4000).map(|_| synthetic::document(&mut r).issuer).collect()
    };
    let mut registered_list: Vec<String> = all.clone();
    registered_list.sort();
    registered_list.dedup();
    let registered = ExtractOptions { companies: registered_list, own_names: vec![synthetic::OWN.into()] };
    let pattern_only = ExtractOptions { companies: Vec::new(), own_names: vec![synthetic::OWN.into()] };
    let mut r = Lcg::new(2026);
    let (mut date, mut amount, mut with_list, mut without_list) = (Tally::default(), Tally::default(), Tally::default(), Tally::default());
    let n = 500;
    let mut wrong_examples = Vec::new();
    for _ in 0..n {
        let doc = synthetic::document(&mut r);
        let f = extract_lines(&doc.lines, &registered);
        date.add(f.date, doc.date);
        amount.add(f.amount, doc.amount);
        with_list.add(f.counterparty.clone(), Some(doc.issuer.clone()));
        let g = extract_lines(&doc.lines, &pattern_only);
        without_list.add(g.counterparty.clone(), Some(doc.issuer.clone()));
        if (f.date.is_some() && f.date != doc.date)
            || (f.amount.is_some() && f.amount != doc.amount)
            || (g.counterparty.is_some() && g.counterparty.as_deref() != Some(doc.issuer.as_str()))
        {
            wrong_examples.push((doc.lines.join(" / "), f.date, f.amount, g.counterparty.clone()));
        }
    }
    eprintln!("synthetic documents: {n}");
    eprintln!("{}", date.line("date"));
    eprintln!("{}", amount.line("total"));
    eprintln!("{}", with_list.line("counterparty (registered list)"));
    eprintln!("{}", without_list.line("counterparty (pattern only)"));
    for e in wrong_examples.iter().take(5) {
        eprintln!("wrong: {e:?}");
    }
    for (t, name) in [(&date, "date"), (&amount, "total"), (&with_list, "registered"), (&without_list, "pattern")] {
        assert!(t.wrong * 100 <= t.total(), "{}", t.line(name));
        assert!(t.right * 100 >= t.total() * 85, "{}", t.line(name));
    }
}

/// The same through real PDFs: the text layer written as OCR writes it (a piece per word), read
/// back, put together into lines again and read.
#[test]
fn accuracy_through_pdf_text_layers() {
    let mut r = Lcg::new(99);
    let mut tally = (Tally::default(), Tally::default(), Tally::default());
    let options = ExtractOptions { companies: Vec::new(), own_names: vec![synthetic::OWN.into()] };
    let n = 100;
    for _ in 0..n {
        let doc = synthetic::document(&mut r);
        let bytes = Arc::new(text_pdf(&doc.lines));
        let f = extract_pdf("s.pdf", bytes.clone(), &options).unwrap();
        if f.date.is_none() || f.amount.is_none() || f.counterparty.is_none() {
            eprintln!("empty: {:?}\n  read: {:?}", f.notes, pdf_lines("s.pdf", bytes).unwrap());
        }
        tally.0.add(f.date, doc.date);
        tally.1.add(f.amount, doc.amount);
        tally.2.add(f.counterparty, Some(doc.issuer));
    }
    eprintln!("synthetic PDFs: {n}");
    eprintln!("{}", tally.0.line("date"));
    eprintln!("{}", tally.1.line("total"));
    eprintln!("{}", tally.2.line("counterparty (pattern only)"));
    for (t, name) in [(&tally.0, "date"), (&tally.1, "total"), (&tally.2, "counterparty")] {
        assert!(t.wrong * 100 <= t.total() * 3, "{}", t.line(name));
        assert!(t.right * 100 >= t.total() * 80, "{}", t.line(name));
    }
}

#[test]
fn pieces_on_one_baseline_become_one_line() {
    let piece = |x: f64, y: f64, t: &str| ([x, y, x + 10.0 * t.chars().count() as f64, y + 10.0], t.to_string());
    let lines = visual_lines(vec![
        piece(200.0, 700.0, "¥110,000"),
        piece(40.0, 701.0, "ご請求金額"),
        piece(40.0, 780.0, "請求書"),
        piece(40.0, 600.0, "発行日"),
        ([0.0, 0.0, f64::NAN, 1.0], "x".into()),
        // Vertical text keeps its own line.
        ([300.0, 500.0, 310.0, 560.0], "縦書きの列".into()),
    ]);
    assert_eq!(lines, ["請求書", "ご請求金額 ¥110,000", "発行日", "縦書きの列"]);
}
