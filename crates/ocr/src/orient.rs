//! Which way up a page reads, decided by reading it.
//!
//! The ink-profile check in [`crate::preprocess`] cannot tell a page on its side from upright
//! vertical (tategaki) writing, and its upside-down cue is close to zero for Japanese text: on
//! real catalogue pages it turned nothing, and it turned some upright pages upside down. This
//! module asks the engine instead. A copy of the page, shrunk to about 150 dpi, is read at each
//! quarter turn (four readings, one pass each), and every reading is scored for how much it
//! looks like real text ([`plausibility`]). A page read at the wrong turn comes back as junk
//! ("ヨヨ 乙 ^9 Vd工": lone katakana, simple kanji, digits and symbols jumbled together),
//! while the right turn gives runs of kana, kanji next to kana, and Latin words.
//!
//! Engines such as Windows OCR give no confidence, so the score rests on the text alone. A turn
//! is chosen only when its reading clearly beats the page as it is ([`decide`]): ties, doubt, a
//! failed reading or a page with too little text all leave it unturned. An upright vertical
//! Japanese page reads correctly as it is and as junk on its side, so it is never turned.
//!
//! Scripts other than Japanese and the Latin alphabet score nothing, so pages in them are never
//! turned by this check.

use crate::preprocess::{InverseTransform, resize_bilinear, turn_quarter};
use crate::{Line, OcrImage, RecognizeOptions, Recognizer};

/// The resolution the page is read at for the check: enough for Windows OCR to read body text
/// (at 75 dpi upright pages were already misjudged), a quarter of the pixels of a 300 dpi page.
pub const SAMPLE_DPI: f32 = 150.0;

/// The longest side of the shrunk copy, in pixels (an A2 page at 150 dpi): a poster is read
/// smaller still, so the check's time stays bounded whatever the page size.
const SAMPLE_MAX_SIDE: f64 = 3600.0;

/// How many times the unturned page's score a turn must reach to be chosen.
pub const TURN_MARGIN: f64 = 2.0;

/// The least score a turn must reach, and the least it must gain over the page as it is and
/// over any other turn (about twenty characters of plausible text).
pub const MIN_GAIN: f64 = 20.0;

/// How many times every other turn's score the chosen turn must reach. An English page reads
/// almost as well on its side as upright, and an upside-down data sheet had its two quarter
/// turns 6% apart (and was turned onto its side); every correct turn measured led by 20% and
/// more.
pub const RUNNER_UP_MARGIN: f64 = 1.2;

/// The check's outcome: the quarter turns (clockwise) to read the page at, and the score of
/// the reading at each turn (`-inf` where the engine failed).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TurnChoice {
    pub turns: u32,
    pub scores: [f64; 4],
}

/// Read a shrunk copy of `image` (rendered at `dpi`) at each quarter turn with `recognizer` and
/// choose the turn whose text is clearly the most plausible ([`decide`]). Always four readings
/// of the copy, never a loop; an engine error at a turn scores that turn out.
pub fn choose_turn(recognizer: &dyn Recognizer, image: &OcrImage, dpi: f32, options: &RecognizeOptions) -> TurnChoice {
    let shrunk = sample(image, dpi);
    let probe = shrunk.as_ref().unwrap_or(image);
    let mut scores = [f64::NEG_INFINITY; 4];
    for (turns, score) in (0u32..).zip(scores.iter_mut()) {
        let reading = if turns == 0 {
            recognizer.recognize(probe, options)
        } else {
            recognizer.recognize(&turn_quarter(probe, turns, &InverseTransform::identity()).0, options)
        };
        if let Ok(lines) = reading {
            *score = plausibility(&lines);
        }
    }
    TurnChoice { turns: decide(&scores), scores }
}

/// The copy the check reads: `image` shrunk to [`SAMPLE_DPI`] and at most [`SAMPLE_MAX_SIDE`]
/// on a side (`None`: read the image itself, already that small). A broken `dpi` counts as 300.
fn sample(image: &OcrImage, dpi: f32) -> Option<OcrImage> {
    let dpi = if dpi.is_finite() && dpi >= 1.0 { f64::from(dpi) } else { 300.0 };
    let longest = f64::from(image.width().max(image.height()));
    let scale = (f64::from(SAMPLE_DPI) / dpi).min(SAMPLE_MAX_SIDE / longest.max(1.0));
    if scale >= 1.0 {
        return None;
    }
    resize_bilinear(image, scale).ok()
}

