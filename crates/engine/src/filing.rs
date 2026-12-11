//! Naming invoices and receipts, and their index (帳票のファイル名づけと索引簿).
//!
//! [`extract_lines`] reads the transaction date, the total and the counterparty from the text of
//! an invoice or a receipt; [`extract_folder`] does it for every PDF of a folder. A field that
//! cannot be read with confidence is left empty, with a note saying why ([`NOTES`]): it is never
//! guessed.
//!
//! - **Date.** Any date [`crate::era_dates::find_dates`] reads with a year, month and day: era
//!   dates (`令和6年5月1日`, `R6.5.1`) and Western ones (`2024年5月1日`, `2024/5/1`). A date on a
//!   line labelled as the issue or transaction date (`発行日`, `請求日`, `領収日`, `日付`, …) wins;
//!   dates on a due-date line (`お支払期限`, `振込期限`, …) are never taken. Without a label, the
//!   date is taken only when the text holds one date and no other.
//! - **Total.** The amount right after a total label: `ご請求金額` and its kin, then `合計金額` and
//!   `総合計`, then `合計`, and on receipts `金 11,000 円也` or `¥11,000-` alone on a line. A label on
//!   a line about tax, a tax-rate breakdown (`10%対象`), a subtotal or an earlier balance (`前回`,
//!   `繰越`) is passed over, as are amounts before tax (`税抜`). When the best label gives two
//!   different amounts, the total is left empty.
//! - **Counterparty.** The user's registered company names come first, compared without spaces,
//!   widths or the `(株)`/`㈱` abbreviations. Without one, a name with a legal form (`株式会社`,
//!   `合同会社`, `一般社団法人`, …) is the helper, marked as such for review. The addressee (a name
//!   followed by `御中` or `様`) and the user's own company names are never the counterparty.
//!
//! [`apply`] copies files under the names a template builds from those fields, never touching
//! the originals and never replacing a file: a name in use gets `_2`, `_3`, …. Names are made safe
//! for Windows (its forbidden characters become their full-width forms, reserved device names and
//! trailing dots are avoided) and kept short enough for the usual path limits. It writes an index
//! (CSV, UTF-8 with a byte order mark for Excel) of the copies, with formula-like cells defused.
//!
//! This is a filing aid. It says nothing about whether the copies meet any legal record-keeping
//! requirement; that is for the user to check.

use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use chrono::{Datelike, NaiveDate};

use crate::era_dates::find_dates;

/// The pages of a file read for its fields: the fields of an invoice are on its first pages.
pub const MAX_PAGES: usize = 5;
/// The most lines read from one file.
pub const MAX_LINES: usize = 3000;
/// The most characters of one line looked at.
pub const MAX_LINE_CHARS: usize = 2000;
/// The most registered (or own) company names taken.
pub const MAX_NAMES: usize = 5000;
/// The longest registered name, in characters.
pub const MAX_NAME_CHARS: usize = 100;
/// The most files one run reads or copies.
pub const MAX_FILES: usize = crate::ocr_folder::MAX_FILES;
/// The largest file read or copied, in bytes.
pub const MAX_FILE_BYTES: u64 = crate::ocr_folder::MAX_FILE_BYTES;
/// The largest amount taken (larger numbers are not totals).
pub const MAX_AMOUNT: u64 = 999_999_999_999;
/// The longest file name stem written, in characters and in UTF-8 bytes (so that `_999.pdf` still
/// fits the 255-byte limit of Linux file systems and the 255-unit limit of NTFS).
pub const MAX_STEM_CHARS: usize = 80;
pub const MAX_STEM_BYTES: usize = 200;
/// The longest full path written, in UTF-16 units: Windows' classic `MAX_PATH` less the final NUL.
pub const MAX_PATH_UNITS: usize = 259;
/// The file name template used when none is chosen.
pub const DEFAULT_TEMPLATE: &str = "{date}_{counterparty}_{amount}";
/// The index's file name when none is chosen.
pub const DEFAULT_INDEX_NAME: &str = "索引簿.csv";

/// Why a field was left empty, or how it was read (English, translated by the interface).
pub const NOTE_NO_DATE: &str = "No date was found";
pub const NOTE_DATES_DIFFER: &str = "Several dates, and none is marked as the issue date";
pub const NOTE_NO_AMOUNT: &str = "No total was found";
pub const NOTE_AMOUNTS_DIFFER: &str = "Different totals are written";
pub const NOTE_NO_COUNTERPARTY: &str = "No counterparty was found";
pub const NOTE_COUNTERPARTIES_DIFFER: &str = "Several names could be the counterparty";
pub const NOTE_PATTERN: &str = "Counterparty read from a company-name pattern: check it";
/// Why a file gave no fields at all.
pub const NOTE_NO_TEXT: &str = "No text: make the file searchable with OCR a folder first";
pub const NOTE_NO_COPYING: &str = "The document's security doesn't allow copying its text";
/// Every note, for an interface to translate.
pub const NOTES: [&str; 9] = [
    NOTE_NO_DATE,
    NOTE_DATES_DIFFER,
    NOTE_NO_AMOUNT,
    NOTE_AMOUNTS_DIFFER,
    NOTE_NO_COUNTERPARTY,
    NOTE_COUNTERPARTIES_DIFFER,
    NOTE_PATTERN,
    NOTE_NO_TEXT,
    NOTE_NO_COPYING,
];

/// Why a row is not copied (English, translated by the interface).
pub const SKIP_NO_DATE: &str = "The date is empty";
pub const SKIP_NO_COUNTERPARTY: &str = "The counterparty is empty";
pub const SKIP_NO_AMOUNT: &str = "The amount is empty";
pub const SKIP_STOPPED: &str = "Stopped before this file";
pub const SKIP_REASONS: [&str; 4] = [SKIP_NO_DATE, SKIP_NO_COUNTERPARTY, SKIP_NO_AMOUNT, SKIP_STOPPED];

/// What to look for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExtractOptions {
    /// The counterparties the user registered, as they want them written.
    pub companies: Vec<String>,
    /// The user's own company names: never the counterparty.
    pub own_names: Vec<String>,
}

impl ExtractOptions {
    /// Options from two lists of names, one per line: blank lines dropped, each name trimmed, at
    /// most [`MAX_NAMES`] of each, and names longer than [`MAX_NAME_CHARS`] left out.
    pub fn from_lists(companies: &str, own_names: &str) -> Self {
        ExtractOptions { companies: name_list(companies), own_names: name_list(own_names) }
    }
}

/// The names of a list, one per line.
pub fn name_list(text: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for line in text.lines() {
        let name = line.trim();
        if name.is_empty() || name.chars().count() > MAX_NAME_CHARS || out.iter().any(|n| n == name) {
            continue;
        }
        if out.len() >= MAX_NAMES {
            break;
        }
        out.push(name.to_string());
    }
    out
}

/// How the counterparty was found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CounterpartyFrom {
    /// One of the user's registered names.
    Registered,
    /// A name with a legal form (`株式会社…`): a helper, to be checked.
    Pattern,
}

