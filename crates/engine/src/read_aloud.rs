//! Read Out Loud (`a11y.read-aloud`): a page, the rest of the document or a selection, spoken by
//! the Windows speech voices, with the voice, speed, pitch and volume to choose.
//!
//! The text is what text extraction reads, in its reading order: columns of vertical (縦書き)
//! Japanese right to left, lines of one block joined into paragraphs
//! ([`pdfcraft_render::TextParagraph`]). Ruby is left out ([`ruby`]), so a word with a reading
//! beside it is said once. Paragraphs are cut into passages of at most [`MAX_PASSAGE_CHARS`]
//! characters at sentence ends, so speech starts soon, and pausing and stopping answer at once.
//!
//! [`Reader`] plays passages one after another on its own thread, making the next one's audio
//! while the current one plays. [`synthesize_wav`] writes them to one WAV file instead, for the
//! automation tool. Both run only on Windows; elsewhere they say so ([`supported`]).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use pdfcraft_render::PageText;

use crate::export::{ExportSource, Exporter};

pub mod ruby;
mod speech;
pub mod wav;

#[cfg(test)]
mod tests;

pub use speech::{UNSUPPORTED, japanese};

/// The longest passage spoken in one go, in characters.
pub const MAX_PASSAGE_CHARS: usize = 400;
/// The most characters one run reads (the document beyond is left unread, and said so).
pub const MAX_CHARS: usize = 2_000_000;

/// Whether reading aloud can run on this platform at all (Windows). The commands are hidden
/// where it cannot.
pub const fn supported() -> bool {
    cfg!(windows)
}

/// A speech voice installed on this computer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VoiceInfo {
    /// What [`SpeechOptions::voice`] names it by.
    pub id: String,
    /// Its name as Windows shows it ("Microsoft Haruka", …).
    pub name: String,
    /// BCP 47 language tag (`ja-JP`).
    pub language: String,
    /// `female` or `male`.
    pub gender: &'static str,
}

/// The voices installed (none off Windows).
pub fn voices() -> Result<Vec<VoiceInfo>, String> {
    speech::voices()
}

/// The voice Windows reads with unless told otherwise.
pub fn default_voice() -> Option<VoiceInfo> {
    speech::default_voice()
}

/// How to speak.
#[derive(Clone, Debug, PartialEq)]
pub struct SpeechOptions {
    /// A voice's id or name ([`voices`]); `None`: a Japanese voice for Japanese text, the default
    /// voice for the rest.
    pub voice: Option<String>,
    /// Speed, 1 normal, from [`Self::RATE`].
    pub rate: f64,
    /// Pitch, 1 normal, from [`Self::PITCH`].
    pub pitch: f64,
    /// Volume, 0 silent to 1 full.
    pub volume: f64,
}

impl Default for SpeechOptions {
    fn default() -> Self {
        SpeechOptions { voice: None, rate: 1.0, pitch: 1.0, volume: 1.0 }
    }
}

impl SpeechOptions {
    pub const RATE: std::ops::RangeInclusive<f64> = 0.5..=3.0;
    pub const PITCH: std::ops::RangeInclusive<f64> = 0.0..=2.0;
    pub const VOLUME: std::ops::RangeInclusive<f64> = 0.0..=1.0;

    /// The options if every value is in its range, else what is wrong.
    pub fn checked(self) -> Result<SpeechOptions, String> {
        for (name, v, range) in [("rate", self.rate, Self::RATE), ("pitch", self.pitch, Self::PITCH), ("volume", self.volume, Self::VOLUME)] {
            if !range.contains(&v) {
                return Err(format!("{name} must be from {} to {}, not {v}", range.start(), range.end()));
            }
        }
        Ok(self)
    }
}

/// A piece of text spoken in one go.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Passage {
    /// The page it is on, 0-based.
    pub page: usize,
    pub text: String,
}

/// Whether `c` ends a sentence: a passage is cut after one.
fn sentence_end(c: char) -> bool {
    matches!(c, '。' | '．' | '！' | '？' | '!' | '?' | '.' | '…' | '\n')
}

