//! Installing the optional PP-OCRv5 models when the user asks for it (P4 of
//! docs/ocr-ppocr.ja.md: fetched on request, never packaged and never fetched by itself).
//!
//! This module knows no network: the program passes a [`Fetch`]. It decides which files
//! ([`files`], pinned to a commit and a SHA-256, as ATTRIBUTION.toml lists them), where they go
//! ([`user_dir`]), and that they arrive whole or not at all:
//!
//! - One install at a time, across processes, by an OS file lock. The system releases it when
//!   its holder ends, however it ends, so it is never stale.
//! - Everything is written to a staging folder beside the target. Each file's size and SHA-256
//!   are checked there, whatever the fetcher says it checked.
//! - One folder rename then installs them all. Until it, nothing looks like installed models.
//! - Files of the folder already there that are intact are reused, not fetched again: a set
//!   fetched before the mobile detector was added gets only that.
//!   A failure or a cancel removes the staging folder; what a killed process left in it is
//!   removed by the next install, and is never read.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use crate::ppocr::{
    PPOCR_DETECTION_MODEL, PPOCR_DETECTION_MODEL_SHA256, PPOCR_DICTIONARY, PPOCR_DICTIONARY_SHA256, PPOCR_FAST_DETECTION_MODEL,
    PPOCR_FAST_DETECTION_MODEL_SHA256, PPOCR_RECOGNITION_MODEL, PPOCR_RECOGNITION_MODEL_SHA256,
};

/// The licence of every file, as an SPDX identifier, and where its text is.
pub const LICENCE: &str = "Apache-2.0";
pub const LICENCE_URL: &str = "https://raw.githubusercontent.com/PaddlePaddle/PaddleOCR/dab3fe35379033fdcb2d0e9572fac0b36c9a9ebf/LICENSE";
/// Who made them.
pub const AUTHOR: &str = "The PaddlePaddle Authors (PaddleOCR)";

/// The folder the files are installed in, inside the models folder.
const SET: &str = "ppocrv5-server";
const STAGING: &str = ".ppocrv5-server.download";
const REPLACED: &str = ".ppocrv5-server.replaced";
const LOCK: &str = ".ppocrv5-server.lock";

/// One file to install.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelFile {
    pub name: String,
    pub url: String,
    pub size: u64,
    pub sha256: String,
}

/// The PP-OCRv5 files: the same URLs and hashes as ATTRIBUTION.toml (a test compares them), each
/// URL naming a commit, so what it serves cannot change. The mobile detector is what the CPU
/// searches pages with; the server one is what a GPU runs.
pub fn files() -> Vec<ModelFile> {
    let file = |name: &str, url: &str, size: u64, sha256: &str| ModelFile { name: name.into(), url: url.into(), size, sha256: sha256.into() };
    vec![
        file(
            PPOCR_DETECTION_MODEL,
            "https://huggingface.co/PaddlePaddle/PP-OCRv5_server_det_onnx/resolve/dcf248c4dcc064c6d030db241255f9e8fbc6733a/inference.onnx",
            88_116_791,
            PPOCR_DETECTION_MODEL_SHA256,
        ),
        file(
            PPOCR_RECOGNITION_MODEL,
            "https://huggingface.co/PaddlePaddle/PP-OCRv5_server_rec_onnx/resolve/b70df217f4fd99d14f970bad092cebe7d74cc4d1/inference.onnx",
            84_503_027,
            PPOCR_RECOGNITION_MODEL_SHA256,
        ),
        file(
            PPOCR_DICTIONARY,
            "https://huggingface.co/PaddlePaddle/PP-OCRv5_server_rec_onnx/resolve/b70df217f4fd99d14f970bad092cebe7d74cc4d1/inference.yml",
            148_345,
            PPOCR_DICTIONARY_SHA256,
        ),
        file(
            PPOCR_FAST_DETECTION_MODEL,
            "https://huggingface.co/PaddlePaddle/PP-OCRv5_mobile_det_onnx/resolve/e6f4fa85f00e168c862bc462aebca69eef9b3d3d/inference.onnx",
            4_826_518,
            PPOCR_FAST_DETECTION_MODEL_SHA256,
        ),
    ]
}

/// The bytes `files` come to.
pub fn total_size(files: &[ModelFile]) -> u64 {
    files.iter().fold(0u64, |a, f| a.saturating_add(f.size))
}