/// The turn to read at, from the scores of the four readings: the best-scoring quarter turn
/// when it reaches [`MIN_GAIN`], is at least [`TURN_MARGIN`] times the unturned score, and
/// beats both the unturned score and every other turn by [`MIN_GAIN`], and every other turn by
/// [`RUNNER_UP_MARGIN`] times. Anything less is 0.
pub fn decide(scores: &[f64; 4]) -> u32 {
    let base = if scores[0].is_finite() { scores[0] } else { 0.0 };
    let mut best: Option<(u32, f64)> = None;
    let mut runner_up = f64::NEG_INFINITY;
    for (turns, &score) in (0u32..).zip(scores.iter()).skip(1) {
        if !score.is_finite() {
            continue;
        }
        match best {
            Some((_, top)) if score <= top => runner_up = runner_up.max(score),
            _ => {
                if let Some((_, top)) = best {
                    runner_up = runner_up.max(top);
                }
                best = Some((turns, score));
            }
        }
    }
    match best {
        Some((turns, score))
            if score >= MIN_GAIN
                && score >= TURN_MARGIN * base.max(0.0)
                && score - base >= MIN_GAIN
                && score - runner_up >= MIN_GAIN
                && score >= RUNNER_UP_MARGIN * runner_up.max(0.0) =>
        {
            turns
        }
        _ => 0,
    }
}

/// What a character is, for [`plausibility`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    Hiragana,
    Katakana,
    Kanji,
    Latin,
    Digit,
    Space,
    Punct,
    Other,
}

/// Punctuation common in real text (Japanese and Latin); it scores nothing either way.
const COMMON_PUNCT: &str = ",.:;()-/%+#&'\"、。・，．：；（）－／％＋＆~〜*×±°℃[]［］=<>＜＞_|";

fn class(c: char) -> Class {
    match c as u32 {
        0x3041..=0x309F => Class::Hiragana,
        0x30A1..=0x30FA | 0x30FC | 0xFF66..=0xFF9D => Class::Katakana,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3005 => Class::Kanji,
        _ if c.is_ascii_alphabetic() => Class::Latin,
        _ if c.is_numeric() => Class::Digit,
        _ if c.is_whitespace() => Class::Space,
        _ if COMMON_PUNCT.contains(c) => Class::Punct,
        _ => Class::Other,
    }
}

/// How much a reading looks like real text, in characters: plus one for each character in a
/// run of kana or a kanji next to kana, half for other kanji runs, plus each letter of a Latin
/// word; minus one for each stray symbol. Lone katakana, lone kanji, digits and common
/// punctuation count nothing either way (junk and real text both have them).
pub fn plausibility(lines: &[Line]) -> f64 {
    lines.iter().map(|l| text_plausibility(&l.text())).sum()
}

fn text_plausibility(text: &str) -> f64 {
    // Runs of one class: (class, first char, past the last char), over `chars`.
    let chars: Vec<char> = text.chars().collect();
    let mut runs: Vec<(Class, usize, usize)> = Vec::new();
    for (i, &c) in chars.iter().enumerate() {
        let k = class(c);
        match runs.last_mut() {
            Some((last, _, end)) if *last == k => *end = i + 1,
            _ => runs.push((k, i, i + 1)),
        }
    }
    let mut score = 0.0;
    for (i, &(k, start, end)) in runs.iter().enumerate() {
        let prev = i.checked_sub(1).and_then(|p| runs.get(p)).map_or(Class::Space, |r| r.0);
        let next = runs.get(i + 1).map_or(Class::Space, |r| r.0);
        let n = (end - start) as f64;
        match k {
            Class::Hiragana if n >= 2.0 || matches!(prev, Class::Kanji | Class::Katakana) || matches!(next, Class::Kanji | Class::Katakana) => {
                score += n
            }
            Class::Katakana if n >= 3.0 => score += n,
            Class::Kanji => {
                let by_kana = prev == Class::Hiragana || next == Class::Hiragana;
                if by_kana || n >= 2.0 {
                    score += 0.5 * n;
                }
                if by_kana {
                    score += 0.5 * n;
                }
            }
            Class::Latin if chars.get(start..end).is_some_and(is_latin_word) && !is_jumble(prev) && !is_jumble(next) => score += n,
            Class::Other => score -= n,
            _ => {}
        }
    }
    score
}

/// A neighbour that makes a run of letters part of a jumble rather than a word.
fn is_jumble(class: Class) -> bool {
    matches!(class, Class::Digit | Class::Other)
}

/// The longest run of letters that counts as a word. Windows OCR reads Latin text on its side
/// almost as well as upright but runs the words together ("Productdatasheet"): without this cap
/// an English data sheet upside down was turned onto its side rather than upright.
const MAX_WORD: usize = 15;

/// Whether a run of ASCII letters reads as a word: three to [`MAX_WORD`] letters, a vowel and a
/// consonant, and lower case, upper case or capitalised.
fn is_latin_word(letters: &[char]) -> bool {
    let vowel = |c: &char| "aeiouyAEIOUY".contains(*c);
    let Some((first, rest)) = letters.split_first() else { return false };
    (3..=MAX_WORD).contains(&letters.len())
        && letters.iter().any(vowel)
        && !letters.iter().all(vowel)
        && (letters.iter().all(char::is_ascii_lowercase)
            || letters.iter().all(char::is_ascii_uppercase)
            || (first.is_ascii_uppercase() && rest.iter().all(char::is_ascii_lowercase)))
}

#[cfg(test)]
mod tests;
