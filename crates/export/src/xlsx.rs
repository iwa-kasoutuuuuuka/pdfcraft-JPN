//! An Excel workbook (.xlsx, SpreadsheetML) of tables: one worksheet per table, no layout.
//!
//! Made for Scan & OCR ▸ Export tables, where the cells come from a page that may be hostile, so the
//! workbook is plain data:
//! - Every cell is an inline string by default, formatted as text (number format `@`), so the
//!   leading zeros of a telephone number or a postcode stay, and a value that Excel would read as
//!   a date or a fraction stays what the page said.
//! - [`XlsxOptions::numbers`] writes a cell as a number only when it is plainly one (`1,200`,
//!   `-3.5`, `0.25`; full-width digits too); `007`, `03-1234-5678`, `1/2` and anything longer than
//!   Excel's 15 significant digits stay text.
//! - No cell is ever a formula: nothing is written into `<f>`, and a value that starts with `=` is a
//!   string, which Excel shows and never runs.
//! - Characters XML 1.0 cannot hold are dropped, and text that looks like Excel's own `_xHHHH_`
//!   escape is escaped itself, so it reads back as written.
//! - Sheet names lose the characters Excel forbids (`\ / ? * [ ] :`), are cut to 31 characters and
//!   made unique (Excel compares them ignoring case).

use super::Zip;

/// One worksheet: a name (made valid and unique when written) and its rows of cells.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Sheet {
    pub name: String,
    pub rows: Vec<Vec<String>>,
}

/// How the cells are written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XlsxOptions {
    /// Write a cell that is plainly a number as a number (off by default: every cell is text).
    pub numbers: bool,
}

/// The most sheets a workbook gets; the sheets past it are left out ([`xlsx`] returns the names of
/// those it wrote).
pub const MAX_SHEETS: usize = 4096;
/// Excel's limits: rows and columns of a worksheet, characters of a cell and of a sheet name.
const MAX_ROWS: usize = 1_048_576;
const MAX_COLUMNS: usize = 16_384;
const MAX_CELL_CHARS: usize = 32_767;
const MAX_NAME_UNITS: usize = 31;
/// The most significant digits Excel keeps of a number.
const MAX_DIGITS: usize = 15;

/// Text valid in XML 1.0 element content: control characters other than tab and line feed, and
/// the non-characters U+FFFE and U+FFFF, are dropped; a carriage return before a line feed is
/// dropped too. The markup characters are escaped, and `_xHHHH_` (which Excel decodes as a
/// character in cell text) gets its underscore escaped as `_x005F_` when `cell` is set.
fn xml_text(s: &str, cell: bool) -> String {
    let mut o = String::with_capacity(s.len());
    let chars: Vec<char> = s.chars().collect();
    for (i, &c) in chars.iter().enumerate() {
        match c {
            '&' => o.push_str("&amp;"),
            '<' => o.push_str("&lt;"),
            '>' => o.push_str("&gt;"),
            '"' => o.push_str("&quot;"),
            '\t' | '\n' => o.push(c),
            '_' if cell && excel_escape_at(&chars, i) => o.push_str("_x005F_"),
            c if c.is_control() || matches!(u32::from(c), 0xFFFE | 0xFFFF) => {}
            c => o.push(c),
        }
    }
    o
}

/// [`xml_text`] for a name or an attribute, which Excel does not decode.
fn xml(s: &str) -> String {
    xml_text(s, false)
}

/// Whether `chars[i..]` starts with `_xHHHH_` (four hexadecimal digits).
fn excel_escape_at(chars: &[char], i: usize) -> bool {
    let Some(run) = chars.get(i..i.saturating_add(7)) else { return false };
    matches!(run, ['_', 'x' | 'X', a, b, c, d, '_'] if [a, b, c, d].iter().all(|h| h.is_ascii_hexdigit()))
}

/// `s` cut to `max` characters.
fn cut(s: &str, max: usize) -> &str {
    match s.char_indices().nth(max) {
        Some((at, _)) => s.get(..at).unwrap_or(s),
        None => s,
    }
}

