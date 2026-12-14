use super::*;
use pdfcraft_render::TextGlyph;

/// A glyph `c` with its em box `size` square at `(x, y)` (top-left, view space), running left to
/// right or, `down`, top to bottom.
fn glyph(c: char, x: f32, y: f32, size: f32, down: bool) -> TextGlyph {
    let (quad, direction) = if down {
        ([[x, y], [x, y + size], [x + size, y + size], [x + size, y]], [0.0, 1.0])
    } else {
        ([[x, y + size], [x + size, y + size], [x + size, y], [x, y]], [1.0, 0.0])
    };
    TextGlyph { text: c.to_string(), rect: [x, y, x + size, y + size], quad, direction }
}

/// A page of lines, each `(text, x, y, size, down)`: glyphs step along the line by their size.
fn page(lines: &[(&str, f32, f32, f32, bool)]) -> PageText {
    let mut t = PageText::default();
    for (n, (text, x, y, size, down)) in lines.iter().enumerate() {
        for (k, c) in text.chars().enumerate() {
            let step = k as f32 * size;
            let (gx, gy) = if *down { (*x, y + step) } else { (x + step, *y) };
            t.glyphs.push(glyph(c, gx, gy, *size, *down));
            t.line_of.push(n as u32);
            t.space_before.push(false);
        }
    }
    t
}

fn said(passages: &[Passage]) -> String {
    passages.iter().map(|p| p.text.as_str()).collect::<Vec<_>>().join("|")
}

/// Ruby over a horizontal line is left out; the base is read once.
#[test]
fn horizontal_ruby_is_not_read_twice() {
    // とうきょう in 10 pt just above 東京 in 20 pt.
    let t = page(&[("とうきょう", 95.0, 89.0, 10.0, false), ("東京で会う", 100.0, 100.0, 20.0, false)]);
    let (passages, ruby) = page_passages(0, &t);
    assert_eq!(ruby, 5);
    assert_eq!(said(&passages), "東京で会う");
}

/// Ruby to the right of a vertical (縦書き) column is left out, and columns still read right to
/// left in the text layer's order.
#[test]
fn vertical_ruby_is_not_read_twice() {
    let t = page(&[("かんじ", 221.0, 100.0, 10.0, true), ("漢字を読む", 200.0, 100.0, 20.0, true), ("次の行", 170.0, 100.0, 20.0, true)]);
    let (passages, ruby) = page_passages(3, &t);
    assert_eq!(ruby, 3);
    assert_eq!(said(&passages), "漢字を読む次の行");
    assert!(passages.iter().all(|p| p.page == 3));
}

/// Kana that is not ruby stays: a full-size line of kana under kanji, kana set small far from any
/// kanji, and small kana beside kana only.
#[test]
fn kana_that_is_not_ruby_is_read() {
    let t = page(&[
        ("東京", 100.0, 100.0, 20.0, false),
        ("とうきょう", 100.0, 124.0, 20.0, false),
        ("ちゅう", 100.0, 300.0, 10.0, false),
        ("あいう", 100.0, 400.0, 20.0, false),
        ("えお", 100.0, 389.0, 10.0, false),
    ]);
    let (passages, ruby) = page_passages(0, &t);
    assert_eq!(ruby, 0, "{}", said(&passages));
    let all = said(&passages);
    for word in ["東京", "とうきょう", "ちゅう", "あいう", "えお"] {
        assert!(all.contains(word), "{word} in {all}");
    }
}

/// A selection takes only its glyphs, and ruby of a selected word is still left out though the
/// ruby itself was dragged over.
#[test]
fn a_selection_reads_its_glyphs_without_their_ruby() {
    let t = page(&[("とうきょう", 95.0, 89.0, 10.0, false), ("東京で会う", 100.0, 100.0, 20.0, false)]);
    // Everything but the last glyph (う of 会う).
    let glyphs: Vec<usize> = (0..t.glyphs.len() - 1).collect();
    assert_eq!(said(&glyph_passages(0, &t, &glyphs)), "東京で会");
    assert!(glyph_passages(0, &t, &[]).is_empty());
    // Indices past the page are ignored.
    assert_eq!(said(&glyph_passages(0, &t, &[5, 6, 99])), "東京");
}

/// Long text is cut after sentence ends into passages no longer than the limit, losing nothing.
#[test]
fn long_text_is_cut_at_sentence_ends() {
    let sentence = "これは読み上げのための文です。";
    let text = sentence.repeat(60);
    let pieces = split(&text);
    assert!(pieces.len() > 1);
    assert!(pieces.iter().all(|p| p.chars().count() <= MAX_PASSAGE_CHARS && p.ends_with('。')), "{pieces:?}");
    assert_eq!(pieces.concat(), text);
    // No sentence end: cut at a space, else anywhere; blank text says nothing.
    let words = "word ".repeat(200);
    assert!(split(&words).iter().all(|p| p.chars().count() <= MAX_PASSAGE_CHARS && !p.ends_with(' ')));
    let solid = "あ".repeat(1000);
    let parts = split(&solid);
    assert_eq!(parts.concat(), solid);
    assert!(split("  \n ").is_empty());
}

#[test]
fn options_are_checked() {
    assert!(SpeechOptions::default().checked().is_ok());
    let fast = SpeechOptions { rate: 9.0, ..SpeechOptions::default() };
    assert!(fast.checked().unwrap_err().contains("rate must be from 0.5 to 3"));
    let nan = SpeechOptions { volume: f64::NAN, ..SpeechOptions::default() };
    assert!(nan.checked().unwrap_err().contains("volume"));
}

#[test]
fn japanese_text_is_told_apart() {
    assert!(japanese("東京で会う"));
    assert!(japanese("PDF を読む"));
    assert!(!japanese("Read this page"));
    assert!(!japanese("123"));
}