impl CounterpartyFrom {
    /// The stable name used by the automation tools.
    pub fn id(self) -> &'static str {
        match self {
            CounterpartyFrom::Registered => "registered",
            CounterpartyFrom::Pattern => "pattern",
        }
    }
}

/// The fields read from one document.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Fields {
    pub date: Option<NaiveDate>,
    /// The date as written.
    pub date_text: String,
    pub amount: Option<u64>,
    /// The line the amount was read from.
    pub amount_text: String,
    pub counterparty: Option<String>,
    pub counterparty_from: Option<CounterpartyFrom>,
    /// Why fields are empty, or need checking ([`NOTES`]).
    pub notes: Vec<&'static str>,
}

// ---------------------------------------------------------------------------------------------
// Reading text
// ---------------------------------------------------------------------------------------------

/// A character as the fields are read: full-width ASCII as ASCII, the ideographic space as a space,
/// the full-width yen sign as `¥`. One character in, one out.
fn fold(c: char) -> char {
    match c {
        '\u{FF01}'..='\u{FF5E}' => char::from_u32(u32::from(c) - 0xFEE0).unwrap_or(c),
        '\u{3000}' => ' ',
        '\u{FFE5}' => '¥',
        _ => c,
    }
}

/// The line as read: folded, with the company abbreviations written out, and cut at
/// [`MAX_LINE_CHARS`].
fn prepare(line: &str) -> String {
    let folded: String = line.chars().take(MAX_LINE_CHARS).map(fold).collect();
    expand_abbreviations(&folded)
}

fn expand_abbreviations(s: &str) -> String {
    s.replace("(株)", "株式会社")
        .replace('㈱', "株式会社")
        .replace("(有)", "有限会社")
        .replace('㈲', "有限会社")
        .replace("(同)", "合同会社")
        .replace("(合)", "合資会社")
        .replace("(名)", "合名会社")
        .replace("(社)", "社団法人")
        .replace("(財)", "財団法人")
}

/// A line without its spaces, and for each character kept its position in the line.
struct Compact {
    chars: Vec<char>,
    at: Vec<usize>,
}

fn compact(t: &[char]) -> Compact {
    let mut chars = Vec::new();
    let mut at = Vec::new();
    for (i, c) in t.iter().enumerate() {
        if !c.is_whitespace() {
            chars.push(*c);
            at.push(i);
        }
    }
    Compact { chars, at }
}

/// Where `needle` first occurs in `hay` at or after `from`.
fn find_chars(hay: &[char], needle: &[char], from: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > hay.len() {
        return None;
    }
    (from..=hay.len() - needle.len()).find(|&i| hay.get(i..i + needle.len()) == Some(needle))
}

fn contains(hay: &[char], needle: &str) -> bool {
    (0..hay.len()).any(|i| starts_with_at(hay, i, needle))
}

/// Whether `word` is written in `t` at `at`.
fn starts_with_at(t: &[char], at: usize, word: &str) -> bool {
    let mut k = at;
    for c in word.chars() {
        if t.get(k) != Some(&c) {
            return false;
        }
        k += 1;
    }
    k > at
}

// ---------------------------------------------------------------------------------------------
// Date
// ---------------------------------------------------------------------------------------------

/// Labels of the date a document is filed by.
const DATE_LABELS: [&str; 16] = [
    "発行日",
    "発行年月日",
    "請求日",
    "請求年月日",
    "領収日",
    "取引日",
    "取引年月日",
    "作成日",
    "日付",
    "ご利用日",
    "利用日",
    "購入日",
    "お買上日",
    "お買い上げ日",
    "売上日",
    "発行",
];

/// Labels of dates that are not the transaction's: due dates and periods.
const OTHER_DATE_LABELS: [&str; 14] =
    ["期限", "期日", "有効", "納期", "締日", "締め日", "締切", "予定", "振込日", "支払日", "お支払日", "対象期間", "期間", "生年月日"];

/// The full dates of a line, as `(char range, date, text)`.
fn line_dates(line: &str) -> Vec<(Range<usize>, NaiveDate, String)> {
    let mut out = Vec::new();
    for f in find_dates(line) {
        let Ok(v) = f.value else { continue };
        let (Some(m), Some(d)) = (v.month, v.day) else { continue };
        let Some(date) = i32::try_from(v.year).ok().and_then(|y| NaiveDate::from_ymd_opt(y, m, d)) else { continue };
        let Some(text) = line.get(f.range.clone()) else { continue };
        let start = line.get(..f.range.start).map_or(0, |s| s.chars().count());
        let end = start + text.chars().count();
        out.push((start..end, date, text.to_string()));
    }
    out
}

/// A label alone on its line (perhaps with a colon): its value is on the next line.
fn label_only(c: &[char], labels: &[&str]) -> bool {
    let s: String = c.iter().filter(|c| !matches!(c, ':' | '：')).collect();
    labels.contains(&s.as_str())
}

/// What the text in front of a date says it is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DateLabel {
    /// The date to file by, with the label's rank in [`DATE_LABELS`].
    Filing(usize),
    /// A due date or a period: never taken.
    Other,
}

fn date_label(c: &[char]) -> Option<DateLabel> {
    if OTHER_DATE_LABELS.iter().any(|l| contains(c, l)) {
        return Some(DateLabel::Other);
    }
    DATE_LABELS.iter().position(|l| contains(c, l)).map(DateLabel::Filing)
}

fn read_date(lines: &[Vec<char>], fields: &mut Fields) {
    // (label rank, date, text); unlabelled dates have no rank.
    let mut labelled: Vec<(usize, NaiveDate, String)> = Vec::new();
    let mut plain: Vec<(NaiveDate, String)> = Vec::new();
    // A label alone on its line names the first date of the next line.
    let mut carried: Option<DateLabel> = None;
    for line in lines {
        let text: String = line.iter().collect();
        let dates = line_dates(&text);
        if dates.is_empty() {
            let c = compact(line).chars;
            carried = if label_only(&c, &DATE_LABELS) || (c.len() <= 12 && date_label(&c) == Some(DateLabel::Other)) { date_label(&c) } else { None };
            continue;
        }
        let from_above = carried.take();
        // Each date is labelled by the text between it and the date before it on the line, so
        // `発行日 2024/5/1 お支払期限 2024/5/31` gives one of each.
        let mut prev_end = 0;
        for (k, (range, date, written)) in dates.into_iter().enumerate() {
            let segment = compact(line.get(prev_end..range.start).unwrap_or_default()).chars;
            prev_end = range.end;
            let label = date_label(&segment).or(if k == 0 { from_above } else { None });
            match label {
                Some(DateLabel::Filing(r)) => labelled.push((r, date, written)),
                Some(DateLabel::Other) => {}
                None => plain.push((date, written)),
            }
        }
    }
    let best = labelled.iter().map(|(r, _, _)| *r).min();
    let chosen: Vec<(NaiveDate, String)> = match best {
        Some(best) => labelled.into_iter().filter(|(r, _, _)| *r == best).map(|(_, d, t)| (d, t)).collect(),
        None => plain,
    };
    let Some((first, text)) = chosen.first().cloned() else {
        fields.notes.push(NOTE_NO_DATE);
        return;
    };
    if chosen.iter().any(|(d, _)| *d != first) {
        fields.notes.push(NOTE_DATES_DIFFER);
        return;
    }
    fields.date = Some(first);
    fields.date_text = text;
}