/// The value Excel stores for `s` when it is plainly a number, or `None`.
///
/// A number is an optional minus sign, an integer part (`0`, or digits without a leading zero,
/// optionally grouped by commas in threes) and an optional fraction, with at most 15 significant
/// digits; full-width digits, comma, point and minus count as their ASCII forms. Anything else is
/// text: leading zeros (`007`), signs other than a leading minus, dates, fractions, exponents,
/// currency marks.
pub fn plain_number(s: &str) -> Option<String> {
    let t: String = s
        .trim()
        .chars()
        .map(|c| match c {
            '０'..='９' => char::from_u32(u32::from(c) - u32::from('０') + u32::from('0')).unwrap_or(c),
            '，' => ',',
            '．' => '.',
            '－' | '−' => '-',
            c => c,
        })
        .collect();
    let (negative, body) = match t.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, t.as_str()),
    };
    let (int, frac) = match body.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (body, None),
    };
    if let Some(f) = frac
        && (f.is_empty() || !f.chars().all(|c| c.is_ascii_digit()))
    {
        return None;
    }
    let digits_ok = |g: &str| !g.is_empty() && g.chars().all(|c| c.is_ascii_digit());
    let groups: Vec<&str> = int.split(',').collect();
    let first = groups.first().copied().unwrap_or_default();
    if !digits_ok(first) || (first.len() > 1 && first.starts_with('0')) {
        return None;
    }
    if groups.len() > 1 && (first.len() > 3 || first == "0" || groups.iter().skip(1).any(|g| g.len() != 3 || !digits_ok(g))) {
        return None;
    }
    let int: String = groups.concat();
    let frac = frac.unwrap_or_default();
    let significant = format!("{int}{frac}");
    let significant = significant.trim_start_matches('0');
    if significant.len() > MAX_DIGITS {
        return None;
    }
    let value = if frac.is_empty() { int } else { format!("{int}.{frac}") };
    if !value.parse::<f64>().is_ok_and(f64::is_finite) {
        return None;
    }
    Some(if negative { format!("-{value}") } else { value })
}

/// Excel's name of column `index` (0-based): `A`, …, `Z`, `AA`, ….
fn column_name(index: usize) -> String {
    let mut n = index.saturating_add(1);
    let mut out = Vec::new();
    while n > 0 {
        let r = (n - 1) % 26;
        out.push(char::from(b'A' + r as u8));
        n = (n - 1) / 26;
    }
    out.iter().rev().collect()
}

/// `name` as a valid sheet name that no name in `taken` (lower-cased) already has.
fn sheet_name(name: &str, taken: &mut Vec<String>) -> String {
    let clean: String = name
        .chars()
        .filter(|c| !c.is_control() && !matches!(u32::from(*c), 0xFFFE | 0xFFFF))
        .map(|c| if matches!(c, '\\' | '/' | '?' | '*' | '[' | ']' | ':') { '_' } else { c })
        .collect();
    let clean = clean.trim().trim_matches('\'').trim();
    // "History" is reserved by Excel.
    let base = if clean.is_empty() {
        "Sheet".to_string()
    } else if clean.eq_ignore_ascii_case("history") {
        format!("{clean}_")
    } else {
        clean.to_string()
    };
    // Excel counts UTF-16 units.
    let fit = |s: &str, room: usize| {
        let mut units = 0;
        s.chars()
            .take_while(|c| {
                units += c.len_utf16();
                units <= room
            })
            .collect::<String>()
    };
    let mut candidate = fit(&base, MAX_NAME_UNITS).trim_end_matches('\'').to_string();
    let mut n = 1usize;
    while taken.contains(&candidate.to_lowercase()) {
        n = n.saturating_add(1);
        let suffix = format!(" ({n})");
        candidate = format!("{}{suffix}", fit(&base, MAX_NAME_UNITS.saturating_sub(suffix.len())).trim_end_matches('\''));
    }
    taken.push(candidate.to_lowercase());
    candidate
}

/// The approximate display width of `s` in Excel's character units (a full-width character is two).
fn display_width(s: &str) -> usize {
    s.split('\n').map(|line| line.chars().map(|c| if u32::from(c) >= 0x1100 { 2 } else { 1 }).sum::<usize>()).max().unwrap_or(0)
}