/// `text` cut into pieces of at most [`MAX_PASSAGE_CHARS`] characters: after a sentence end where
/// there is one, else at a space, else anywhere.
pub fn split(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest: Vec<char> = text.trim().chars().collect();
    while !rest.is_empty() {
        if rest.len() <= MAX_PASSAGE_CHARS {
            out.push(rest.iter().collect::<String>());
            break;
        }
        let window = rest.get(..MAX_PASSAGE_CHARS).unwrap_or(&rest);
        let cut = window
            .iter()
            .rposition(|&c| sentence_end(c))
            .or_else(|| window.iter().rposition(|c| c.is_whitespace() || *c == '、' || *c == ','))
            .map_or(MAX_PASSAGE_CHARS, |i| i + 1)
            .max(1);
        let tail = rest.split_off(cut.min(rest.len()));
        let piece: String = rest.iter().collect();
        if !piece.trim().is_empty() {
            out.push(piece.trim().to_string());
        }
        rest = tail;
    }
    out.retain(|p| !p.trim().is_empty());
    out
}

/// The passages of page `page` (0-based), ruby left out, and how many ruby glyphs were.
pub fn page_passages(page: usize, text: &PageText) -> (Vec<Passage>, usize) {
    let ruby = ruby::ruby_glyphs(text);
    let dropped = ruby.iter().filter(|r| **r).count();
    (paragraph_passages(page, &ruby::without(text, &ruby)), dropped)
}

/// The passages of the glyphs `glyphs` of page `page` (a selection), ruby left out (judged
/// against the whole page, so a reading whose kanji is not selected still counts as ruby).
pub fn glyph_passages(page: usize, text: &PageText, glyphs: &[usize]) -> Vec<Passage> {
    let ruby = ruby::ruby_glyphs(text);
    let mut drop = vec![true; text.glyphs.len()];
    for &g in glyphs {
        if let Some(d) = drop.get_mut(g) {
            *d = ruby.get(g).copied().unwrap_or(false);
        }
    }
    paragraph_passages(page, &ruby::without(text, &drop))
}

/// Passages of plain text (a column selection, the whole text), as given.
pub fn text_passages(page: usize, text: &str) -> Vec<Passage> {
    split(text).into_iter().map(|text| Passage { page, text }).collect()
}

fn paragraph_passages(page: usize, text: &PageText) -> Vec<Passage> {
    text.paragraphs().into_iter().flat_map(|p| split(&p.text)).map(|text| Passage { page, text }).collect()
}

/// The passages of `pages` (0-based, in order) of a document, made one page at a time as they are
/// asked for. A page that cannot be read is skipped; the total is capped at [`MAX_CHARS`].
pub struct DocumentPassages {
    exporter: Exporter,
    pages: VecDeque<usize>,
    queue: VecDeque<Passage>,
    chars: usize,
    /// Ruby glyphs left out so far.
    pub ruby: usize,
    /// Pages that could not be read (0-based), with why.
    pub failed: Vec<(usize, String)>,
    /// The cap was reached: later text was not read.
    pub capped: bool,
}

impl DocumentPassages {
    pub fn new(src: ExportSource, pages: &[usize]) -> DocumentPassages {
        let n = src.pages;
        DocumentPassages {
            exporter: Exporter::from_source(src),
            pages: pages.iter().copied().filter(|&p| p < n).collect(),
            queue: VecDeque::new(),
            chars: 0,
            ruby: 0,
            failed: Vec::new(),
            capped: false,
        }
    }
}

impl Iterator for DocumentPassages {
    type Item = Passage;

    fn next(&mut self) -> Option<Passage> {
        loop {
            if let Some(p) = self.queue.pop_front() {
                let n = p.text.chars().count();
                if self.chars.saturating_add(n) > MAX_CHARS {
                    self.capped = true;
                    self.queue.clear();
                    self.pages.clear();
                    return None;
                }
                self.chars += n;
                return Some(p);
            }
            let page = self.pages.pop_front()?;
            match self.exporter.page_text(page) {
                Ok(text) => {
                    let (passages, ruby) = page_passages(page, &text);
                    self.ruby = self.ruby.saturating_add(ruby);
                    self.queue.extend(passages);
                }
                Err(e) => self.failed.push((page, e)),
            }
        }
    }
}

