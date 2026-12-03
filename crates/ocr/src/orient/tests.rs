use super::*;
use crate::{OcrError, Word};
use std::sync::Mutex;

/// Upright Japanese as Windows OCR reads it from a catalogue page.
const JAPANESE: &[&str] = &["ファイバ形光電センサ", "取りつけ、設置がよりシンプルになります。", "電源を入れる前に配線を確認してください。"];
/// The same page read upside down or on its side (shapes of real readings).
const JUNK: &[&str] = &["ヨヨ 乙 ^9 Vd工", "4K4 篳乙 | 08 ロコ M", "ヤ C9 ヨ - 亠 08 ロコ M ↓「」◎"];

fn lines(texts: &[&str]) -> Vec<Line> {
    texts.iter().enumerate().map(|(i, t)| Line { words: vec![Word::new(*t, [0.0, 10.0 * i as f32, 50.0, 10.0 * i as f32 + 8.0], "fake")] }).collect()
}

/// A white page with one dark block at the top left: where the block is tells which way the
/// image is turned.
fn page(width: u32, height: u32) -> OcrImage {
    let mut rgba = vec![255u8; (width * height * 4) as usize];
    for y in height / 10..height / 4 {
        for x in width / 10..width / 3 {
            let i = ((y * width + x) * 4) as usize;
            rgba[i..i + 3].copy_from_slice(&[0, 0, 0]);
        }
    }
    OcrImage::new(width, height, rgba).unwrap()
}

/// Whether the dark ink's centre lies in the top-left quarter: the block's place when upright.
fn upright(image: &OcrImage) -> bool {
    let (mut sx, mut sy, mut n) = (0u64, 0u64, 0u64);
    for y in 0..image.height() {
        for x in 0..image.width() {
            if image.gray(i64::from(x), i64::from(y)).is_some_and(|g| g < 128) {
                (sx, sy, n) = (sx + u64::from(x), sy + u64::from(y), n + 1);
            }
        }
    }
    n > 0 && sx / n < u64::from(image.width() / 2) && sy / n < u64::from(image.height() / 2)
}

/// A fake engine: what it reads depends on which way up the block is, and it remembers the
/// size of every image it was given.
struct Fake {
    upright: &'static [&'static str],
    turned: &'static [&'static str],
    sizes: Mutex<Vec<(u32, u32)>>,
}

impl Fake {
    fn new(upright: &'static [&'static str], turned: &'static [&'static str]) -> Fake {
        Fake { upright, turned, sizes: Mutex::new(Vec::new()) }
    }
}

impl Recognizer for Fake {
    fn id(&self) -> &'static str {
        "fake"
    }
    fn available(&self) -> bool {
        true
    }
    fn languages(&self) -> Vec<(String, String)> {
        vec![("ja".into(), "Japanese".into())]
    }
    fn recognize(&self, image: &OcrImage, _options: &RecognizeOptions) -> Result<Vec<Line>, OcrError> {
        self.sizes.lock().unwrap().push((image.width(), image.height()));
        Ok(lines(if upright(image) { self.upright } else { self.turned }))
    }
}

fn ja() -> RecognizeOptions {
    RecognizeOptions { language: "ja".into() }
}

#[test]
fn real_text_scores_above_the_junk_a_wrong_turn_reads() {
    let real = plausibility(&lines(JAPANESE));
    let junk = plausibility(&lines(JUNK));
    assert!(real >= 40.0, "{real}");
    assert!(junk <= 0.0, "{junk}");
    let english = plausibility(&lines(&["Photoelectric sensors", "Supply voltage", "DATA SHEET"]));
    let flipped = plausibility(&lines(&["uosuesA!W!XO", "eoue6111ewwosues", "亠ヨヨ HS VIVQ"]));
    assert!(english >= 30.0 && flipped * 4.0 < english, "{english} {flipped}");
    assert_eq!(plausibility(&[]), 0.0);
}

/// A page scanned upside down reads as junk unturned and as Japanese turned half way: it is
/// turned, and the check read four copies, each no larger than the 150 dpi sample.
#[test]
fn an_upside_down_page_is_turned_half_way() {
    let upright = page(600, 800);
    let scanned = turn_quarter(&upright, 2, &InverseTransform::identity()).0;
    let fake = Fake::new(JAPANESE, JUNK);
    let choice = choose_turn(&fake, &scanned, 300.0, &ja());
    assert_eq!(choice.turns, 2, "{choice:?}");
    let sizes = fake.sizes.lock().unwrap().clone();
    assert_eq!(sizes.len(), 4);
    assert!(sizes.iter().all(|&(w, h)| w.max(h) <= 400), "read at half size: {sizes:?}");
}

/// A page on its side is turned the quarter that brings it upright, whichever side it lies on.
#[test]
fn a_sideways_page_is_turned_upright() {
    let upright = page(600, 800);
    for (lying, back) in [(1, 3), (3, 1)] {
        let scanned = turn_quarter(&upright, lying, &InverseTransform::identity()).0;
        let choice = choose_turn(&Fake::new(JAPANESE, JUNK), &scanned, 150.0, &ja());
        assert_eq!(choice.turns, back, "lying {lying}: {choice:?}");
    }
}

