use std::sync::Arc;

use super::*;

/// A4 in whole points.
const W: f64 = 595.0;
const H: f64 = 842.0;

/// A page: its content stream and, optionally, an RGB scan (`width`, `height`, samples) drawn as
/// `/Scan`.
struct TestPage {
    content: String,
    scan: Option<(usize, usize, Vec<u8>)>,
}

fn page(content: &str) -> TestPage {
    TestPage { content: content.into(), scan: None }
}

/// A page that is a scan covering the whole sheet.
fn scan_page(scan: (usize, usize, Vec<u8>)) -> TestPage {
    TestPage { content: format!("q {W} 0 0 {H} 0 0 cm /Scan Do Q"), scan: Some(scan) }
}

/// A4 pages, Helvetica as /F1.
fn pages_pdf(pages: &[TestPage]) -> Vec<u8> {
    let mut objs: Vec<Vec<u8>> = vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(), Vec::new()];
    objs.push(b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".to_vec());
    let mut kids = Vec::new();
    for p in pages {
        let page_no = objs.len() + 1;
        kids.push(format!("{page_no} 0 R"));
        let xobject = match &p.scan {
            Some(_) => format!(" /XObject << /Scan {} 0 R >>", page_no + 2),
            None => String::new(),
        };
        objs.push(
            format!("<< /Type /Page /Parent 2 0 R /Contents {} 0 R /Resources << /Font << /F1 3 0 R >>{xobject} >> >>", page_no + 1).into_bytes(),
        );
        objs.push(format!("<< /Length {} >>\nstream\n{}\nendstream", p.content.len() + 1, p.content).into_bytes());
        if let Some((w, h, rgb)) = &p.scan {
            let mut o = format!(
                "<< /Type /XObject /Subtype /Image /Width {w} /Height {h} /ColorSpace /DeviceRGB /BitsPerComponent 8 /Length {} >>\nstream\n",
                rgb.len()
            )
            .into_bytes();
            o.extend_from_slice(rgb);
            o.extend_from_slice(b"\nendstream");
            objs.push(o);
        }
    }
    objs[1] = format!("<< /Type /Pages /Kids [{}] /Count {} /MediaBox [0 0 {W} {H}] >>", kids.join(" "), pages.len()).into_bytes();
    let mut out = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objs.iter().enumerate() {
        offsets.push(out.len());
        out.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        out.extend_from_slice(o);
        out.extend_from_slice(b"\nendobj\n");
    }
    let xref = out.len();
    out.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes());
    for o in offsets {
        out.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    out.extend_from_slice(format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n", objs.len() + 1).as_bytes());
    out
}

fn source(bytes: Vec<u8>) -> (Session, crate::DocId, ExportSource) {
    let mut s = Session::new();
    let id = s.open("t.pdf", None, Arc::new(bytes), None).unwrap();
    let src = s.get(id).unwrap().export_source();
    (s, id, src)
}

/// A scanned sheet at 100 dpi: off-white paper with grain, a few specks of dust, and the faint
/// lines of text showing through from the back of the sheet (裏写り).
struct Scan {
    w: usize,
    h: usize,
    rgb: Vec<u8>,
}

impl Scan {
    fn sheet() -> Scan {
        let (w, h) = (827, 1169);
        let mut rgb = Vec::with_capacity(w * h * 3);
        let mut seed = 12345u32;
        for _ in 0..w * h {
            seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
            let grain = ((seed >> 16) % 11) as i32 - 5;
            let v = (232 + grain) as u8;
            rgb.extend_from_slice(&[v, v, (v as i32 - 8) as u8]);
        }
        let mut s = Scan { w, h, rgb };
        // Show-through: twenty lines of "words", 25 points lighter than the paper.
        for line in 0..20 {
            let y = 120 + line * 40;
            let mut x = 110;
            while x < 700 {
                s.fill(x, y, 9 + (x % 7), 14, [207, 207, 200]);
                x += 14 + (x % 5);
            }
        }
        // Dust: isolated dark pixels.
        for i in 0..40 {
            s.fill(50 + i * 17 % 700, 60 + i * 29 % 1000, 1, 1, [60, 60, 60]);
        }
        s
    }

    fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, rgb: [u8; 3]) {
        for yy in y..(y + h).min(self.h) {
            for xx in x..(x + w).min(self.w) {
                let i = (yy * self.w + xx) * 3;
                self.rgb[i..i + 3].copy_from_slice(&rgb);
            }
        }
    }

    /// A printed page number `- 3 -` at the bottom centre, 2-pixel strokes (about 0.5 mm).
    fn page_number(mut self) -> Scan {
        let ink = [40, 40, 40];
        let (x, y) = (400, 1100);
        self.fill(x - 22, y + 9, 8, 2, ink); // -
        // 3: three bars and the right side.
        self.fill(x, y, 10, 2, ink);
        self.fill(x, y + 9, 10, 2, ink);
        self.fill(x, y + 18, 10, 2, ink);
        self.fill(x + 8, y, 2, 20, ink);
        self.fill(x + 24, y + 9, 8, 2, ink); // -
        self
    }

    /// A red seal: a ring about 15 mm across, 3 pixels wide.
    fn seal(mut self) -> Scan {
        let (cx, cy, r) = (600.0f64, 900.0f64, 30.0f64);
        for y in 860..940 {
            for x in 560..640 {
                let d = ((x as f64 - cx).powi(2) + (y as f64 - cy).powi(2)).sqrt();
                if (r - 3.0..=r).contains(&d) {
                    self.fill(x, y, 1, 1, [205, 45, 40]);
                }
            }
        }
        self
    }

    fn done(self) -> (usize, usize, Vec<u8>) {
        (self.w, self.h, self.rgb)
    }
}