/// Speak `passages` into one WAV file. `progress(done, page)` is called before each passage;
/// returning `false` stops, and what was spoken so far is returned. `Ok(None)`: nothing to say.
pub fn synthesize_wav(
    passages: &mut dyn Iterator<Item = Passage>,
    options: &SpeechOptions,
    progress: &mut dyn FnMut(usize, usize) -> bool,
) -> Result<Option<Vec<u8>>, String> {
    let options = options.clone().checked()?;
    synthesize_with(passages, &options, progress)
}

#[cfg(windows)]
fn synthesize_with(
    passages: &mut dyn Iterator<Item = Passage>,
    options: &SpeechOptions,
    progress: &mut dyn FnMut(usize, usize) -> bool,
) -> Result<Option<Vec<u8>>, String> {
    let mut synth = speech::Synth::new(options)?;
    let mut joined = wav::Joiner::default();
    let never = || false;
    for (done, passage) in passages.enumerate() {
        if !progress(done, passage.page) {
            break;
        }
        let pending = synth.start(&passage.text)?;
        let Some(audio) = pending.wait(&never)? else { break };
        let Some(bytes) = audio.bytes(&never)? else { break };
        joined.push(&bytes)?;
    }
    // A voice named for a language it cannot speak answers with a file that has no samples.
    if joined.is_silent() {
        return Err("the voice made no sound from this text: choose a voice for its language".into());
    }
    joined.finish()
}

#[cfg(not(windows))]
fn synthesize_with(
    _: &mut dyn Iterator<Item = Passage>,
    _: &SpeechOptions,
    _: &mut dyn FnMut(usize, usize) -> bool,
) -> Result<Option<Vec<u8>>, String> {
    Err(UNSUPPORTED.into())
}

/// Where a [`Reader`] is.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadState {
    /// Making the audio of the next passage.
    Preparing,
    Speaking,
    Paused,
    /// Everything was read.
    Finished,
    /// Stopped by [`Reader::stop`].
    Stopped,
    Failed(String),
}

impl ReadState {
    /// Still reading (or paused).
    pub fn running(&self) -> bool {
        matches!(self, ReadState::Preparing | ReadState::Speaking | ReadState::Paused)
    }
}

/// What a [`Reader`] is doing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadStatus {
    pub state: ReadState,
    /// The page of the passage being read, 0-based.
    pub page: Option<usize>,
    /// The passage being read.
    pub text: String,
    /// Passages read so far.
    pub spoken: usize,
}

struct Shared {
    status: Mutex<ReadStatus>,
    paused: AtomicBool,
    stop: AtomicBool,
}

impl Shared {
    fn set(&self, f: impl FnOnce(&mut ReadStatus)) {
        let mut s = self.status.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        f(&mut s);
    }
}

/// Reads passages aloud on its own thread. Dropping it stops the reading.
pub struct Reader {
    shared: Arc<Shared>,
}

impl Reader {
    /// Start reading `passages` (made on the reader's thread, as it needs them). `wake` is
    /// called whenever the status changes, to redraw. An error when reading aloud cannot run
    /// here.
    pub fn start(passages: Box<dyn Iterator<Item = Passage> + Send>, options: SpeechOptions, wake: Box<dyn Fn() + Send>) -> Result<Reader, String> {
        let options = options.checked()?;
        if !supported() {
            return Err(UNSUPPORTED.into());
        }
        let shared = Arc::new(Shared {
            status: Mutex::new(ReadStatus { state: ReadState::Preparing, page: None, text: String::new(), spoken: 0 }),
            paused: AtomicBool::new(false),
            stop: AtomicBool::new(false),
        });
        let worker = shared.clone();
        std::thread::Builder::new()
            .name("pdfcraft-read-aloud".into())
            .spawn(move || {
                let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| play(passages, &options, &worker, &*wake)));
                let end = match run {
                    Ok(Ok(state)) => state,
                    Ok(Err(e)) => ReadState::Failed(e),
                    Err(_) => ReadState::Failed("reading aloud stopped unexpectedly".into()),
                };
                worker.set(|s| s.state = end);
                wake();
            })
            .map_err(|e| format!("could not start reading aloud: {e}"))?;
        Ok(Reader { shared })
    }

    pub fn status(&self) -> ReadStatus {
        self.shared.status.lock().unwrap_or_else(std::sync::PoisonError::into_inner).clone()
    }

    pub fn pause(&self) {
        self.shared.paused.store(true, Ordering::SeqCst);
    }

    pub fn resume(&self) {
        self.shared.paused.store(false, Ordering::SeqCst);
    }

    /// Pause when reading, resume when paused.
    pub fn toggle_pause(&self) {
        self.shared.paused.fetch_xor(true, Ordering::SeqCst);
    }

    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Ordering::SeqCst)
    }

    pub fn stop(&self) {
        self.shared.stop.store(true, Ordering::SeqCst);
    }
}