/// An upright page (vertical Japanese included: it reads as text as it is and as junk on its
/// side, which is what the fake does) is left as it is.
#[test]
fn an_upright_page_is_left_alone() {
    let choice = choose_turn(&Fake::new(JAPANESE, JUNK), &page(600, 800), 150.0, &ja());
    assert_eq!(choice.turns, 0, "{choice:?}");
    assert!(choice.scores[0] > choice.scores[2]);
}

/// Doubt means no turn: every turn reading equally well, a turn reading only a little better
/// (Windows OCR reads Latin on its side almost as well as upright), or too little text.
#[test]
fn doubt_leaves_the_page_unturned() {
    let scanned = turn_quarter(&page(600, 800), 2, &InverseTransform::identity()).0;
    assert_eq!(choose_turn(&Fake::new(JAPANESE, JAPANESE), &scanned, 150.0, &ja()).turns, 0, "all alike");
    let a_little_better: &[&str] = &["Supply voltage", "Switching output", "Ambient temperature"];
    let nearly: &[&str] = &["Supplyvoltage", "Switching output", "Ambient temperatu「e"];
    assert_eq!(choose_turn(&Fake::new(a_little_better, nearly), &scanned, 150.0, &ja()).turns, 0, "a little better");
    assert_eq!(choose_turn(&Fake::new(&["センサ"], JUNK), &scanned, 150.0, &ja()).turns, 0, "too little text");
    assert_eq!(choose_turn(&Fake::new(&[], &[]), &scanned, 150.0, &ja()).turns, 0, "blank");
}

/// Windows OCR reads an English page on its side with the words run together: that reading must
/// not outscore the page upright (an upside-down data sheet was turned onto its side).
#[test]
fn words_run_together_do_not_outscore_the_upright_reading() {
    let upright = plausibility(&lines(&["Product data sheet", "Characteristics", "inductive sensor brass cable", "Range of product"]));
    let sideways = plausibility(&lines(&["Productdatasheet", "Characteristics", "inductivesensorbrasscable", "Rangeofproduct"]));
    assert!(upright > sideways + MIN_GAIN, "{upright} {sideways}");
}

#[test]
fn decide_needs_a_clear_winner() {
    assert_eq!(decide(&[10.0, 30.0, 400.0, 5.0]), 2);
    assert_eq!(decide(&[250.0, 30.0, 400.0, 5.0]), 0, "under twice the unturned score");
    assert_eq!(decide(&[-50.0, 15.0, 10.0, 5.0]), 0, "too little to go on");
    assert_eq!(decide(&[10.0, 300.0, 290.0, 5.0]), 0, "two turns alike");
    // An English data sheet upside down: its side (270°) read a little better than upright.
    assert_eq!(decide(&[112.0, 42.0, 663.0, 703.0]), 0, "two turns within 20%");
    assert_eq!(decide(&[f64::NEG_INFINITY, 300.0, 0.0, 5.0]), 1, "the unturned reading failed");
    assert_eq!(decide(&[f64::NAN, f64::NAN, f64::INFINITY, f64::NEG_INFINITY]), 0);
    assert_eq!(decide(&[0.0; 4]), 0);
}

/// An engine that fails never turns the page, and nothing panics.
#[test]
fn a_failing_engine_leaves_the_page_unturned() {
    struct Failing;
    impl Recognizer for Failing {
        fn id(&self) -> &'static str {
            "failing"
        }
        fn available(&self) -> bool {
            true
        }
        fn languages(&self) -> Vec<(String, String)> {
            Vec::new()
        }
        fn recognize(&self, _image: &OcrImage, _options: &RecognizeOptions) -> Result<Vec<Line>, OcrError> {
            Err(OcrError::Recognize("no".into()))
        }
    }
    let choice = choose_turn(&Failing, &page(64, 64), f32::NAN, &ja());
    assert_eq!(choice.turns, 0);
    assert!(choice.scores.iter().all(|s| *s == f64::NEG_INFINITY));
}

/// A word found in the turned image maps back onto the same ink in the scanned one.
#[test]
fn words_found_after_the_turn_map_back_to_the_scan() {
    let upright = page(600, 800);
    // The block's box in the upright page: x 60..200, y 80..200.
    for turns in 1..4 {
        let scanned = turn_quarter(&upright, 4 - turns, &InverseTransform::identity()).0;
        let (turned, back) = turn_quarter(&scanned, turns, &InverseTransform::identity());
        assert_eq!(turned, upright, "turn {turns}");
        let [l, t, r, b] = back.map_rect([60.0, 80.0, 200.0, 200.0]);
        let ink = |x: f32, y: f32| scanned.gray(x as i64, y as i64).is_some_and(|g| g < 128);
        assert!(ink((l + r) / 2.0, (t + b) / 2.0), "turn {turns}: centre of {:?} is not on the block", [l, t, r, b]);
        assert!(!ink(l - 2.0, t - 2.0) && !ink(r + 2.0, b + 2.0), "turn {turns}: {:?} is wider than the block", [l, t, r, b]);
        assert!(ink(l + 1.0, t + 1.0) && ink(r - 2.0, b - 2.0), "turn {turns}: {:?} misses the block's corners", [l, t, r, b]);
    }
}