// ---------------------------------------------------------------------------------------------
// Total
// ---------------------------------------------------------------------------------------------

/// Total labels, the most telling first (level 0), then 1, then 2.
const TOTAL_LABELS: [(&str, u8); 22] = [
    ("今回ご請求金額", 0),
    ("今回ご請求額", 0),
    ("ご請求金額", 0),
    ("御請求金額", 0),
    ("ご請求額", 0),
    ("御請求額", 0),
    ("請求金額", 0),
    ("請求額", 0),
    ("領収金額", 0),
    ("お支払い金額", 0),
    ("お支払金額", 0),
    ("支払金額", 0),
    ("お買上金額", 0),
    ("お買上げ金額", 0),
    ("税込合計", 0),
    ("合計金額", 1),
    ("総合計", 1),
    ("総額", 1),
    ("合計額", 1),
    ("お会計", 1),
    ("合計", 2),
    ("計", 3),
];

/// Lines whose total is not the document's: before tax, tax, earlier balances, breakdowns.
const NOT_THE_TOTAL: [&str; 11] = ["税抜", "税別", "前回", "繰越", "入金", "残高", "対象", "小", "値引", "割引", "内訳"];

/// Characters that, right after a number, say it counts something other than money.
const UNITS: &str = "%点個件枚年月日時分秒名本台式回冊箱組号番人泊階歳才kKgGmM㎏㎡";

/// A money amount found in a line: its value, whether it is marked as money (`¥`, `円`, digit
/// grouping), and where it ends.
struct Money {
    value: u64,
    strong: bool,
    end: usize,
}

/// The amount starting at `i`, if a number starts there that may be money.
fn money_at(t: &[char], i: usize) -> Option<Money> {
    let mut j = i;
    let yen_before = matches!(t.get(j), Some('¥' | '\\'));
    if yen_before {
        j += 1;
        while t.get(j) == Some(&' ') {
            j += 1;
        }
    } else {
        // A number glued to a word or another number is not an amount (T1234…, No.12, 03-…).
        let prev = i.checked_sub(1).and_then(|p| t.get(p)).copied();
        if prev.is_some_and(|p| p.is_ascii_alphanumeric() || matches!(p, '.' | ',' | '-' | '/' | ':' | '#' | '_')) {
            return None;
        }
    }
    if !t.get(j).is_some_and(char::is_ascii_digit) {
        return None;
    }
    let start = j;
    let mut digits = String::new();
    let mut groups: Vec<usize> = vec![0];
    while let Some(&c) = t.get(j) {
        if c.is_ascii_digit() {
            digits.push(c);
            if let Some(g) = groups.last_mut() {
                *g += 1;
            }
            j += 1;
        } else if c == ',' && t.get(j + 1).is_some_and(char::is_ascii_digit) {
            groups.push(0);
            j += 1;
        } else {
            break;
        }
    }
    let grouped = groups.len() > 1;
    if grouped && (groups.first().is_none_or(|g| *g == 0 || *g > 3) || groups.iter().skip(1).any(|g| *g != 3)) {
        return None;
    }
    if digits.len() > 13 || (j == start) {
        return None;
    }
    // Decimals: `.00` is kept as the same amount; other decimals are not yen totals.
    if t.get(j) == Some(&'.') && t.get(j + 1).is_some_and(char::is_ascii_digit) {
        let mut k = j + 1;
        let mut zeros = true;
        while let Some(c) = t.get(k).filter(|c| c.is_ascii_digit()) {
            zeros &= *c == '0';
            k += 1;
        }
        if !zeros {
            return None;
        }
        j = k;
    }
    let mut after = j;
    while t.get(after) == Some(&' ') {
        after += 1;
    }
    let next = t.get(after).copied();
    let yen_after = next == Some('円');
    // Glued to a letter right after (`11O,000` misread): not a number that can be trusted.
    if t.get(j).is_some_and(|c| c.is_ascii_alphabetic())
        || next.is_some_and(|c| UNITS.contains(c))
        || (matches!(next, Some('/' | ':' | '.' | '-' | '~' | '〜')) && t.get(after + 1).is_some_and(char::is_ascii_digit))
    {
        return None;
    }
    let value: u64 = digits.parse().ok()?;
    if value > MAX_AMOUNT {
        return None;
    }
    Some(Money { value, strong: yen_before || yen_after || grouped, end: j })
}

/// The first amount in `t` from `from`, outside `skip` (dates): the first one marked as money,
/// else the first number.
fn first_money(t: &[char], from: usize, skip: &[Range<usize>]) -> Option<u64> {
    let mut weak = None;
    let mut i = from;
    while i < t.len() {
        if skip.iter().any(|r| r.contains(&i)) {
            i += 1;
            continue;
        }
        match money_at(t, i) {
            Some(m) if m.strong => return Some(m.value),
            Some(m) => {
                weak = weak.or(Some(m.value));
                i = m.end.max(i + 1);
            }
            None => {
                // Skip the rest of a number that cannot be money.
                if t.get(i).is_some_and(char::is_ascii_digit) {
                    while t.get(i).is_some_and(|c| c.is_ascii_digit() || *c == ',') {
                        i += 1;
                    }
                } else {
                    i += 1;
                }
            }
        }
    }
    weak
}

/// The amount on a receipt's amount line, with its level: `金 11,000 円也` (0), or `¥11,000-` alone
/// on its line (3; a price in a table has no trailing mark and is not taken).
fn receipt_amount(t: &[char], cp: &Compact) -> Option<(u8, u64)> {
    let c = &cp.chars;
    let first = c.first().copied();
    let second = c.get(1).copied();
    let kin = first == Some('金') && second.is_some_and(|s| s.is_ascii_digit() || matches!(s, '¥' | '\\'));
    if kin || (c.contains(&'也') && c.iter().any(char::is_ascii_digit)) {
        let from = if kin { cp.at.first().map_or(0, |p| p + 1) } else { 0 };
        return first_money(t, from, &[]).map(|v| (0, v));
    }
    let alone = matches!(first, Some('¥' | '\\'))
        && matches!(c.last(), Some('-' | '也' | '※' | 'ー' | '—' | '*'))
        && c.iter().skip(1).all(|ch| ch.is_ascii_digit() || matches!(ch, ',' | '-' | '.' | '円' | '也' | '※' | '*' | 'ー' | '—'));
    if alone {
        return first_money(t, 0, &[]).map(|v| (3, v));
    }
    None
}

/// What a line says about the total: a label and where the amount may start, or a refusal.
enum TotalLine {
    /// The level, where the text after the label starts, and whether the label stands alone
    /// at the start of the line (its amount may be on the next line).
    Label(u8, usize, bool),
    /// A total label on a line that is not about the document's total.
    Refused,
}