/// Why an install did not happen. None of them leaves part of a set where models are read.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum InstallError {
    #[error("the download was cancelled")]
    Cancelled,
    #[error("the models are already being downloaded, by this or another PdfCraft")]
    Busy,
    #[error("{0} could not be downloaded: {1}")]
    Fetch(String, String),
    #[error("{0} is not the expected file (its size or SHA-256 differs), so it was discarded")]
    Mismatch(String),
    #[error("the models could not be saved in {0}: {1}")]
    Io(String, String),
}

fn io(at: &Path) -> impl Fn(std::io::Error) -> InstallError + '_ {
    move |e| InstallError::Io(at.display().to_string(), e.to_string())
}

/// Gets one file's bytes into `dest`, a new file in a private folder. `progress` takes the bytes
/// of this file received so far and answers whether to go on; a fetcher told to stop returns an
/// error (which one does not matter: the installer knows it was cancelled).
pub trait Fetch: Send + Sync {
    fn fetch(&self, file: &ModelFile, dest: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<(), String>;

    /// Stop from another thread, also while it waits to reconnect and asks `progress` nothing.
    /// `progress` must answer no from then on too: that is how the installer knows.
    fn cancel(&self) {}
}

/// The folder downloaded models are kept in, when not the usual one ([`set_user_dir`]).
static USER_DIR: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Keep downloaded models in `dir` instead of the per-user folder (portable mode, whose whole
/// point is to write nothing there).
pub fn set_user_dir(dir: PathBuf) {
    *USER_DIR.lock().unwrap_or_else(|e| e.into_inner()) = Some(dir);
}

/// Where downloaded models are kept: the folder of [`set_user_dir`], else
/// `%LOCALAPPDATA%\PdfCraft\Models` (Windows), `~/Library/Application Support/PdfCraft/Models`
/// (macOS), or `$XDG_DATA_HOME/pdfcraft/models` / `~/.local/share/pdfcraft/models` (others).
pub fn user_dir() -> Option<PathBuf> {
    if let Some(dir) = USER_DIR.lock().unwrap_or_else(|e| e.into_inner()).clone() {
        return Some(dir);
    }
    // A relative path would depend on where the program was started.
    let env = |k: &str| std::env::var_os(k).map(PathBuf::from).filter(|p| p.is_absolute());
    if cfg!(target_os = "macos") {
        env("HOME").map(|h| h.join("Library/Application Support/PdfCraft/Models"))
    } else if cfg!(windows) {
        env("LOCALAPPDATA").map(|d| d.join("PdfCraft").join("Models"))
    } else {
        env("XDG_DATA_HOME").or_else(|| env("HOME").map(|h| h.join(".local/share"))).map(|d| d.join("pdfcraft/models"))
    }
}

/// The folder in `root` the files are installed in.
pub fn installed_dir(root: &Path) -> PathBuf {
    root.join(SET)
}

/// Whether the file at `path` is `file`, by size and then SHA-256. Reads it in pieces.
fn matches(path: &Path, file: &ModelFile) -> std::io::Result<bool> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path)?;
    if f.metadata()?.len() != file.size {
        return Ok(false);
    }
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(buf.get(..n).unwrap_or_default());
    }
    let hex: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
    Ok(hex.eq_ignore_ascii_case(&file.sha256))
}

/// Whether every one of `files` is in `dir`, whole.
fn complete(dir: &Path, files: &[ModelFile]) -> bool {
    files.iter().all(|f| matches(&dir.join(&f.name), f).unwrap_or(false))
}

/// Remove whatever is at `path` (a link itself, never what it points to). Nothing there is fine.
fn remove(path: &Path) -> std::io::Result<()> {
    let result = match std::fs::symlink_metadata(path) {
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        // On Windows a link to a folder is removed as a folder.
        Ok(_) => std::fs::remove_file(path).or_else(|_| std::fs::remove_dir(path)),
        Err(e) => Err(e),
    };
    match result {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        r => r,
    }
}

/// Rename a folder, trying again for a few seconds while Windows says it is busy (a virus
/// scanner reading the files just written).
fn rename(from: &Path, to: &Path) -> std::io::Result<()> {
    let mut wait = Duration::from_millis(50);
    loop {
        match std::fs::rename(from, to) {
            Err(e) if cfg!(windows) && matches!(e.raw_os_error(), Some(5 | 32)) && wait < Duration::from_secs(3) => {
                std::thread::sleep(wait);
                wait = wait.saturating_mul(2);
            }
            r => return r,
        }
    }
}

/// The staging folder, removed when the install ends without having renamed it.
struct Staging(PathBuf);

impl Drop for Staging {
    fn drop(&mut self) {
        // Left behind only if the system refuses; the next install tries again, and nothing
        // reads models from it.
        let _ = remove(&self.0);
    }
}

