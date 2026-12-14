//! The Windows speech voices (`Windows.Media.SpeechSynthesis`) and audio playback
//! (`Windows.Media.Playback`), through the `windows` crate's safe projections only. Other
//! platforms get the same functions, which say that reading aloud needs Windows.

#[cfg(windows)]
use super::SpeechOptions;
use super::VoiceInfo;

/// What reading aloud says where it cannot run.
pub const UNSUPPORTED: &str = "Read Out Loud needs Windows: it speaks with the Windows speech voices";

/// The longest one passage's synthesis may take (the OS needs well under a second for one).
#[cfg(windows)]
const SYNTH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);
/// The most audio one passage may make (a passage is a few hundred characters: a few seconds).
#[cfg(windows)]
const MAX_PASSAGE_AUDIO: u64 = 64 << 20;
/// The most voices listed.
#[cfg(windows)]
const MAX_VOICES: usize = 256;

/// What reading Japanese says with no Japanese voice. The other voices make no sound from it, so
/// going on would leave a silent recording that looks like a success.
#[cfg(windows)]
const NO_JAPANESE_VOICE: &str = "Windows has no Japanese speech voice: add one in Settings ▸ Time & language ▸ Speech";

/// Whether `text` is mostly Japanese (kana and kanji), so a Japanese voice should read it.
pub fn japanese(text: &str) -> bool {
    let (mut ja, mut other) = (0usize, 0usize);
    for c in text.chars().filter(|c| c.is_alphanumeric()) {
        if matches!(c, '\u{3040}'..='\u{30FF}' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' | '\u{FF66}'..='\u{FF9F}')
        {
            ja += 1;
        } else {
            other += 1;
        }
    }
    ja > 0 && ja >= other
}

#[cfg(windows)]
pub(super) use imp::*;

#[cfg(windows)]
mod imp {
    use super::{MAX_PASSAGE_AUDIO, MAX_VOICES, SYNTH_TIMEOUT, SpeechOptions, VoiceInfo};
    use windows::Media::Core::MediaSource;
    use windows::Media::Playback::{MediaPlaybackState, MediaPlayer};
    use windows::Media::SpeechSynthesis::{SpeechSynthesisStream, SpeechSynthesizer, VoiceGender, VoiceInformation};
    use windows::Storage::Streams::DataReader;
    use windows::core::HSTRING;

    fn fail(e: impl std::fmt::Display) -> String {
        format!("Windows speech: {e}")
    }

    fn info(v: &VoiceInformation) -> Result<VoiceInfo, String> {
        Ok(VoiceInfo {
            id: v.Id().map_err(fail)?.to_string(),
            name: v.DisplayName().map_err(fail)?.to_string(),
            language: v.Language().map_err(fail)?.to_string(),
            gender: if v.Gender().map_err(fail)? == VoiceGender::Female { "female" } else { "male" },
        })
    }

    fn all_voices() -> Result<Vec<VoiceInformation>, String> {
        Ok(SpeechSynthesizer::AllVoices().map_err(fail)?.into_iter().take(MAX_VOICES).collect())
    }

    /// The voices installed, in the system's order.
    pub fn voices() -> Result<Vec<VoiceInfo>, String> {
        all_voices()?.iter().map(info).collect()
    }

    /// The voice Windows reads with unless told otherwise.
    pub fn default_voice() -> Option<VoiceInfo> {
        SpeechSynthesizer::DefaultVoice().ok().and_then(|v| info(&v).ok())
    }

    /// Wait for an operation whose `status` is 0 while it runs, up to `timeout`; `stop` gives up
    /// early (`Ok(false)`).
    fn wait(status: impl Fn() -> Result<i32, String>, timeout: std::time::Duration, stop: &dyn Fn() -> bool) -> Result<bool, String> {
        let deadline = std::time::Instant::now() + timeout;
        while status()? == 0 {
            if stop() {
                return Ok(false);
            }
            if std::time::Instant::now() >= deadline {
                return Err(format!("the speech synthesiser did not answer within {} seconds", timeout.as_secs()));
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        Ok(true)
    }

    /// One passage being spoken into audio.
    pub struct Pending {
        poll: Box<dyn Fn() -> Result<Option<Audio>, String>>,
        cancel: Box<dyn Fn()>,
        started: std::time::Instant,
    }

    impl Pending {
        /// The audio once it is made; `None` while it is being made.
        pub fn poll(&self) -> Result<Option<Audio>, String> {
            if self.started.elapsed() > SYNTH_TIMEOUT {
                (self.cancel)();
                return Err(format!("the speech synthesiser did not answer within {} seconds", SYNTH_TIMEOUT.as_secs()));
            }
            (self.poll)()
        }

        /// Wait for the audio; `None` when `stop` said to give up.
        pub fn wait(&self, stop: &dyn Fn() -> bool) -> Result<Option<Audio>, String> {
            loop {
                if let Some(audio) = self.poll()? {
                    return Ok(Some(audio));
                }
                if stop() {
                    (self.cancel)();
                    return Ok(None);
                }
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        }
    }

    impl Drop for Pending {
        fn drop(&mut self) {
            (self.cancel)();
        }
    }

    /// A passage's audio: a WAV stream.
    pub struct Audio(SpeechSynthesisStream);

    impl Audio {
        /// The WAV file's bytes.
        pub fn bytes(&self, stop: &dyn Fn() -> bool) -> Result<Option<Vec<u8>>, String> {
            let size = self.0.Size().map_err(fail)?;
            if size > MAX_PASSAGE_AUDIO {
                return Err("one passage made more audio than PdfCraft accepts".into());
            }
            let count = u32::try_from(size).map_err(fail)?;
            let input = self.0.GetInputStreamAt(0).map_err(fail)?;
            let reader = DataReader::CreateDataReader(&input).map_err(fail)?;
            let load = reader.LoadAsync(count).map_err(fail)?;
            if !wait(|| load.Status().map(|s| s.0).map_err(fail), SYNTH_TIMEOUT, stop)? {
                let _ = load.Cancel();
                return Ok(None);
            }
            let loaded = load.GetResults().map_err(fail)?;
            let mut bytes = vec![0u8; usize::try_from(loaded.min(count)).map_err(fail)?];
            reader.ReadBytes(&mut bytes).map_err(fail)?;
            Ok(Some(bytes))
        }
    }

    /// A speech synthesiser set up with the options.
    pub struct Synth {
        synth: SpeechSynthesizer,
        voices: Vec<VoiceInformation>,
        /// The voice the options name; `None`: chosen for each passage's language.
        fixed: bool,
        /// The language of the voice now set (`ja-JP`, `en-US`, …).
        current: String,
    }

    impl Synth {
        pub fn new(options: &SpeechOptions) -> Result<Synth, String> {
            let synth = SpeechSynthesizer::new().map_err(fail)?;
            let o = synth.Options().map_err(fail)?;
            o.SetSpeakingRate(options.rate).map_err(fail)?;
            o.SetAudioPitch(options.pitch).map_err(fail)?;
            o.SetAudioVolume(options.volume).map_err(fail)?;
            let voices = all_voices()?;
            if voices.is_empty() {
                return Err("Windows has no speech voice installed: add one in Settings ▸ Time & language ▸ Speech".into());
            }
            let mut fixed = false;
            if let Some(id) = options.voice.as_deref().filter(|v| !v.is_empty()) {
                let found = voices
                    .iter()
                    .find(|v| v.Id().is_ok_and(|i| i == id) || v.DisplayName().is_ok_and(|n| n == id))
                    .ok_or_else(|| format!("there is no speech voice {id:?} on this computer: pick one of read_aloud_voices"))?;
                synth.SetVoice(found).map_err(fail)?;
                fixed = true;
            }
            let current = synth.Voice().and_then(|v| v.Language()).map(|l| l.to_string()).unwrap_or_default();
            Ok(Synth { synth, voices, fixed, current })
        }

        /// Pick a voice for `text`'s language: a Japanese voice for Japanese text, the default
        /// voice otherwise. A voice the options name stays.
        fn choose(&mut self, text: &str) -> Result<(), String> {
            if self.fixed {
                return Ok(());
            }
            let want_ja = super::japanese(text);
            if self.current.starts_with("ja") == want_ja {
                return Ok(());
            }
            let voice = if want_ja {
                let japanese = self.voices.iter().find(|v| v.Language().is_ok_and(|l| l.to_string().starts_with("ja")));
                japanese.ok_or(super::NO_JAPANESE_VOICE)?.clone()
            } else {
                SpeechSynthesizer::DefaultVoice().map_err(fail)?
            };
            self.synth.SetVoice(&voice).map_err(fail)?;
            self.current = voice.Language().map(|l| l.to_string()).unwrap_or_default();
            Ok(())
        }

        /// Start speaking `text` into audio.
        pub fn start(&mut self, text: &str) -> Result<Pending, String> {
            self.choose(text)?;
            let op = self.synth.SynthesizeTextToStreamAsync(&HSTRING::from(text)).map_err(fail)?;
            let op2 = op.clone();
            Ok(Pending {
                poll: Box::new(move || match op.Status().map_err(fail)?.0 {
                    0 => Ok(None),
                    1 => op.GetResults().map(|s| Some(Audio(s))).map_err(fail),
                    2 => Err("the speech synthesiser stopped".into()),
                    _ => Err(fail(op.ErrorCode().map(|c| c.message()).unwrap_or_default())),
                }),
                cancel: Box::new(move || {
                    if op2.Status().is_ok_and(|s| s.0 == 0) {
                        let _ = op2.Cancel();
                    }
                }),
                started: std::time::Instant::now(),
            })
        }
    }

    /// Where the player is.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum PlayerState {
        Loading,
        Playing,
        Paused,
        Idle,
    }

    /// Audio playback.
    pub struct Player(MediaPlayer);

    impl Player {
        pub fn new() -> Result<Player, String> {
            let p = MediaPlayer::new().map_err(fail)?;
            p.SetAutoPlay(false).map_err(fail)?;
            Ok(Player(p))
        }

        pub fn play(&self, audio: &Audio) -> Result<(), String> {
            let kind = audio.0.ContentType().map_err(fail)?;
            let source = MediaSource::CreateFromStream(&audio.0, &kind).map_err(fail)?;
            self.0.SetSource(&source).map_err(fail)?;
            self.0.Play().map_err(fail)
        }

        pub fn pause(&self) -> Result<(), String> {
            self.0.Pause().map_err(fail)
        }

        pub fn resume(&self) -> Result<(), String> {
            self.0.Play().map_err(fail)
        }

        pub fn state(&self) -> Result<PlayerState, String> {
            let s = self.0.PlaybackSession().and_then(|s| s.PlaybackState()).map_err(fail)?;
            Ok(match s {
                MediaPlaybackState::Opening | MediaPlaybackState::Buffering => PlayerState::Loading,
                MediaPlaybackState::Playing => PlayerState::Playing,
                MediaPlaybackState::Paused => PlayerState::Paused,
                _ => PlayerState::Idle,
            })
        }

        /// Position and length of what is playing, in seconds (0 while unknown).
        pub fn progress(&self) -> (f64, f64) {
            let Ok(session) = self.0.PlaybackSession() else { return (0.0, 0.0) };
            let secs = |t: windows::Foundation::TimeSpan| t.Duration as f64 / 1e7;
            (session.Position().map(secs).unwrap_or(0.0), session.NaturalDuration().map(secs).unwrap_or(0.0))
        }
    }

    impl Drop for Player {
        fn drop(&mut self) {
            let _ = self.0.Pause();
            let _ = self.0.Close();
        }
    }
}

#[cfg(not(windows))]
pub(super) fn voices() -> Result<Vec<VoiceInfo>, String> {
    Ok(Vec::new())
}

#[cfg(not(windows))]
pub(super) fn default_voice() -> Option<VoiceInfo> {
    None
}