fn total_line(cp: &Compact) -> Option<TotalLine> {
    for (label, level) in TOTAL_LABELS {
        let l: Vec<char> = label.chars().collect();
        let Some(p) = find_chars(&cp.chars, &l, 0) else { continue };
        let rest: Vec<char> = cp.chars.iter().skip(p + l.len()).copied().collect();
        // 計 only as the whole label at the start (`計 1,100`), not inside other words.
        if level == 3 && (p != 0 || rest.first().is_some_and(|c| !c.is_ascii_digit() && !matches!(c, '¥' | '\\' | ':'))) {
            continue;
        }
        let before = cp.chars.get(..p).unwrap_or_default();
        // The words after the label up to its amount: `(税込)`, `(税抜)`, `10%対象`.
        let words: Vec<char> = rest.iter().take_while(|c| !c.is_ascii_digit() && !matches!(c, '¥' | '\\')).copied().collect();
        let refused = |part: &[char]| NOT_THE_TOTAL.iter().any(|w| contains(part, w));
        if (before.contains(&'税') && !contains(before, "税込")) || refused(before) || refused(&words) {
            return Some(TotalLine::Refused);
        }
        let end = cp.at.get(p + l.len() - 1).map_or(0, |e| e + 1);
        let alone = p == 0 && !rest.iter().any(char::is_ascii_digit) && rest.len() <= 8;
        return Some(TotalLine::Label(level, end, alone));
    }
    None
}

fn read_amount(lines: &[Vec<char>], fields: &mut Fields) {
    // (level, amount, line)
    let mut found: Vec<(u8, u64, String)> = Vec::new();
    let mut carried: Option<u8> = None;
    for line in lines {
        let text: String = line.iter().collect();
        let cp = compact(line);
        let dates: Vec<Range<usize>> = line_dates(&text).into_iter().map(|(r, _, _)| r).collect();
        // A label alone on its line: its amount is the next line's.
        if let Some(level) = carried.take()
            && total_line(&cp).is_none()
            && let Some(v) = first_money(line, 0, &dates)
        {
            found.push((level, v, text.clone()));
            continue;
        }
        match total_line(&cp) {
            Some(TotalLine::Label(level, end, alone)) => match first_money(line, end, &dates) {
                Some(v) => found.push((level, v, text.clone())),
                None if alone => carried = Some(level),
                None => {}
            },
            Some(TotalLine::Refused) => {}
            None => {
                if let Some((level, v)) = receipt_amount(line, &cp) {
                    found.push((level, v, text.clone()));
                }
            }
        }
    }
    let Some(best) = found.iter().map(|(l, _, _)| *l).min() else {
        fields.notes.push(NOTE_NO_AMOUNT);
        return;
    };
    let chosen: Vec<&(u8, u64, String)> = found.iter().filter(|(l, _, _)| *l == best).collect();
    let Some(first) = chosen.first() else {
        fields.notes.push(NOTE_NO_AMOUNT);
        return;
    };
    if chosen.iter().any(|(_, v, _)| *v != first.1) {
        fields.notes.push(NOTE_AMOUNTS_DIFFER);
        return;
    }
    fields.amount = Some(first.1);
    fields.amount_text = first.2.trim().to_string();
}

// ---------------------------------------------------------------------------------------------
// Counterparty
// ---------------------------------------------------------------------------------------------

/// The key two names are compared by: folded, abbreviations written out, no spaces, ASCII in
/// lower case.
pub fn name_key(name: &str) -> String {
    let folded: String = name.chars().map(fold).collect();
    expand_abbreviations(&folded).chars().filter(|c| !c.is_whitespace()).map(|c| c.to_ascii_lowercase()).collect()
}

/// Legal forms, the longest first so `医療法人社団` is not read as `医療法人`.
const LEGAL_FORMS: [&str; 25] = [
    "特定非営利活動法人",
    "社会保険労務士法人",
    "一般社団法人",
    "一般財団法人",
    "公益社団法人",
    "公益財団法人",
    "社会福祉法人",
    "医療法人社団",
    "医療法人財団",
    "司法書士法人",
    "行政書士法人",
    "土地家屋調査士法人",
    "株式会社",
    "有限会社",
    "合同会社",
    "合資会社",
    "合名会社",
    "医療法人",
    "学校法人",
    "宗教法人",
    "税理士法人",
    "弁護士法人",
    "監査法人",
    "NPO法人",
    "相互会社",
];

/// What follows the addressee's name.
const ADDRESSEE_MARKS: [&str; 5] = ["御中", "様", "殿", "宛", "さま"];

/// Words that end a name read next to a legal form.
const NAME_STOPS: [&str; 9] = ["御中", "様", "殿", "宛", "代表", "担当", "登録番号", "請求書", "領収書"];

/// Labels in front of the issuer's details (registration number, address, telephone).
fn issuer_cue(c: &[char]) -> bool {
    let registration = c.windows(14).any(|w| w.first() == Some(&'T') && w.iter().skip(1).all(char::is_ascii_digit));
    registration || ["登録番号", "〒", "TEL", "Tel", "tel", "電話", "FAX", "住所", "発行元", "請求元", "発行者"].iter().any(|w| contains(c, w))
}

fn is_name_char(c: char) -> bool {
    c.is_ascii_alphanumeric()
        || matches!(c, '&' | '・' | 'ー' | '々' | '〆' | 'ヶ' | 'ケ')
        || ('\u{3041}'..='\u{3096}').contains(&c)
        || ('\u{30A1}'..='\u{30FA}').contains(&c)
        || ('\u{FF66}'..='\u{FF9F}').contains(&c)
        || ('\u{4E00}'..='\u{9FFF}').contains(&c)
        || ('\u{3400}'..='\u{4DBF}').contains(&c)
        || ('\u{F900}'..='\u{FAFF}').contains(&c)
        || ('\u{20000}'..='\u{2FA1F}').contains(&c)
}

/// Whether an addressee mark follows position `at` (spaces skipped).
fn addressed(t: &[char], mut at: usize) -> bool {
    while t.get(at).is_some_and(|c| c.is_whitespace()) {
        at += 1;
    }
    ADDRESSEE_MARKS.iter().any(|m| starts_with_at(t, at, m))
}

/// The most company names with a legal form looked at in one document, and in one line.
const MAX_CANDIDATES: usize = 200;
const MAX_NAMES_PER_LINE: usize = 20;

/// The most characters of a name read on either side of its legal form.
const MAX_NAME_CORE: usize = 40;