fn verdicts(findings: &[PageFinding]) -> Vec<Verdict> {
    findings.iter().map(|f| f.verdict).collect()
}

#[test]
fn blank_pages_are_found_and_page_numbers_seals_and_text_are_not_blank() {
    let pages = [
        page(""),
        scan_page(Scan::sheet().done()),
        scan_page(Scan::sheet().page_number().done()),
        scan_page(Scan::sheet().seal().done()),
        page("BT /F1 10 Tf 290 30 Td (- 3 -) Tj ET"),
        // A page number drawn as shapes, not text: 0.8 pt strokes.
        page("0 g 300 30 5 0.8 re 300 33.6 5 0.8 re 300 37.2 5 0.8 re 304.2 30 0.8 8 re f"),
        // A seal drawn in vector, 15 mm across.
        page(
            "q 0.85 0.12 0.1 RG 2 w 450 200 m 450 223.5 431 242.5 407.5 242.5 c 384 242.5 365 223.5 365 200 c 365 176.5 384 157.5 407.5 157.5 c 431 157.5 450 176.5 450 200 c S Q",
        ),
        page("0 g 0 0 595 842 re f"),
    ];
    let (_s, _id, src) = source(pages_pdf(&pages));
    let found = find_pages(src, &(0..8).collect::<Vec<_>>(), &FindSettings { thumbnails: true, ..Default::default() }, |_, _| true).unwrap();
    assert_eq!(
        verdicts(&found),
        vec![Verdict::Blank, Verdict::Blank, Verdict::Marks, Verdict::Marks, Verdict::Text, Verdict::Marks, Verdict::Marks, Verdict::Dark],
        "{found:?}"
    );
    // The page number is well above the default tolerance, not just over it.
    assert!(found[2].ink_ppm > 3 * DEFAULT_TOLERANCE_PPM, "{}", found[2].ink_ppm);
    assert!(found[5].ink_ppm > 3 * DEFAULT_TOLERANCE_PPM, "{}", found[5].ink_ppm);
    // Blank pages carry a picture for the user to confirm; the others don't.
    let thumb = found[1].thumb.as_ref().unwrap();
    assert!(thumb.width.max(thumb.height) <= THUMB_SIDE && thumb.rgba.len() == (thumb.width * thumb.height * 4) as usize);
    assert!(found[2].thumb.is_none() && found[4].thumb.is_none());
}

#[test]
fn a_higher_tolerance_takes_a_page_with_a_small_mark_for_blank() {
    let (_s, _id, src) = source(pages_pdf(&[scan_page(Scan::sheet().page_number().done())]));
    let strict = find_pages(src.clone(), &[0], &FindSettings::default(), |_, _| true).unwrap();
    let lax = find_pages(src, &[0], &FindSettings { tolerance_ppm: MAX_TOLERANCE_PPM, ..Default::default() }, |_, _| true).unwrap();
    assert_eq!((strict[0].verdict, lax[0].verdict), (Verdict::Marks, Verdict::Blank));
}

#[test]
fn marks_in_the_margin_band_are_not_looked_at() {
    // A scanner's dark edge along the left side, 3 mm wide.
    let (_s, _id, src) = source(pages_pdf(&[page("0.1 g 0 0 8 842 re f")]));
    let found = find_pages(src.clone(), &[0], &FindSettings::default(), |_, _| true).unwrap();
    assert_eq!(found[0].verdict, Verdict::Blank);
    let none = find_pages(src, &[0], &FindSettings { margin_mm: 0.0, ..Default::default() }, |_, _| true).unwrap();
    assert_eq!(none[0].verdict, Verdict::Marks);
}