impl Drop for Reader {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The reader's thread: speak each passage, the next one's audio made while this one plays.
#[cfg(windows)]
fn play(
    mut passages: Box<dyn Iterator<Item = Passage> + Send>,
    options: &SpeechOptions,
    shared: &Shared,
    wake: &dyn Fn(),
) -> Result<ReadState, String> {
    use speech::PlayerState;
    use std::time::{Duration, Instant};
    let stopped = || shared.stop.load(Ordering::SeqCst);
    let mut synth = speech::Synth::new(options)?;
    let player = speech::Player::new()?;
    let mut start_next = |synth: &mut speech::Synth| -> Result<Option<(Passage, speech::Pending)>, String> {
        match passages.next() {
            Some(p) => {
                let pending = synth.start(&p.text)?;
                Ok(Some((p, pending)))
            }
            None => Ok(None),
        }
    };
    let mut next = start_next(&mut synth)?;
    while let Some((passage, pending)) = next.take() {
        shared.set(|s| {
            s.page = Some(passage.page);
            if s.state != ReadState::Paused {
                s.state = ReadState::Preparing;
            }
        });
        wake();
        let Some(audio) = pending.wait(&stopped)? else { return Ok(ReadState::Stopped) };
        drop(pending);
        // Hold a pause asked for while the audio was being made.
        while shared.paused.load(Ordering::SeqCst) {
            if stopped() {
                return Ok(ReadState::Stopped);
            }
            shared.set(|s| s.state = ReadState::Paused);
            std::thread::sleep(Duration::from_millis(40));
        }
        player.play(&audio)?;
        shared.set(|s| {
            s.state = ReadState::Speaking;
            s.text = passage.text.clone();
        });
        wake();
        next = start_next(&mut synth)?;
        let (mut started, mut held) = (false, false);
        let began = Instant::now();
        let mut playing_since: Option<Instant> = None;
        loop {
            std::thread::sleep(Duration::from_millis(40));
            if stopped() {
                let _ = player.pause();
                return Ok(ReadState::Stopped);
            }
            let want_pause = shared.paused.load(Ordering::SeqCst);
            if want_pause && !held {
                player.pause()?;
                held = true;
                shared.set(|s| s.state = ReadState::Paused);
                wake();
                continue;
            }
            if !want_pause && held {
                player.resume()?;
                held = false;
                playing_since = Some(Instant::now());
                shared.set(|s| s.state = ReadState::Speaking);
                wake();
                continue;
            }
            if held {
                continue;
            }
            let state = player.state()?;
            if state == PlayerState::Playing && !started {
                started = true;
                playing_since = Some(Instant::now());
            }
            let (position, length) = player.progress();
            // A short passage can end between two looks, never seen playing: its position says so.
            let ended = (started && matches!(state, PlayerState::Paused | PlayerState::Idle)) || (length > 0.0 && position >= length);
            if ended {
                break;
            }
            if !started && began.elapsed() > Duration::from_secs(20) {
                return Err("the audio did not start playing".into());
            }
            // A player that never says it ended: give it its length and a margin.
            if let Some(since) = playing_since
                && length > 0.0
                && since.elapsed().as_secs_f64() > length + 30.0
            {
                break;
            }
        }
        shared.set(|s| s.spoken += 1);
    }
    Ok(ReadState::Finished)
}

#[cfg(not(windows))]
fn play(_: Box<dyn Iterator<Item = Passage> + Send>, _: &SpeechOptions, _: &Shared, _: &dyn Fn()) -> Result<ReadState, String> {
    Err(UNSUPPORTED.into())
}