/// The names with a legal form in a line, as `(name, addressed)`.
fn legal_names(t: &[char]) -> Vec<(String, bool)> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut last_end = 0;
    while i < t.len() && out.len() < MAX_NAMES_PER_LINE {
        let Some(form) = LEGAL_FORMS.iter().find(|f| starts_with_at(t, i, f)) else {
            i += 1;
            continue;
        };
        let flen = form.chars().count();
        // The name before the form (`サンプル商事株式会社`), not reaching into the name before it.
        let mut s = i;
        while s > last_end && i - s < MAX_NAME_CORE && t.get(s - 1).copied().is_some_and(is_name_char) {
            s -= 1;
        }
        let before: String = t.get(s..i).map(|b| b.iter().collect()).unwrap_or_default();
        let before = strip_leading_labels(&before);
        // The name after it (`株式会社サンプル`), up to a stop word or another form.
        let mut e = i + flen;
        while e - (i + flen) < MAX_NAME_CORE
            && t.get(e).copied().is_some_and(is_name_char)
            && !NAME_STOPS.iter().any(|w| starts_with_at(t, e, w))
            && !LEGAL_FORMS.iter().any(|f| starts_with_at(t, e, f))
        {
            e += 1;
        }
        let after: String = t.get(i + flen..e).map(|a| a.iter().collect()).unwrap_or_default();
        let (name, end) = if !before.is_empty() {
            (format!("{before}{form}"), i + flen)
        } else if !after.is_empty() {
            (format!("{form}{after}"), e)
        } else {
            i += flen;
            continue;
        };
        let core = name.chars().count().saturating_sub(flen);
        if (1..=MAX_NAME_CORE).contains(&core) {
            out.push((name, addressed(t, end)));
        }
        i = end.max(i + flen);
        last_end = i;
    }
    out
}

/// Labels a name may be glued to on the left (`請求元株式会社…` is rare, `発行元サンプル株式会社` is not).
fn strip_leading_labels(s: &str) -> String {
    let mut s = s;
    for label in ["請求元", "発行元", "販売元", "発行者", "請求者", "取引先", "会社名", "社名", "差出人", "宛先", "宛名"]
    {
        if let Some(rest) = s.strip_prefix(label) {
            s = rest;
        }
    }
    s.to_string()
}

fn is_own(key: &str, own: &[String]) -> bool {
    !key.is_empty() && own.iter().any(|o| !o.is_empty() && (key == o || key.contains(o.as_str()) || o.contains(key)))
}

fn read_counterparty(lines: &[Vec<char>], options: &ExtractOptions, fields: &mut Fields) {
    let own: Vec<String> = options.own_names.iter().map(|n| name_key(n)).filter(|k| k.chars().count() >= 2).collect();
    // Registered names: compared on the keys of whole lines.
    let keys: Vec<Vec<char>> = lines.iter().map(|l| name_key(&l.iter().collect::<String>()).chars().collect()).collect();
    let mut matched: Vec<(String, String)> = Vec::new();
    for company in &options.companies {
        let key = name_key(company);
        if key.chars().count() < 2 || is_own(&key, &own) || matched.iter().any(|(_, k)| *k == key) {
            continue;
        }
        let kc: Vec<char> = key.chars().collect();
        // Every occurrence; one that is not the addressee is enough.
        let mut seen = false;
        for line in &keys {
            let mut from = 0;
            while let Some(p) = find_chars(line, &kc, from) {
                if !addressed(line, p + kc.len()) {
                    seen = true;
                }
                from = p + 1;
            }
        }
        if seen {
            matched.push((company.clone(), key));
        }
    }
    // A registered name inside another one found (`ABC` in `ABC商事`) is that one.
    let longer = |k: &str| matched.iter().any(|(_, other)| other != k && other.contains(k));
    let registered: Vec<String> = matched.iter().filter(|(_, k)| !longer(k)).map(|(n, _)| n.clone()).collect();
    match registered.as_slice() {
        [one] => {
            fields.counterparty = Some(one.clone());
            fields.counterparty_from = Some(CounterpartyFrom::Registered);
            return;
        }
        [] => {}
        _ => {
            fields.notes.push(NOTE_COUNTERPARTIES_DIFFER);
            return;
        }
    }
    // Names with a legal form, with whether the issuer's details are near.
    let mut candidates: Vec<(String, String, bool)> = Vec::new();
    let cues: Vec<bool> = lines.iter().map(|l| issuer_cue(&compact(l).chars)).collect();
    for (i, line) in lines.iter().enumerate() {
        if candidates.len() >= MAX_CANDIDATES {
            break;
        }
        for (name, to_them) in legal_names(line) {
            let key = name_key(&name);
            if to_them || is_own(&key, &own) {
                continue;
            }
            let near = (i.saturating_sub(1)..=i + 3).any(|k| cues.get(k).copied().unwrap_or(false));
            match candidates.iter_mut().find(|(_, k, _)| *k == key) {
                Some(c) => c.2 |= near,
                None => candidates.push((name, key, near)),
            }
        }
    }
    let chosen: Option<&(String, String, bool)> = match candidates.as_slice() {
        [] => {
            fields.notes.push(NOTE_NO_COUNTERPARTY);
            return;
        }
        [one] => Some(one),
        many => {
            let near: Vec<&(String, String, bool)> = many.iter().filter(|c| c.2).collect();
            if near.len() == 1 { near.first().copied() } else { None }
        }
    };
    match chosen {
        Some((name, _, _)) => {
            fields.counterparty = Some(name.clone());
            fields.counterparty_from = Some(CounterpartyFrom::Pattern);
            fields.notes.push(NOTE_PATTERN);
        }
        None => fields.notes.push(NOTE_COUNTERPARTIES_DIFFER),
    }
}

/// The fields of a document whose text is `lines` (in reading order).
pub fn extract_lines<S: AsRef<str>>(lines: &[S], options: &ExtractOptions) -> Fields {
    let prepared: Vec<Vec<char>> = lines.iter().take(MAX_LINES).map(|l| prepare(l.as_ref()).chars().collect()).collect();
    let mut fields = Fields::default();
    read_date(&prepared, &mut fields);
    read_amount(&prepared, &mut fields);
    read_counterparty(&prepared, options, &mut fields);
    fields
}

/// The text lines of a PDF's first [`MAX_PAGES`] pages.
pub fn pdf_lines(name: &str, bytes: Arc<Vec<u8>>) -> Result<Vec<String>, String> {
    let mut session = crate::Session::new();
    let id = session.open(name, None, bytes, None).map_err(|e| e.to_string())?;
    let doc = session.get(id).ok_or("the document could not be read")?;
    if !doc.allows_copying() {
        return Err(NOTE_NO_COPYING.into());
    }
    let pages = doc.info.pages.len().min(MAX_PAGES);
    let mut lines = Vec::new();
    for page in 0..pages {
        let mut found = doc.text_lines(page);
        found.truncate(MAX_LINES);
        lines.extend(visual_lines(found.into_iter().map(|l| (l.rect, l.text)).collect()));
        if lines.len() >= MAX_LINES {
            break;
        }
    }
    lines.truncate(MAX_LINES);
    Ok(lines)
}

/// A piece of text and its box in user space.
type Piece = ([f64; 4], String);