/// The credits kept beside the files.
fn credits(files: &[ModelFile]) -> String {
    let mut s = format!("PP-OCRv5 text recognition models, unmodified.\nBy {AUTHOR}.\nLicence: {LICENCE} ({LICENCE_URL})\n");
    for f in files {
        s.push_str(&format!("\n{}\n  from {}\n  SHA-256 {}\n", f.name, f.url, f.sha256));
    }
    s
}

/// Put the installed `file` at `existing` into the staging folder at `dest`, when it is intact:
/// a link where the system allows one, else a copy. False (and nothing at `dest`) otherwise.
fn reuse(existing: &Path, file: &ModelFile, dest: &Path) -> bool {
    if !matches(existing, file).unwrap_or(false) {
        return false;
    }
    // A link is the same file; a copy is checked again (the disk may have filled).
    if std::fs::hard_link(existing, dest).is_ok() || std::fs::copy(existing, dest).is_ok() && matches(dest, file).unwrap_or(false) {
        return true;
    }
    let _ = remove(dest);
    false
}

/// Install `files` in `root` with `fetch`, all of them or none, and return their folder. Files
/// already installed and intact are left alone, and nothing is fetched; when some are missing or
/// damaged, only those are fetched. `progress` takes the
/// bytes done of the total, and answers whether to go on.
pub fn install(root: &Path, files: &[ModelFile], fetch: &dyn Fetch, progress: &mut dyn FnMut(u64, u64) -> bool) -> Result<PathBuf, InstallError> {
    std::fs::create_dir_all(root).map_err(io(root))?;
    let lock_path = root.join(LOCK);
    let lock = std::fs::File::options().write(true).create(true).truncate(false).open(&lock_path).map_err(io(&lock_path))?;
    // Held until this returns. The file itself stays: removing it would let two installs in,
    // one holding the removed file and one a new one.
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return Err(InstallError::Busy),
        Err(std::fs::TryLockError::Error(e)) => return Err(io(&lock_path)(e)),
    }
    let target = installed_dir(root);
    let replaced = root.join(REPLACED);
    // A process killed between the two renames below left the previous folder aside.
    if std::fs::symlink_metadata(&target).is_err() && replaced.is_dir() {
        rename(&replaced, &target).map_err(io(&target))?;
    }
    // Declared after the lock, so it is cleaned up while the lock is still held.
    let staging = Staging(root.join(STAGING));
    remove(&staging.0).map_err(io(&staging.0))?;
    remove(&replaced).map_err(io(&replaced))?;
    let total = total_size(files);
    if complete(&target, files) {
        progress(total, total);
        return Ok(target);
    }
    std::fs::create_dir(&staging.0).map_err(io(&staging.0))?;
    let mut before = 0u64;
    for file in files {
        let dest = staging.0.join(&file.name);
        let mut go = progress(before, total);
        if !go {
            return Err(InstallError::Cancelled);
        }
        if reuse(&target.join(&file.name), file, &dest) {
            before = before.saturating_add(file.size);
            continue;
        }
        let fetched = fetch.fetch(file, &dest, &mut |done| {
            // A fetcher that asks again after it was told to stop is told again.
            go = go && progress(before.saturating_add(done.min(file.size)), total);
            go
        });
        // Stopped through [`Fetch::cancel`], it failed without having asked.
        if !go || fetched.is_err() && !progress(before, total) {
            return Err(InstallError::Cancelled);
        }
        fetched.map_err(|why| InstallError::Fetch(file.name.clone(), why))?;
        if !matches(&dest, file).map_err(io(&dest))? {
            return Err(InstallError::Mismatch(file.name.clone()));
        }
        std::fs::File::options().write(true).open(&dest).and_then(|f| f.sync_all()).map_err(io(&dest))?;
        before = before.saturating_add(file.size);
    }
    let note = staging.0.join("ATTRIBUTION.txt");
    std::fs::write(&note, credits(files)).map_err(io(&note))?;
    // The last moment to cancel: after this the models are installed.
    if !progress(total, total) {
        return Err(InstallError::Cancelled);
    }
    // What is there is not intact (checked above). It goes back if the new folder cannot take
    // its place.
    let had = std::fs::symlink_metadata(&target).is_ok();
    if had {
        rename(&target, &replaced).map_err(io(&target))?;
    }
    if let Err(e) = rename(&staging.0, &target) {
        if had {
            let _ = rename(&replaced, &target);
        }
        return Err(io(&target)(e));
    }
    let _ = remove(&replaced);
    Ok(target)
}

#[cfg(test)]
mod tests;