/// The worksheet XML of `rows`.
fn worksheet(rows: &[Vec<String>], options: XlsxOptions) -> String {
    let rows = rows.get(..rows.len().min(MAX_ROWS)).unwrap_or(rows);
    let width = rows.iter().map(Vec::len).max().unwrap_or(0).min(MAX_COLUMNS);
    let mut widths = vec![0usize; width];
    let mut data = String::new();
    for (r, row) in rows.iter().enumerate() {
        let mut cells = String::new();
        for (c, value) in row.iter().take(width).enumerate() {
            let value = cut(value, MAX_CELL_CHARS);
            if value.is_empty() {
                continue;
            }
            if let Some(w) = widths.get_mut(c) {
                *w = (*w).max(display_width(value));
            }
            let at = format!("{}{}", column_name(c), r + 1);
            match options.numbers.then(|| plain_number(value)).flatten() {
                Some(n) => cells.push_str(&format!("<c r=\"{at}\"><v>{n}</v></c>")),
                None => {
                    // Style 1 is text; style 2 is text that wraps, for a cell of several lines.
                    let style = if value.contains('\n') { 2 } else { 1 };
                    cells.push_str(&format!(
                        "<c r=\"{at}\" s=\"{style}\" t=\"inlineStr\"><is><t xml:space=\"preserve\">{}</t></is></c>",
                        xml_text(value, true)
                    ));
                }
            }
        }
        data.push_str(&format!("<row r=\"{}\">{cells}</row>", r + 1));
    }
    let cols = if widths.is_empty() {
        String::new()
    } else {
        let cols: String = widths
            .iter()
            .enumerate()
            .map(|(i, w)| format!("<col min=\"{n}\" max=\"{n}\" width=\"{}\" customWidth=\"1\"/>", (w + 2).clamp(8, 60), n = i + 1))
            .collect();
        format!("<cols>{cols}</cols>")
    };
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<worksheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">{cols}<sheetData>{data}</sheetData></worksheet>"
    )
}

const STYLES: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n\
<styleSheet xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\">\
<fonts count=\"1\"><font><sz val=\"11\"/><name val=\"Calibri\"/><family val=\"2\"/></font></fonts>\
<fills count=\"2\"><fill><patternFill patternType=\"none\"/></fill><fill><patternFill patternType=\"gray125\"/></fill></fills>\
<borders count=\"1\"><border><left/><right/><top/><bottom/><diagonal/></border></borders>\
<cellStyleXfs count=\"1\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\"/></cellStyleXfs>\
<cellXfs count=\"3\"><xf numFmtId=\"0\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\"/>\
<xf numFmtId=\"49\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\"/>\
<xf numFmtId=\"49\" fontId=\"0\" fillId=\"0\" borderId=\"0\" xfId=\"0\" applyNumberFormat=\"1\" applyAlignment=\"1\"><alignment vertical=\"top\" wrapText=\"1\"/></xf></cellXfs>\
<cellStyles count=\"1\"><cellStyle name=\"Normal\" xfId=\"0\" builtinId=\"0\"/></cellStyles></styleSheet>";