/// Pieces of text that sit on one baseline joined into one line, left to right, top line first.
/// An OCR text layer (and many generators) writes each word as a piece of its own, so a label and
/// its value (`ご請求金額` … `¥110,000`) only meet again here. Pieces taller than wide with more
/// than one character (vertical text) stay on their own.
pub(crate) fn visual_lines(mut pieces: Vec<Piece>) -> Vec<String> {
    let finite = |r: &[f64; 4]| r.iter().all(|v| v.is_finite());
    pieces.retain(|(r, t)| finite(r) && !t.trim().is_empty());
    let centre = |r: &[f64; 4]| (r[1] + r[3]) / 2.0;
    let height = |r: &[f64; 4]| (r[3] - r[1]).abs();
    let vertical = |r: &[f64; 4], t: &str| height(r) > (r[2] - r[0]).abs() * 1.5 && t.chars().count() > 1;
    // Top of the page first (PDF y grows upwards).
    pieces.sort_by(|a, b| centre(&b.0).total_cmp(&centre(&a.0)));
    // (centre, height, pieces) of each line.
    let mut groups: Vec<(f64, f64, Vec<Piece>)> = Vec::new();
    for (r, t) in pieces {
        let (c, h) = (centre(&r), height(&r));
        let joins = !vertical(&r, &t)
            && groups.last().is_some_and(|(gc, gh, members)| {
                members.first().is_some_and(|(fr, ft)| !vertical(fr, ft)) && (c - gc).abs() < 0.5 * gh.min(h).max(0.1)
            });
        match groups.last_mut() {
            Some(g) if joins => g.2.push((r, t)),
            _ => groups.push((c, h, vec![(r, t)])),
        }
    }
    groups
        .into_iter()
        .map(|(_, _, mut members)| {
            members.sort_by(|a, b| a.0[0].min(a.0[2]).total_cmp(&b.0[0].min(b.0[2])));
            members.into_iter().map(|(_, t)| t).collect::<Vec<_>>().join(" ")
        })
        .collect()
}

/// The fields of a PDF; an error when it cannot be read or has no text.
pub fn extract_pdf(name: &str, bytes: Arc<Vec<u8>>, options: &ExtractOptions) -> Result<Fields, String> {
    let lines = crate::guard(|| pdf_lines(name, bytes)).unwrap_or_else(|panic| Err(format!("internal error: {panic}")))?;
    if lines.iter().all(|l| l.trim().is_empty()) {
        return Err(NOTE_NO_TEXT.into());
    }
    Ok(crate::guard(|| extract_lines(&lines, options))
        .unwrap_or_else(|_| Fields { notes: vec![NOTE_NO_DATE, NOTE_NO_AMOUNT, NOTE_NO_COUNTERPARTY], ..Default::default() }))
}

/// One file's fields.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileFields {
    pub path: PathBuf,
    /// The path below the folder read.
    pub relative: PathBuf,
    /// The fields, or why the file gave none.
    pub result: Result<Fields, String>,
}

/// The fields of a folder's files.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FolderFields {
    pub files: Vec<FileFields>,
    /// Stopped before every file was read; the rest are not listed.
    pub cancelled: bool,
}

/// The PDFs of a folder (and its subfolders when `recursive`), sorted, at most `max_files`. Links
/// are not followed; `skip` is a folder left out (an output folder inside the input).
pub fn discover(folder: &Path, recursive: bool, skip: Option<&Path>, max_files: usize) -> Result<Vec<crate::ocr_folder::Found>, String> {
    let mut options = crate::ocr_folder::FolderOptions::new(folder, crate::ocr::OcrSettings::default());
    options.max_files = max_files.clamp(1, MAX_FILES);
    crate::ocr_folder::discover(folder, recursive, skip, &options)
}

/// Read the fields of every PDF of a folder. `progress(done, total, current)` is called before
/// each file and returns `false` to stop. A file that cannot be read is listed with the reason;
/// it never stops the run.
pub fn extract_folder(
    folder: &Path,
    recursive: bool,
    max_files: usize,
    options: &ExtractOptions,
    mut progress: impl FnMut(usize, usize, &Path) -> bool,
) -> Result<FolderFields, String> {
    let files = discover(folder, recursive, None, max_files)?;
    let total = files.len();
    let mut out = FolderFields::default();
    for (i, found) in files.into_iter().enumerate() {
        if !progress(i, total, &found.path) {
            out.cancelled = true;
            break;
        }
        let result = if found.bytes > MAX_FILE_BYTES {
            Err(format!("{} MiB is more than the {} MiB one file may be", found.bytes / (1024 * 1024), MAX_FILE_BYTES / (1024 * 1024)))
        } else {
            match std::fs::read(&found.path) {
                Ok(bytes) => {
                    let name = found.path.file_name().map_or_else(|| "file.pdf".to_string(), |n| n.to_string_lossy().into_owned());
                    extract_pdf(&name, Arc::new(bytes), options)
                }
                Err(e) => Err(e.to_string()),
            }
        };
        out.files.push(FileFields { path: found.path, relative: found.relative, result });
    }
    progress(out.files.len(), total, Path::new(""));
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Values typed in review
// ---------------------------------------------------------------------------------------------

/// A date typed in review: `2024-05-01`, `2024/5/1`, `20240501`, or any full date
/// [`find_dates`] reads (`令和6年5月1日`, `R6.5.1`). `None` when it is not one date.
pub fn parse_date(text: &str) -> Option<NaiveDate> {
    let t: String = text.trim().chars().map(fold).collect();
    if t.len() == 8 && t.chars().all(|c| c.is_ascii_digit()) {
        let y = t.get(..4)?.parse().ok()?;
        let m = t.get(4..6)?.parse().ok()?;
        let d = t.get(6..)?.parse().ok()?;
        return NaiveDate::from_ymd_opt(y, m, d);
    }
    let dates = line_dates(&t);
    match dates.as_slice() {
        [(range, date, _)] if range.start == 0 && range.end == t.chars().count() => Some(*date),
        _ => None,
    }
}

/// An amount typed in review: digits with or without grouping commas, `¥` or `円`. `None` when
/// it is not one amount.
pub fn parse_amount(text: &str) -> Option<u64> {
    let t: String = text.trim().chars().map(fold).filter(|c| !matches!(c, '¥' | '\\' | '円' | ',' | ' ')).collect();
    let t = t.trim_end_matches('-');
    if t.is_empty() || !t.chars().all(|c| c.is_ascii_digit()) || t.len() > 13 {
        return None;
    }
    t.parse().ok().filter(|v| *v <= MAX_AMOUNT)
}

/// The date as names and the index write it (`20240501`).
pub fn date_compact(date: NaiveDate) -> String {
    format!("{:04}{:02}{:02}", date.year(), date.month(), date.day())
}

// ---------------------------------------------------------------------------------------------
// Names
// ---------------------------------------------------------------------------------------------

/// What a name is built from.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Row {
    /// The original file.
    pub source: PathBuf,
    pub date: Option<NaiveDate>,
    pub counterparty: String,
    pub amount: Option<u64>,
}

const PLACEHOLDERS: [&str; 4] = ["date", "counterparty", "amount", "original"];

