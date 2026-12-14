//! Joining the WAV files the speech synthesiser makes, one per passage, into one file.
//!
//! Only the RIFF/WAVE layout is read: the `fmt ` chunk (kept as it is) and the `data` chunk (the
//! samples). Every piece must have the same format. Other chunks are left out.

/// The largest file [`join`] makes.
pub const MAX_BYTES: usize = 1 << 30;

/// The `fmt ` chunk's body and the samples of one WAV file.
pub fn parse(wav: &[u8]) -> Result<(&[u8], &[u8]), String> {
    let bad = |why: &str| format!("the speech synthesiser's audio is not a WAV file the way PdfCraft reads it ({why})");
    if wav.get(0..4) != Some(b"RIFF") || wav.get(8..12) != Some(b"WAVE") {
        return Err(bad("no RIFF/WAVE header"));
    }
    let (mut fmt, mut data) = (None, None);
    let mut at = 12usize;
    while let Some(head) = wav.get(at..at.saturating_add(8)) {
        let id = head.get(0..4).unwrap_or_default();
        let size = head.get(4..8).and_then(|b| <[u8; 4]>::try_from(b).ok()).map_or(0, u32::from_le_bytes);
        let start = at.saturating_add(8);
        // A data chunk the writer could not size (streamed) runs to the end of the file.
        let end = start.saturating_add(usize::try_from(size).unwrap_or(usize::MAX)).min(wav.len());
        let body = wav.get(start..end).unwrap_or_default();
        match id {
            b"fmt " => fmt = Some(body),
            b"data" => data = Some(body),
            _ => {}
        }
        // Chunks are padded to an even length.
        at = end.saturating_add(end % 2);
        if end >= wav.len() {
            break;
        }
    }
    match (fmt, data) {
        (Some(f), Some(d)) if f.len() >= 16 => Ok((f, d)),
        (Some(f), None) if f.len() >= 16 => Err(bad("no data chunk")),
        _ => Err(bad("no format chunk")),
    }
}

/// One WAV file of `fmt` and the samples `data`.
pub fn write(fmt: &[u8], data: &[u8]) -> Result<Vec<u8>, String> {
    let too_long = || "the recording is too long for one WAV file: read fewer pages at a time".to_string();
    let pad = data.len() % 2;
    let total = 4usize.checked_add(8 + fmt.len()).and_then(|n| n.checked_add(8 + data.len() + pad)).ok_or_else(too_long)?;
    if total.saturating_add(8) > MAX_BYTES {
        return Err(too_long());
    }
    let size = |n: usize| u32::try_from(n).map(u32::to_le_bytes).map_err(|_| too_long());
    let mut out = Vec::with_capacity(total + 8);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&size(total)?);
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&size(fmt.len())?);
    out.extend_from_slice(fmt);
    if fmt.len() % 2 == 1 {
        out.push(0);
    }
    out.extend_from_slice(b"data");
    out.extend_from_slice(&size(data.len())?);
    out.extend_from_slice(data);
    if pad == 1 {
        out.push(0);
    }
    Ok(out)
}

/// Several WAV files of one format as one, their samples one after another.
#[derive(Default)]
pub struct Joiner {
    fmt: Option<Vec<u8>>,
    data: Vec<u8>,
}

impl Joiner {
    pub fn push(&mut self, wav: &[u8]) -> Result<(), String> {
        let (fmt, data) = parse(wav)?;
        match &self.fmt {
            Some(f) if f.as_slice() != fmt => return Err("the passages were spoken in different audio formats and cannot be joined".into()),
            Some(_) => {}
            None => self.fmt = Some(fmt.to_vec()),
        }
        if self.data.len().saturating_add(data.len()) > MAX_BYTES - 64 {
            return Err("the recording is too long for one WAV file: read fewer pages at a time".into());
        }
        self.data.extend_from_slice(data);
        Ok(())
    }

    /// How many bytes of samples so far.
    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.fmt.is_none()
    }

    /// Whether what was pushed has no samples at all: it would play as nothing.
    pub fn is_silent(&self) -> bool {
        self.fmt.is_some() && self.data.is_empty()
    }

    /// The joined file; `None` when nothing was pushed.
    pub fn finish(self) -> Result<Option<Vec<u8>>, String> {
        match self.fmt {
            Some(fmt) => write(&fmt, &self.data).map(Some),
            None => Ok(None),
        }
    }
}

/// How long `data` plays for, in seconds, by the format `fmt` (its byte rate).
pub fn seconds(fmt: &[u8], data: usize) -> f64 {
    let rate = fmt.get(8..12).and_then(|b| <[u8; 4]>::try_from(b).ok()).map_or(0, u32::from_le_bytes);
    if rate == 0 { 0.0 } else { data as f64 / f64::from(rate) }
}