/// WAV pieces of one format are joined into one file with the samples in order; a different
/// format or something that is not WAV is refused.
#[test]
fn wav_pieces_join() {
    let fmt = [1u8, 0, 1, 0, 0x40, 0x1F, 0, 0, 0x80, 0x3E, 0, 0, 2, 0, 16, 0];
    let a = wav::write(&fmt, &[1, 2, 3, 4]).unwrap();
    let b = wav::write(&fmt, &[5, 6]).unwrap();
    let mut j = wav::Joiner::default();
    assert!(j.is_empty());
    j.push(&a).unwrap();
    j.push(&b).unwrap();
    assert_eq!(j.len(), 6);
    let out = j.finish().unwrap().unwrap();
    let (f, d) = wav::parse(&out).unwrap();
    assert_eq!((f, d), (&fmt[..], &[1u8, 2, 3, 4, 5, 6][..]));
    assert!((wav::seconds(f, 16_000) - 1.0).abs() < 1e-9);
    let mut other = fmt;
    other[4] = 0x22;
    let mut j = wav::Joiner::default();
    j.push(&a).unwrap();
    assert!(j.push(&wav::write(&other, &[0, 0]).unwrap()).is_err());
    assert!(wav::parse(b"RIFF\0\0\0\0WAVEjunk").is_err());
    assert!(wav::parse(b"not a wav").is_err());
    // A data chunk claiming more than the file holds is read to the end of the file.
    let mut cut = wav::write(&fmt, &[9, 9, 9, 9]).unwrap();
    cut.truncate(cut.len() - 2);
    assert_eq!(wav::parse(&cut).unwrap().1, &[9, 9]);
    assert_eq!(wav::Joiner::default().finish().unwrap(), None);
}

/// Off Windows, reading aloud says it needs Windows and starts no thread.
#[cfg(not(windows))]
#[test]
fn unsupported_off_windows() {
    assert!(!supported());
    assert!(voices().unwrap().is_empty());
    let none: Box<dyn Iterator<Item = Passage> + Send> = Box::new(std::iter::empty());
    assert_eq!(Reader::start(none, SpeechOptions::default(), Box::new(|| {})).err().as_deref(), Some(UNSUPPORTED));
    let mut it = std::iter::empty();
    assert_eq!(synthesize_wav(&mut it, &SpeechOptions::default(), &mut |_, _| true).err().as_deref(), Some(UNSUPPORTED));
}

/// Whether the Japanese passages of the tests below can be spoken here.
#[cfg(windows)]
fn has_japanese_voice() -> bool {
    voices().unwrap_or_default().iter().any(|v| v.language.starts_with("ja"))
}

/// On Windows with a Japanese voice installed: a Japanese passage becomes WAV audio (no sound is played).
#[cfg(windows)]
#[test]
fn windows_speaks_into_a_wav_file() {
    if !has_japanese_voice() {
        eprintln!("skipping: no Japanese Windows speech voice installed");
        return;
    }
    let mut passages = vec![Passage { page: 0, text: "東京で会う。".into() }, Passage { page: 1, text: "Hello.".into() }].into_iter();
    let mut seen = Vec::new();
    let wav = synthesize_wav(&mut passages, &SpeechOptions { rate: 2.0, ..SpeechOptions::default() }, &mut |done, page| {
        seen.push((done, page));
        true
    })
    .unwrap()
    .unwrap();
    assert_eq!(seen, [(0, 0), (1, 1)]);
    let (fmt, data) = wav::parse(&wav).unwrap();
    assert!(wav::seconds(fmt, data.len()) > 0.2, "some speech: {} bytes", data.len());
    // An unknown voice is refused, saying what to do.
    let mut one = vec![Passage { page: 0, text: "a".into() }].into_iter();
    let bad = SpeechOptions { voice: Some("no such voice".into()), ..SpeechOptions::default() };
    assert!(synthesize_wav(&mut one, &bad, &mut |_, _| true).unwrap_err().contains("read_aloud_voices"));
}

/// On Windows: a reader plays passages to the end at volume 0 (silent), and can be paused and
/// stopped.
#[cfg(windows)]
#[test]
fn windows_reader_plays_pauses_and_stops() {
    if !has_japanese_voice() {
        eprintln!("skipping: no Japanese Windows speech voice installed");
        return;
    }
    let silent = SpeechOptions { volume: 0.0, rate: 3.0, ..SpeechOptions::default() };
    let wait = |r: &Reader, until: &dyn Fn(&ReadStatus) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !until(&r.status()) {
            assert!(std::time::Instant::now() < deadline, "{:?}", r.status());
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    };
    let two: Box<dyn Iterator<Item = Passage> + Send> =
        Box::new(vec![Passage { page: 0, text: "あ。".into() }, Passage { page: 1, text: "い。".into() }].into_iter());
    let r = Reader::start(two, silent.clone(), Box::new(|| {})).unwrap();
    wait(&r, &|s| !s.state.running());
    let s = r.status();
    assert_eq!((s.state, s.spoken, s.page), (ReadState::Finished, 2, Some(1)));
    // Long text: pause, then stop.
    let long: Box<dyn Iterator<Item = Passage> + Send> = Box::new(text_passages(0, &"これは長い文です。".repeat(40)).into_iter());
    let r = Reader::start(long, silent, Box::new(|| {})).unwrap();
    wait(&r, &|s| s.state == ReadState::Speaking);
    r.pause();
    wait(&r, &|s| s.state == ReadState::Paused);
    r.resume();
    wait(&r, &|s| s.state == ReadState::Speaking);
    r.stop();
    wait(&r, &|s| !s.state.running());
    assert_eq!(r.status().state, ReadState::Stopped);
}
