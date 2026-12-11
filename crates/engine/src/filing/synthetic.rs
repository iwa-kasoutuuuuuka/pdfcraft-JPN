//! Synthetic invoices and receipts for measuring how well the fields are read. Every document is
//! made up: the companies, addresses, numbers and registration numbers are invented.

use chrono::{Datelike, NaiveDate};

/// A small deterministic generator (a linear congruential one), so a run is repeatable.
pub(super) struct Lcg(u64);

impl Lcg {
    pub(super) fn new(seed: u64) -> Self {
        Lcg(seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1))
    }
    pub(super) fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    pub(super) fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
    pub(super) fn chance(&mut self, percent: usize) -> bool {
        self.below(100) < percent
    }
    pub(super) fn pick<'a>(&mut self, list: &'a [&'a str]) -> &'a str {
        list[self.below(list.len())]
    }
}

const WORDS: [&str; 12] =
    ["サンプル", "ミドリ", "アオバ", "ヒカリ", "ホシゾラ", "ツバサ", "カエデ", "ミナト", "サクラ", "ユキノ", "ハヤテ", "コトブキ"];
const TRADES: [&str; 10] = ["商事", "工業", "システム", "物産", "デザイン", "技研", "サービス", "企画", "印刷", "運輸"];
/// The receiving company: the user's own.
pub(super) const OWN: &str = "株式会社ユーザー商会";

/// One synthetic document and what should be read from it.
pub(super) struct Synthetic {
    pub lines: Vec<String>,
    pub date: Option<NaiveDate>,
    pub amount: Option<u64>,
    /// The issuer as registered (full legal form).
    pub issuer: String,
}

fn widen(s: &str) -> String {
    s.chars().map(|c| if c.is_ascii_digit() { char::from_u32(u32::from(c) + 0xFEE0).unwrap_or(c) } else { c }).collect()
}

fn grouped(v: u64) -> String {
    let s = v.to_string();
    let mut out = String::new();
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(c);
    }
    out
}

fn era(d: NaiveDate) -> (String, String) {
    // Synthetic dates start in 令和 (2019-05-01).
    let y = d.year() - 2018;
    let year = if y == 1 { "元".to_string() } else { y.to_string() };
    (format!("令和{year}年{}月{}日", d.month(), d.day()), format!("R{y}.{}.{}", d.month(), d.day()))
}

fn date_text(r: &mut Lcg, d: NaiveDate) -> String {
    let (kanji, short) = era(d);
    match r.below(7) {
        0 => format!("{}年{}月{}日", d.year(), d.month(), d.day()),
        1 => d.format("%Y/%m/%d").to_string(),
        2 => kanji,
        3 => short,
        4 => widen(&format!("{}年{}月{}日", d.year(), d.month(), d.day())),
        5 => d.format("%Y-%m-%d").to_string(),
        _ => widen(&kanji),
    }
}

fn money(r: &mut Lcg, v: u64) -> String {
    match r.below(6) {
        0 => format!("¥{}", grouped(v)),
        1 => format!("¥{}-", grouped(v)),
        2 => format!("{}円", grouped(v)),
        3 => format!("￥{}", widen(&grouped(v)).replace(',', "，")),
        4 => format!("\\{}", grouped(v)),
        _ => format!("{} 円", grouped(v)),
    }
}

/// The issuer, as registered and as written on the document.
fn issuer(r: &mut Lcg) -> (String, String) {
    let name = format!("{}{}", r.pick(&WORDS), r.pick(&TRADES));
    match r.below(6) {
        0 | 1 => (format!("株式会社{name}"), format!("株式会社{name}")),
        2 => (format!("{name}株式会社"), format!("{name}株式会社")),
        3 => (format!("株式会社{name}"), format!("(株){name}")),
        4 => (format!("{name}株式会社"), format!("{name}（株）")),
        5 if r.chance(50) => (format!("{name}商店"), format!("{name}商店")),
        _ => (format!("合同会社{name}"), format!("合同会社{name}")),
    }
}

fn spaced(r: &mut Lcg, label: &str) -> String {
    if r.chance(15) { label.chars().map(String::from).collect::<Vec<_>>().join(" ") } else { label.to_string() }
}