/// The first reason a template can't be used: an unknown `{name}` or an unclosed brace.
pub fn check_template(template: &str) -> Result<(), String> {
    if template.trim().is_empty() {
        return Err("the name template is empty".into());
    }
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        let after = rest.get(open + 1..).unwrap_or_default();
        let Some(close) = after.find('}') else { return Err("the name template has a { without its }".into()) };
        let name = after.get(..close).unwrap_or_default();
        if !PLACEHOLDERS.contains(&name) {
            return Err(format!("the name template has an unknown field {{{name}}}: use {{date}}, {{counterparty}}, {{amount}} or {{original}}"));
        }
        rest = after.get(close + 1..).unwrap_or_default();
    }
    Ok(())
}

/// The stem the template gives for `row` before it is made safe, with the counterparty cut to
/// `max_counterparty` characters; the reason when a field the template uses is empty.
fn render(template: &str, row: &Row, max_counterparty: usize) -> Result<String, &'static str> {
    let uses = |p: &str| template.contains(&format!("{{{p}}}"));
    let date = match row.date {
        Some(d) => date_compact(d),
        None if uses("date") => return Err(SKIP_NO_DATE),
        None => String::new(),
    };
    let counterparty = row.counterparty.trim();
    if counterparty.is_empty() && uses("counterparty") {
        return Err(SKIP_NO_COUNTERPARTY);
    }
    let amount = match row.amount {
        Some(a) => a.to_string(),
        None if uses("amount") => return Err(SKIP_NO_AMOUNT),
        None => String::new(),
    };
    let original = row.source.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
    let counterparty: String = counterparty.chars().take(max_counterparty).collect();
    // One pass, so a value holding `{amount}` stays as written.
    let mut out = String::new();
    let mut rest = template;
    while let Some(open) = rest.find('{') {
        out.push_str(rest.get(..open).unwrap_or_default());
        let after = rest.get(open + 1..).unwrap_or_default();
        let close = after.find('}').unwrap_or(after.len());
        out.push_str(match after.get(..close).unwrap_or_default() {
            "date" => &date,
            "counterparty" => &counterparty,
            "amount" => &amount,
            "original" => &original,
            _ => "",
        });
        rest = after.get(close + 1..).unwrap_or_default();
    }
    out.push_str(rest);
    Ok(out)
}

/// Device names Windows reserves, whatever the extension.
const RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5",
    "LPT6", "LPT7", "LPT8", "LPT9",
];

/// `stem` made safe as a file name stem on Windows, macOS and Linux: the characters Windows
/// forbids become their full-width forms, control and direction-changing characters go, spaces
/// are collapsed, leading and trailing dots and spaces go, a reserved device name gets a `_`
/// before it, and the result is cut to [`MAX_STEM_CHARS`] and [`MAX_STEM_BYTES`]. Never empty.
pub fn safe_stem(stem: &str) -> String {
    let mut out = String::new();
    let mut space = false;
    for c in stem.chars() {
        let c = match c {
            '<' => '＜',
            '>' => '＞',
            ':' => '：',
            '"' => '＂',
            '/' => '／',
            '\\' => '＼',
            '|' => '｜',
            '?' => '？',
            '*' => '＊',
            c if c.is_whitespace() => ' ',
            c => c,
        };
        if c.is_control() || matches!(c, '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}') {
            continue;
        }
        if c == ' ' {
            if space {
                continue;
            }
            space = true;
        } else {
            space = false;
        }
        out.push(c);
    }
    let mut out = cut(out.trim_matches(|c| c == ' ' || c == '.'), MAX_STEM_CHARS, MAX_STEM_BYTES);
    out = out.trim_end_matches([' ', '.']).to_string();
    let base = out.split('.').next().unwrap_or_default().trim_end_matches(' ');
    if RESERVED.iter().any(|r| r.eq_ignore_ascii_case(base)) {
        out.insert(0, '_');
    }
    if out.is_empty() { "_".into() } else { out }
}

/// `s` cut at a character boundary to at most `chars` characters and `bytes` bytes.
fn cut(s: &str, chars: usize, bytes: usize) -> String {
    let mut out = String::new();
    for (n, c) in s.chars().enumerate() {
        if n >= chars || out.len() + c.len_utf8() > bytes {
            break;
        }
        out.push(c);
    }
    out
}

fn utf16_len(p: &Path) -> usize {
    p.to_string_lossy().encode_utf16().count()
}

/// The safe stem for `row` in `dir`: the counterparty is shortened first, then the whole stem, so
/// that `dir/<stem>_999.pdf` stays within [`MAX_PATH_UNITS`].
pub fn stem_for(template: &str, row: &Row, dir: &Path) -> Result<String, String> {
    // Room for the separator, `_999` and `.pdf`.
    let room = MAX_PATH_UNITS.saturating_sub(utf16_len(dir) + 1 + 4 + 4);
    if room < 8 {
        return Err(format!("the path of {} is too long for the names to fit; choose a shorter folder", dir.display()));
    }
    let mut max = MAX_STEM_CHARS;
    loop {
        let stem = safe_stem(&render(template, row, max).map_err(str::to_string)?);
        let len = stem.encode_utf16().count();
        if len <= room {
            return Ok(stem);
        }
        if max <= 4 || row.counterparty.trim().is_empty() {
            return Ok(cut(&stem, room, MAX_STEM_BYTES).trim_end_matches([' ', '.']).to_string());
        }
        max = max.saturating_sub(len - room).clamp(4, max - 1);
    }
}

/// What the name will be (before a number is added to keep it unique); for review.
pub fn preview_name(template: &str, row: &Row) -> Result<String, String> {
    check_template(template)?;
    Ok(format!("{}.pdf", safe_stem(&render(template, row, MAX_STEM_CHARS).map_err(str::to_string)?)))
}

// ---------------------------------------------------------------------------------------------
// Copying
// ---------------------------------------------------------------------------------------------

/// Write `bytes` as a new file at `path`, never replacing one: an error of kind `AlreadyExists`
/// when `path` is taken. The bytes go to a temporary file first, which is then linked under the
/// name, so a half-written file never carries it; where links are not supported (FAT drives) the
/// file is created only if it does not exist, and removed again when writing fails.
pub fn write_new(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let dir = path.parent().unwrap_or(Path::new("."));
    if path.exists() {
        return Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("{} exists", path.display())));
    }
    let tmp = dir.join(format!(".pdfcraft-filing-{}-{}.tmp", std::process::id(), NEXT.fetch_add(1, Ordering::Relaxed)));
    let staged = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()
    })();
    if let Err(e) = staged {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    let linked = std::fs::hard_link(&tmp, path);
    let _ = std::fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(e),
        Err(_) => {
            let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(path)?;
            if let Err(e) = f.write_all(bytes).and_then(|()| f.sync_all()) {
                drop(f);
                let _ = std::fs::remove_file(path);
                return Err(e);
            }
            Ok(())
        }
    }
}

