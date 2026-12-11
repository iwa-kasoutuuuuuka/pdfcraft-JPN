//! Read Out Loud: `read_aloud_text` (what would be said), `read_aloud_voices` (the voices) and
//! `read_aloud_save` (the speech as a WAV file). Thin adapters over
//! [`pdfcraft_engine::read_aloud`], which carries the logic and its tests.

use pdfcraft_engine::read_aloud::{self, Passage, SpeechOptions};
use serde_json::{Value, json};

use crate::{Args, Automation, Result, ToolError, failed, write_atomic};

impl Automation {
    /// The passages of the call's pages (or of the `rect` on them), ruby left out, and how many
    /// ruby glyphs were. s_text: the text itself is handed out, so the document must allow
    /// copying; speech is for assistive use, which the permissions never forbid (ISO 32000-2 §7.6.4.2).
    fn read_aloud_passages(&mut self, a: &Args, as_text: bool) -> Result<(Vec<Passage>, usize)> {
        let doc = if as_text { self.doc_to_copy(a)? } else { self.doc(a)? };
        let (id, n) = (doc.id, doc.info.pages.len());
        let pages = match a.opt_ints("pages")? {
            Some(_) => self.pages(a, "pages")?,
            None => (0..n).collect(),
        };
        let rect = a.nums::<4>("rect")?.map(|r| r.map(|v| v as f32));
        let texts = self.page_texts(id, &pages)?;
        let (mut out, mut ruby, mut chars) = (Vec::new(), 0usize, 0usize);
        for (&page, text) in pages.iter().zip(texts) {
            let passages = match rect {
                Some(r) => read_aloud::glyph_passages(page, &text, &text.glyphs_in(r)),
                None => {
                    let (p, dropped) = read_aloud::page_passages(page, &text);
                    ruby = ruby.saturating_add(dropped);
                    p
                }
            };
            for p in passages {
                chars = chars.saturating_add(p.text.chars().count());
                if chars > read_aloud::MAX_CHARS {
                    return Err(ToolError::InvalidArgs(format!(
                        "the pages hold more than {} characters to read: ask for fewer pages",
                        read_aloud::MAX_CHARS
                    )));
                }
                out.push(p);
            }
        }
        Ok((out, ruby))
    }

    /// `read_aloud_text {doc, pages?, rect?}`.
    pub(crate) fn read_aloud_text(&mut self, a: &Args) -> Result<Value> {
        let (passages, ruby) = self.read_aloud_passages(a, true)?;
        let chars: usize = passages.iter().map(|p| p.text.chars().count()).sum();
        let list: Vec<Value> = passages.iter().map(|p| json!({ "page": p.page + 1, "text": p.text })).collect();
        Ok(json!({ "passages": list, "characters": chars, "ruby_left_out": ruby }))
    }

    /// `read_aloud_voices {}`.
    pub(crate) fn read_aloud_voices(&self) -> Result<Value> {
        let voice = |v: &read_aloud::VoiceInfo| json!({ "id": v.id, "name": v.name, "language": v.language, "gender": v.gender });
        let voices = read_aloud::voices().map_err(failed)?;
        let mut out = json!({
            "supported": read_aloud::supported(),
            "voices": voices.iter().map(voice).collect::<Vec<_>>(),
            "default": read_aloud::default_voice().as_ref().map(voice),
        });
        if !read_aloud::supported() {
            out["note"] = json!(read_aloud::UNSUPPORTED);
        } else if voices.is_empty() {
            out["note"] = json!("Windows has no speech voice installed: add one in Settings ▸ Time & language ▸ Speech");
        }
        Ok(out)
    }

    /// `read_aloud_save {doc, path, pages?, rect?, voice?, rate?, pitch?, volume?}`.
    pub(crate) fn read_aloud_save(&mut self, a: &Args) -> Result<Value> {
        let defaults = SpeechOptions::default();
        let options = SpeechOptions {
            voice: a.opt_str("voice")?.map(str::to_string),
            rate: a.opt_num("rate")?.unwrap_or(defaults.rate),
            pitch: a.opt_num("pitch")?.unwrap_or(defaults.pitch),
            volume: a.opt_num("volume")?.unwrap_or(defaults.volume),
        }
        .checked()
        .map_err(ToolError::InvalidArgs)?;
        let path = self.resolve(a.str("path")?, true)?;
        if !path.extension().and_then(std::ffi::OsStr::to_str).is_some_and(|e| e.eq_ignore_ascii_case("wav")) {
            return Err(ToolError::InvalidArgs("path must name a .wav file".into()));
        }
        if !read_aloud::supported() {
            return Err(failed(read_aloud::UNSUPPORTED));
        }
        let (passages, ruby) = self.read_aloud_passages(a, false)?;
        let count = passages.len();
        let wav = read_aloud::synthesize_wav(&mut passages.into_iter(), &options, &mut |_, _| true)
            .map_err(failed)?
            .ok_or_else(|| failed("there is no text to read on these pages (scanned pages need OCR first); nothing was written"))?;
        let (fmt, data) = read_aloud::wav::parse(&wav).map_err(failed)?;
        let seconds = read_aloud::wav::seconds(fmt, data.len());
        write_atomic(&path, &wav)?;
        Ok(json!({
            "path": path.to_string_lossy(),
            "bytes": wav.len(),
            "seconds": (seconds * 10.0).round() / 10.0,
            "passages": count,
            "ruby_left_out": ruby,
        }))
    }
}