/// A synthetic invoice or receipt.
pub(super) fn document(r: &mut Lcg) -> Synthetic {
    let start = NaiveDate::from_ymd_opt(2019, 5, 1).unwrap_or_default();
    let date = start + chrono::Days::new(r.below(2800) as u64);
    let subtotal = (r.below(200_000) as u64 + 1) * 10;
    let tax = subtotal / 10;
    let total = subtotal + tax;
    let (registered, written) = issuer(r);
    let mut lines = Vec::new();
    let receipt = r.chance(30);
    let phone = format!("TEL 0{}-{}-{}", 3 + r.below(6), 1000 + r.below(9000), 1000 + r.below(9000));
    let registration = format!("登録番号 T{}", 1_000_000_000_000u64 + r.next() % 8_000_000_000_000);
    let postal = format!("〒{}-{:04} 東京都千代田区1-2-3", 100 + r.below(800), r.below(10_000));
    let issuer_block = |lines: &mut Vec<String>| {
        lines.push(written.clone());
        lines.push(postal.clone());
        lines.push(phone.clone());
        lines.push(registration.clone());
    };
    let date_label = r.pick(&["発行日", "請求日", "日付", "発行日：", "発行年月日"]).to_string();
    let date_line = |r: &mut Lcg, lines: &mut Vec<String>| {
        let label = spaced(r, &date_label);
        if r.chance(15) {
            lines.push(label);
            lines.push(date_text(r, date));
        } else {
            lines.push(format!("{label} {}", date_text(r, date)));
        }
    };
    if receipt {
        lines.push(spaced(r, "領収書"));
        lines.push(format!("{OWN} {}", r.pick(&["様", "御中"])));
        match r.below(3) {
            0 => lines.push(format!("金 {}円也", grouped(total))),
            1 => lines.push(format!("¥{}-", grouped(total))),
            _ => lines.push(format!("領収金額 {}", money(r, total))),
        }
        lines.push("但 お品代として".into());
        lines.push(format!("(内消費税等 {})", money(r, tax)));
        lines.push("上記正に領収いたしました".into());
        date_line(r, &mut lines);
        issuer_block(&mut lines);
    } else {
        lines.push(spaced(r, "請求書"));
        let early = r.chance(50);
        if early {
            date_line(r, &mut lines);
        }
        lines.push(format!("{OWN} 御中"));
        lines.push("下記の通りご請求申し上げます。".into());
        let picked = r.pick(&["ご請求金額", "御請求金額", "ご請求額", "今回ご請求額"]);
        let label = spaced(r, picked);
        if r.chance(15) {
            lines.push(label);
            lines.push(money(r, total));
        } else {
            lines.push(format!("{label} {}{}", money(r, total), if r.chance(40) { " (税込)" } else { "" }));
        }
        if !early {
            date_line(r, &mut lines);
        }
        if r.chance(70) {
            let due = date + chrono::Days::new(30);
            lines.push(format!("{} {}", r.pick(&["お支払期限", "お振込期限", "支払期日"]), date_text(r, due)));
        }
        issuer_block(&mut lines);
        lines.push("品名 数量 単価 金額".into());
        let items = 1 + r.below(4);
        let mut left = subtotal;
        for k in 0..items {
            let amount = if k + 1 == items { left } else { left / 2 };
            left -= amount;
            let item_date =
                if r.chance(20) { format!("{} ", (date - chrono::Days::new(r.below(20) as u64)).format("%Y/%m/%d")) } else { String::new() };
            lines.push(format!("{item_date}部品{} {}個 ¥{} ¥{}", k + 1, 1 + r.below(9), grouped(amount), grouped(amount)));
        }
        lines.push(format!("小計 {}", money(r, subtotal)));
        if r.chance(40) {
            lines.push(format!("10%対象 {}", money(r, subtotal)));
        }
        lines.push(format!("消費税(10%) {}", money(r, tax)));
        let picked = r.pick(&["合計", "合計金額", "総合計"]);
        let label = spaced(r, picked);
        lines.push(format!("{label} {}", money(r, total)));
        lines.push(format!("振込先 サンプル銀行 本店 普通 {}", 1_000_000 + r.below(8_000_000)));
    }
    // What real documents do to the reader: the addressee and the issuer side by side on one
    // line (two columns read together), and characters misread as OCR misreads them.
    if r.chance(15)
        && let Some(own) = lines.iter().position(|l| l.starts_with(OWN))
        && let Some(theirs) = lines.iter().position(|l| *l == written)
    {
        let merged = format!("{}    {}", lines[own], written);
        lines[own] = merged;
        lines.remove(theirs);
    }
    if r.chance(20) {
        let k = r.below(lines.len());
        lines[k] = misread(r, &lines[k]);
    }
    Synthetic { lines, date: Some(date), amount: Some(total), issuer: registered }
}

/// `line` with one OCR-style misreading: `¥` as `Y`, a comma as a full stop, `0` as `O`, a
/// character dropped, or a space added inside a word.
fn misread(r: &mut Lcg, line: &str) -> String {
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return line.to_string();
    }
    let at = r.below(chars.len());
    let mut out = chars.clone();
    match r.below(5) {
        0 => return line.replacen('¥', "Y", 1),
        1 => return line.replacen(',', ".", 1),
        2 => return line.replacen('0', "O", 1),
        3 => {
            out.remove(at);
        }
        _ => out.insert(at, ' '),
    }
    out.into_iter().collect()
}

/// What was read for one field.
#[derive(Default, Debug, Clone, Copy)]
pub(super) struct Tally {
    pub right: usize,
    pub empty: usize,
    pub wrong: usize,
}

impl Tally {
    pub(super) fn add<T: PartialEq>(&mut self, got: Option<T>, want: Option<T>) {
        match got {
            None => self.empty += 1,
            Some(g) if Some(&g) == want.as_ref() => self.right += 1,
            Some(_) => self.wrong += 1,
        }
    }
    pub(super) fn total(&self) -> usize {
        self.right + self.empty + self.wrong
    }
    pub(super) fn line(&self, name: &str) -> String {
        let pct = |n: usize| 100.0 * n as f64 / self.total().max(1) as f64;
        format!(
            "{name}: right {} ({:.1}%), empty {} ({:.1}%), wrong {} ({:.1}%)",
            self.right,
            pct(self.right),
            self.empty,
            pct(self.empty),
            self.wrong,
            pct(self.wrong)
        )
    }
}