/// Write `bytes` under `dir/<stem>.<ext>`, or `<stem>_2`, `<stem>_3`, … when the name is taken
/// on disk or in `taken` (names already given in this run, compared without case as Windows
/// does). Gives the path written.
fn write_unique(dir: &Path, stem: &str, ext: &str, bytes: &[u8], taken: &mut Vec<String>) -> Result<PathBuf, String> {
    for n in 1..=999u32 {
        let name = if n == 1 { format!("{stem}.{ext}") } else { format!("{stem}_{n}.{ext}") };
        let lower = name.to_lowercase();
        if taken.contains(&lower) {
            continue;
        }
        let path = dir.join(&name);
        match write_new(&path, bytes) {
            Ok(()) => {
                taken.push(lower);
                return Ok(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(format!("{}: {e}", path.display())),
        }
    }
    Err(format!("{stem}.{ext} and 998 numbered names after it are all taken"))
}

/// How the copy of one row went.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RowStatus {
    /// Copied to this path.
    Copied(PathBuf),
    /// Not copied, and why ([`SKIP_REASONS`] or a sentence).
    Skipped(String),
    /// The copy failed, and why.
    Failed(String),
}

/// One row's outcome, with the fields it was named by.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RowReport {
    pub row: Row,
    pub status: RowStatus,
}

/// What [`apply`] did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplyReport {
    pub rows: Vec<RowReport>,
    pub copied: usize,
    pub skipped: usize,
    pub failed: usize,
    /// The index written, when one was asked for and something was copied.
    pub index: Option<PathBuf>,
    pub cancelled: bool,
}

impl ApplyReport {
    fn push(&mut self, row: Row, status: RowStatus) {
        match status {
            RowStatus::Copied(_) => self.copied += 1,
            RowStatus::Skipped(_) => self.skipped += 1,
            RowStatus::Failed(_) => self.failed += 1,
        }
        self.rows.push(RowReport { row, status });
    }
}

/// How to copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyOptions {
    /// Where the copies go: not the folder of any original.
    pub output_dir: PathBuf,
    /// The name template ([`DEFAULT_TEMPLATE`]).
    pub template: String,
    /// The index's file name in `output_dir`; `None` writes none.
    pub index_name: Option<String>,
}

impl ApplyOptions {
    pub fn new(output_dir: impl Into<PathBuf>) -> Self {
        ApplyOptions { output_dir: output_dir.into(), template: DEFAULT_TEMPLATE.into(), index_name: Some(DEFAULT_INDEX_NAME.into()) }
    }
}

/// Whether two paths name the same folder (resolved when both exist, as written otherwise).
fn same_dir(a: &Path, b: &Path) -> bool {
    match (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        (Ok(x), Ok(y)) => x == y,
        _ => a == b,
    }
}

/// Copy each row's file into the output folder under the name the template builds, and write the
/// index. The originals are only read. A row with a field the template needs left empty is
/// skipped; a row that fails does not stop the others. `progress(done, total)` returns `false` to
/// stop. An error only when nothing can start (a bad template, an output folder that is an
/// original's folder or cannot be made).
pub fn apply(rows: &[Row], options: &ApplyOptions, mut progress: impl FnMut(usize, usize) -> bool) -> Result<ApplyReport, String> {
    check_template(&options.template)?;
    if rows.len() > MAX_FILES {
        return Err(format!("at most {MAX_FILES} files can be copied at once"));
    }
    if let Some(name) = &options.index_name {
        let stem = name.strip_suffix(".csv").unwrap_or(name);
        if stem.trim().is_empty() || safe_stem(stem) != stem {
            return Err("the index's name may not hold path separators or characters a file name cannot".into());
        }
    }
    let out = &options.output_dir;
    std::fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    if rows.iter().any(|r| r.source.parent().is_some_and(|p| same_dir(p, out))) {
        return Err("the copies would go into the folder of the originals: choose another output folder".into());
    }
    let mut report = ApplyReport::default();
    let mut taken: Vec<String> = Vec::new();
    let total = rows.len();
    for (i, row) in rows.iter().enumerate() {
        if !progress(i, total) {
            report.cancelled = true;
            for rest in rows.iter().skip(i) {
                report.push(rest.clone(), RowStatus::Skipped(SKIP_STOPPED.into()));
            }
            break;
        }
        let status = match stem_for(&options.template, row, out) {
            Err(why) if SKIP_REASONS.contains(&why.as_str()) => RowStatus::Skipped(why),
            Err(why) => RowStatus::Failed(why),
            Ok(stem) => copy_one(row, out, &stem, &mut taken),
        };
        report.push(row.clone(), status);
    }
    progress(total, total);
    if report.copied > 0
        && let Some(name) = &options.index_name
    {
        let stem = name.strip_suffix(".csv").unwrap_or(name);
        let csv = index_csv(&report);
        // The index goes under the copies' names too: a name in use gets a number.
        let mut index_taken = Vec::new();
        report.index = Some(write_unique(out, stem, "csv", &csv, &mut index_taken)?);
    }
    Ok(report)
}

fn copy_one(row: &Row, out: &Path, stem: &str, taken: &mut Vec<String>) -> RowStatus {
    let meta = match std::fs::metadata(&row.source) {
        Ok(m) if m.is_file() => m,
        Ok(_) => return RowStatus::Failed(format!("{} is not a file", row.source.display())),
        Err(e) => return RowStatus::Failed(format!("{}: {e}", row.source.display())),
    };
    if meta.len() > MAX_FILE_BYTES {
        return RowStatus::Failed(format!(
            "{} MiB is more than the {} MiB one file may be",
            meta.len() / (1024 * 1024),
            MAX_FILE_BYTES / (1024 * 1024)
        ));
    }
    let bytes = match std::fs::read(&row.source) {
        Ok(b) => b,
        Err(e) => return RowStatus::Failed(format!("{}: {e}", row.source.display())),
    };
    match write_unique(out, stem, "pdf", &bytes, taken) {
        Ok(path) => RowStatus::Copied(path),
        Err(why) => RowStatus::Failed(why),
    }
}

/// The index's column headings.
pub const INDEX_HEADINGS: [&str; 5] = ["取引日", "取引先", "金額", "ファイル名", "元のファイル"];

/// The index of the copies as CSV: a UTF-8 byte order mark (so Excel reads the Japanese), CRLF
/// line ends, and every cell through [`crate::table_csv::csv_field`], so a name starting with `=`,
/// `+`, `-` or `@` is never run as a formula.
pub fn index_csv(report: &ApplyReport) -> Vec<u8> {
    let field = crate::table_csv::csv_field;
    let mut out = String::from("\u{feff}");
    out.push_str(&INDEX_HEADINGS.iter().map(|h| field(h)).collect::<Vec<_>>().join(","));
    out.push_str("\r\n");
    for r in &report.rows {
        let RowStatus::Copied(path) = &r.status else { continue };
        let name = |p: &Path| p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let cells = [
            r.row.date.map(|d| d.format("%Y-%m-%d").to_string()).unwrap_or_default(),
            r.row.counterparty.trim().to_string(),
            r.row.amount.map(|a| a.to_string()).unwrap_or_default(),
            name(path),
            name(&r.row.source),
        ];
        out.push_str(&cells.iter().map(|c| field(c)).collect::<Vec<_>>().join(","));
        out.push_str("\r\n");
    }
    out.into_bytes()
}

#[cfg(test)]
mod synthetic;
#[cfg(test)]
mod tests;