#[test]
fn a_run_can_be_stopped_and_refuses_pages_that_do_not_exist() {
    let (_s, _id, src) = source(pages_pdf(&[page(""), page("")]));
    let stopped = find_pages(src.clone(), &[0, 1], &FindSettings::default(), |done, _| done < 1);
    assert!(matches!(stopped, Err(EditError::Cancelled)));
    let missing = find_pages(src, &[0, 2], &FindSettings::default(), |_, _| true);
    assert!(matches!(missing, Err(EditError::Invalid(m)) if m.contains("page 3")));
}

#[test]
fn separator_sheets_are_read_back_with_their_names() {
    let s = Session::new();
    let sheets = s.separator_sheet_bytes(&[Some("請求書 A社".into()), None], None).unwrap();
    let mut s = Session::new();
    let id = s.open("sheets.pdf", None, sheets, None).unwrap();
    let src = s.get(id).unwrap().export_source();
    let found = find_pages(src, &[0, 1], &FindSettings { qr: true, thumbnails: true, ..Default::default() }, |_, _| true).unwrap();
    assert_eq!(found[0].separator, Some(Separator { name: Some("請求書 A社".into()) }));
    assert_eq!(found[1].separator, Some(Separator { name: None }));
    // A sheet has text, so it is never taken for a blank page, but it still has a picture.
    assert_eq!(verdicts(&found), vec![Verdict::Text, Verdict::Text]);
    assert!(found[0].thumb.is_some());
}

#[test]
fn a_qr_code_that_is_not_a_separator_is_not_one() {
    assert_eq!(parse_payload(b"https://example.com/invoice/1"), None);
    assert_eq!(parse_payload(b"PDFCRAFT-SEPARATORX"), None);
    assert_eq!(parse_payload(b"PDFCRAFT-SEPARATOR"), Some(Separator { name: None }));
    assert_eq!(parse_payload(b"PDFCRAFT-SEPARATOR: "), Some(Separator { name: None }));
    assert_eq!(parse_payload("PDFCRAFT-SEPARATOR:見積書\u{7}".as_bytes()), Some(Separator { name: Some("見積書".into()) }));
    assert_eq!(parse_payload(&[0xff, 0xfe]), None);
    assert_eq!(separator_payload(Some("  ")), SEPARATOR_CODE);
    assert_eq!(separator_payload(Some(&"あ".repeat(200))).chars().count(), SEPARATOR_CODE.len() + 1 + MAX_NAME_CHARS);
}

#[test]
fn parts_between_separators_leave_the_separators_out() {
    assert_eq!(parts_between(10, &[3, 7]), vec![0..3, 4..7, 8..10]);
    // At the ends, twice in a row, out of order, repeated or past the end: no empty parts.
    assert_eq!(parts_between(10, &[9, 0, 4, 5, 5, 42]), vec![1..4, 6..9]);
    assert_eq!(parts_between(3, &[0, 1, 2]), Vec::<Range<usize>>::new());
    assert_eq!(parts_between(4, &[]), vec![0..4]);
    let found = |page: usize, name: Option<&str>| PageFinding {
        page,
        verdict: Verdict::Text,
        ink_ppm: 0,
        separator: Some(Separator { name: name.map(str::to_string) }),
        thumb: None,
        error: None,
    };
    let parts = parts_between(10, &[0, 4]);
    assert_eq!(part_names(&parts, &[found(0, Some("A")), found(4, None)]), vec![Some("A".to_string()), None]);
}

#[test]
fn split_parts_writes_the_ranges_and_refuses_bad_ones() {
    let (s, id, _) = source(pages_pdf(&[page(""), page(""), page(""), page("")]));
    let parts = s.split_parts(id, &parts_between(4, &[1])).unwrap();
    assert_eq!(parts.iter().map(|(a, b, _)| (*a, *b)).collect::<Vec<_>>(), vec![(1, 1), (3, 4)]);
    assert!(s.split_parts(id, &[]).is_err());
    assert!(s.split_parts(id, std::slice::from_ref(&(2..9))).is_err());
}

#[test]
fn judging_pixels_refuses_buffers_of_the_wrong_size() {
    assert_eq!(judge_pixels(&[255; 10], 2, 2, 0, 1, 0).0, Verdict::Unreadable);
    assert_eq!(judge_pixels(&[], 0, 0, 0, 1, 0).0, Verdict::Unreadable);
    // A tiny all-white drawing with a huge margin is still looked at and blank.
    assert_eq!(judge_pixels(&[255; 3 * 9], 3, 3, 1000, 1, 0).0, Verdict::Blank);
}

#[test]
fn separator_sheets_refuse_too_many_sheets_or_too_small_pages() {
    assert!(separator_sheets(&[], None).is_err());
    assert!(separator_sheets(&vec![None; MAX_SHEETS + 1], None).is_err());
    assert!(separator_sheets(&[None], Some((100.0, 100.0))).is_err());
    assert!(separator_sheets(&[None], Some((f64::NAN, 800.0))).is_err());
    assert!(separator_sheets(&[None], Some((420.0, 595.0))).is_ok());
}