/// The workbook (.xlsx) of `sheets`, one worksheet each, in order, at most [`MAX_SHEETS`]. A
/// workbook needs a sheet, so no sheets make one empty sheet. Returns the bytes and the sheet
/// names as written.
pub fn xlsx(sheets: &[Sheet], title: &str, options: XlsxOptions) -> (Vec<u8>, Vec<String>) {
    let empty = [Sheet { name: "Sheet1".into(), rows: Vec::new() }];
    let sheets = if sheets.is_empty() { &empty[..] } else { sheets.get(..sheets.len().min(MAX_SHEETS)).unwrap_or(sheets) };
    let mut taken = Vec::new();
    let names: Vec<String> = sheets.iter().map(|s| sheet_name(&s.name, &mut taken)).collect();
    let mut types = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Types xmlns=\"http://schemas.openxmlformats.org/package/2006/content-types\">\
<Default Extension=\"rels\" ContentType=\"application/vnd.openxmlformats-package.relationships+xml\"/><Default Extension=\"xml\" ContentType=\"application/xml\"/>\
<Override PartName=\"/xl/workbook.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.sheet.main+xml\"/>\
<Override PartName=\"/xl/styles.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.styles+xml\"/>\
<Override PartName=\"/docProps/core.xml\" ContentType=\"application/vnd.openxmlformats-package.core-properties+xml\"/>",
    );
    let mut book_sheets = String::new();
    let mut book_rels = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rIdStyles\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/styles\" Target=\"styles.xml\"/>",
    );
    for (i, name) in names.iter().enumerate() {
        let n = i + 1;
        types.push_str(&format!(
            "<Override PartName=\"/xl/worksheets/sheet{n}.xml\" ContentType=\"application/vnd.openxmlformats-officedocument.spreadsheetml.worksheet+xml\"/>"
        ));
        book_sheets.push_str(&format!("<sheet name=\"{}\" sheetId=\"{n}\" r:id=\"rId{n}\"/>", xml(name)));
        book_rels.push_str(&format!(
            "<Relationship Id=\"rId{n}\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/worksheet\" Target=\"worksheets/sheet{n}.xml\"/>"
        ));
    }
    types.push_str("</Types>");
    book_rels.push_str("</Relationships>");
    let workbook = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<workbook xmlns=\"http://schemas.openxmlformats.org/spreadsheetml/2006/main\" \
xmlns:r=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships\"><sheets>{book_sheets}</sheets></workbook>"
    );
    let rels = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<Relationships xmlns=\"http://schemas.openxmlformats.org/package/2006/relationships\">\
<Relationship Id=\"rId1\" Type=\"http://schemas.openxmlformats.org/officeDocument/2006/relationships/officeDocument\" Target=\"xl/workbook.xml\"/>\
<Relationship Id=\"rId2\" Type=\"http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties\" Target=\"docProps/core.xml\"/></Relationships>";
    let core = format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n<cp:coreProperties xmlns:cp=\"http://schemas.openxmlformats.org/package/2006/metadata/core-properties\" xmlns:dc=\"http://purl.org/dc/elements/1.1/\"><dc:title>{}</dc:title></cp:coreProperties>",
        xml(title)
    );
    let mut z = Zip::default();
    z.add("[Content_Types].xml", types.as_bytes(), true);
    z.add("_rels/.rels", rels.as_bytes(), true);
    z.add("docProps/core.xml", core.as_bytes(), true);
    z.add("xl/workbook.xml", workbook.as_bytes(), true);
    z.add("xl/_rels/workbook.xml.rels", book_rels.as_bytes(), true);
    z.add("xl/styles.xml", STYLES.as_bytes(), true);
    for (i, sheet) in sheets.iter().enumerate() {
        z.add(&format!("xl/worksheets/sheet{}.xml", i + 1), worksheet(&sheet.rows, options).as_bytes(), true);
    }
    (z.finish(), names)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tests::part;

    fn sheet(name: &str, rows: &[&[&str]]) -> Sheet {
        Sheet { name: name.into(), rows: rows.iter().map(|r| r.iter().map(|s| s.to_string()).collect()).collect() }
    }

    #[test]
    fn cells_are_text_by_default_so_leading_zeros_and_formulas_stay_as_written() {
        let (bytes, names) =
            xlsx(&[sheet("p1_t1", &[&["郵便番号", "電話", "式"], &["0123456", "03-1234-5678", "=SUM(A1:A9)"]])], "t", XlsxOptions::default());
        assert_eq!(names, ["p1_t1"]);
        let ws = part(&bytes, "xl/worksheets/sheet1.xml");
        assert!(ws.contains("<c r=\"A2\" s=\"1\" t=\"inlineStr\"><is><t xml:space=\"preserve\">0123456</t></is></c>"), "{ws}");
        assert!(ws.contains("<t xml:space=\"preserve\">=SUM(A1:A9)</t>"), "{ws}");
        assert!(!ws.contains("<f>") && !ws.contains("<v>"), "{ws}");
        assert!(part(&bytes, "xl/workbook.xml").contains("<sheet name=\"p1_t1\" sheetId=\"1\" r:id=\"rId1\"/>"));
        assert!(part(&bytes, "[Content_Types].xml").contains("/xl/worksheets/sheet1.xml"));
        assert!(part(&bytes, "xl/styles.xml").contains("numFmtId=\"49\""));
    }

    #[test]
    fn numbers_are_converted_only_when_asked_and_only_when_plain() {
        let rows: &[&[&str]] = &[&["1,200", "-3.5", "０．２５", "007", "1/2", "1,20", "1234567890123456", "=1+1", "+5"]];
        let (bytes, _) = xlsx(&[sheet("s", rows)], "t", XlsxOptions { numbers: true });
        let ws = part(&bytes, "xl/worksheets/sheet1.xml");
        assert!(ws.contains("<c r=\"A1\"><v>1200</v></c>"), "{ws}");
        assert!(ws.contains("<c r=\"B1\"><v>-3.5</v></c>"), "{ws}");
        assert!(ws.contains("<c r=\"C1\"><v>0.25</v></c>"), "{ws}");
        for text in ["007", "1/2", "1,20", "1234567890123456", "=1+1", "+5"] {
            assert!(ws.contains(&format!("<t xml:space=\"preserve\">{text}</t>")), "{text}: {ws}");
        }
        assert!(!ws.contains("<f>"), "{ws}");
    }

    #[test]
    fn plain_numbers_follow_the_grouping_and_digit_rules() {
        assert_eq!(plain_number(" 12,345,678 ").as_deref(), Some("12345678"));
        assert_eq!(plain_number("0").as_deref(), Some("0"));
        assert_eq!(plain_number("0.5").as_deref(), Some("0.5"));
        assert_eq!(plain_number("－１２").as_deref(), Some("-12"));
        for bad in ["", "-", ".5", "5.", "1e5", "¥100", "12,34", "1234,567", "0,123", "00", "1.2.3", "--1", "NaN", "inf"] {
            assert_eq!(plain_number(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn control_characters_and_excel_escapes_are_neutralised() {
        let (bytes, _) = xlsx(&[sheet("s", &[&["a\u{1}b\u{FFFF}<c>&", "_x0041_ and _xZZ_", "上\r\n下"]])], "t\u{0}", XlsxOptions::default());
        let ws = part(&bytes, "xl/worksheets/sheet1.xml");
        assert!(ws.contains(">ab&lt;c&gt;&amp;</t>"), "{ws}");
        assert!(ws.contains(">_x005F_x0041_ and _xZZ_</t>"), "{ws}");
        // A cell of several lines keeps its line break and wraps.
        assert!(ws.contains("<c r=\"C1\" s=\"2\" t=\"inlineStr\"><is><t xml:space=\"preserve\">上\n下</t>"), "{ws}");
        assert!(part(&bytes, "docProps/core.xml").contains("<dc:title>t</dc:title>"));
    }

    #[test]
    fn sheet_names_lose_forbidden_characters_and_become_unique() {
        let long = "あ".repeat(40);
        let sheets = [
            sheet("a/b:c?d*e[f]g\\h", &[]),
            sheet("表", &[]),
            sheet("表", &[]),
            sheet("TABLE", &[]),
            sheet("table", &[]),
            sheet("'quoted'", &[]),
            sheet("", &[]),
            sheet("History", &[]),
            sheet(&long, &[]),
            sheet(&long, &[]),
        ];
        let (bytes, names) = xlsx(&sheets, "t", XlsxOptions::default());
        assert_eq!(names[..8], ["a_b_c_d_e_f_g_h", "表", "表 (2)", "TABLE", "table (2)", "quoted", "Sheet", "History_"]);
        assert_eq!(names[8], "あ".repeat(31));
        assert_eq!(names[9], format!("{} (2)", "あ".repeat(27)));
        assert!(names.iter().all(|n| n.encode_utf16().count() <= 31));
        assert!(part(&bytes, "xl/workbook.xml").contains("sheetId=\"10\""));
    }

    #[test]
    fn no_sheets_still_make_a_workbook_and_columns_get_names_past_z() {
        let (bytes, names) = xlsx(&[], "t", XlsxOptions::default());
        assert_eq!(names, ["Sheet1"]);
        assert!(part(&bytes, "xl/worksheets/sheet1.xml").contains("<sheetData></sheetData>"));
        assert_eq!([column_name(0), column_name(25), column_name(26), column_name(701), column_name(702)], ["A", "Z", "AA", "ZZ", "AAA"]);
    }
}
