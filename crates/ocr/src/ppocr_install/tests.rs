#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::mpsc;

use super::*;

fn sha(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect()
}

const NAMES: [&str; 4] = [PPOCR_DETECTION_MODEL, PPOCR_RECOGNITION_MODEL, PPOCR_DICTIONARY, PPOCR_FAST_DETECTION_MODEL];
const CONTENTS: [&[u8]; 4] = [b"the detector", b"the recogniser, longer", b"dict", b"the fast detector"];
const NOTHING: [&str; 0] = [];

fn small_files() -> Vec<ModelFile> {
    NAMES
        .iter()
        .zip(CONTENTS)
        .map(|(n, c)| ModelFile { name: (*n).into(), url: format!("https://example.invalid/{n}"), size: c.len() as u64, sha256: sha(c) })
        .collect()
}

/// Writes each file's bytes, or what it is told to, and counts what it was asked for.
#[derive(Default)]
struct Fake {
    asked: AtomicUsize,
    /// File `.0` gets bytes `.1` instead of its own.
    wrong: Option<(usize, &'static [u8])>,
    /// File `.0` gets this many of its bytes and then an error.
    fails: Option<(usize, usize)>,
}

impl Fetch for Fake {
    fn fetch(&self, file: &ModelFile, dest: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<(), String> {
        self.asked.fetch_add(1, SeqCst);
        let i = NAMES.iter().position(|n| *n == file.name).unwrap();
        let bytes = self.wrong.filter(|w| w.0 == i).map_or(CONTENTS[i], |w| w.1);
        if let Some((_, some)) = self.fails.filter(|f| f.0 == i) {
            std::fs::write(dest, &bytes[..some]).unwrap();
            return Err("No space left on device".into());
        }
        std::fs::write(dest, bytes).unwrap();
        if progress(bytes.len() as u64) { Ok(()) } else { Err("stopped".into()) }
    }
}

/// What is in `root`, apart from the lock file (which stays).
fn left(root: &Path) -> Vec<String> {
    let mut names: Vec<String> =
        std::fs::read_dir(root).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).filter(|n| n != LOCK).collect();
    names.sort();
    names
}

fn assert_installed(root: &Path) {
    assert_eq!(left(root), [SET]);
    let dir = installed_dir(root);
    for (n, c) in NAMES.iter().zip(CONTENTS) {
        assert_eq!(std::fs::read(dir.join(n)).unwrap(), c);
    }
    assert!(crate::ppocr::PpOcrModels::in_dir(&dir).is_some());
    let credits = std::fs::read_to_string(dir.join("ATTRIBUTION.txt")).unwrap();
    assert!(credits.contains(LICENCE) && credits.contains(AUTHOR) && credits.contains(PPOCR_DETECTION_MODEL), "{credits}");
}

/// The addresses and hashes are the ones in ATTRIBUTION.toml, each address is HTTPS and names a
/// commit, and the sizes add up to what the screen says.
#[test]
fn the_files_are_the_attributed_ones_pinned_to_a_commit() {
    let toml = std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../ATTRIBUTION.toml")).unwrap();
    let blocks: Vec<&str> = toml.split("[[fetched]]").collect();
    for f in files() {
        let named = format!("file = \"{}\"", f.name);
        let block = blocks.iter().find(|b| b.contains(&named)).unwrap_or_else(|| panic!("{} is not attributed", f.name));
        for line in [
            format!("\nurl = \"{}\"", f.url),
            format!("\nsha256 = \"{}\"", f.sha256),
            format!("\nlicence = \"{LICENCE}\""),
            format!("\nlicence_url = \"{LICENCE_URL}\""),
            format!("\nauthor = \"{AUTHOR}\""),
            "\noptional = true".to_string(),
        ] {
            assert!(block.contains(&line), "{}: ATTRIBUTION.toml does not say {line}", f.name);
        }
        let rest = f.url.strip_prefix("https://huggingface.co/PaddlePaddle/").unwrap();
        let commit = rest.split("/resolve/").nth(1).and_then(|r| r.split('/').next()).unwrap();
        assert!(commit.len() == 40 && commit.bytes().all(|b| b.is_ascii_hexdigit()), "{commit} is not a commit");
    }
    assert_eq!(total_size(&files()), 177_594_681);
}

#[test]
fn all_of_them_are_installed_and_not_fetched_again() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("not yet").join("there");
    let fake = Fake::default();
    let mut seen = Vec::new();
    let mut note = |done, total| {
        seen.push((done, total));
        true
    };
    assert_eq!(install(&root, &small_files(), &fake, &mut note).unwrap(), installed_dir(&root));
    assert_installed(&root);
    let total = total_size(&small_files());
    assert!(seen.windows(2).all(|w| w[0].0 <= w[1].0) && seen.iter().all(|s| s.1 == total), "{seen:?}");
    assert_eq!(seen.last(), Some(&(total, total)));
    install(&root, &small_files(), &fake, &mut |_, _| true).unwrap();
    assert_eq!(fake.asked.load(SeqCst), 4, "intact files are not fetched again");
}

/// A set installed before the mobile detector was added gets only that file: the others are
/// intact, so they are reused and not fetched again. A damaged one is fetched again.
#[test]
fn a_set_missing_a_file_gets_only_what_it_lacks() {
    let dir = tempfile::tempdir().unwrap();
    let old = small_files()[..3].to_vec();
    install(dir.path(), &old, &Fake::default(), &mut |_, _| true).unwrap();
    let models = crate::ppocr::PpOcrModels::in_dir(&installed_dir(dir.path())).unwrap();
    assert_eq!(models.fast_detection, None, "the old set has no mobile detector and still loads");
    let fake = Fake::default();
    install(dir.path(), &small_files(), &fake, &mut |_, _| true).unwrap();
    assert_eq!(fake.asked.load(SeqCst), 1, "only the missing file is fetched");
    assert_installed(dir.path());
    std::fs::write(installed_dir(dir.path()).join(PPOCR_RECOGNITION_MODEL), b"damaged").unwrap();
    let fake = Fake::default();
    install(dir.path(), &small_files(), &fake, &mut |_, _| true).unwrap();
    assert_eq!(fake.asked.load(SeqCst), 1, "only the damaged file is fetched");
    assert_installed(dir.path());
}

/// A fetcher that says it worked is not believed: a file of the wrong bytes (of the right
/// length, shorter or longer) is discarded with everything else, whichever file it is.
#[test]
fn a_file_with_the_wrong_hash_or_size_installs_nothing() {
    let cases: [(usize, &'static [u8]); 4] = [(0, b"the detectoR"), (1, b"short"), (2, b"dictionary, but longer"), (2, b"")];
    for (i, bytes) in cases {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake { wrong: Some((i, bytes)), ..Default::default() };
        let e = install(dir.path(), &small_files(), &fake, &mut |_, _| true).unwrap_err();
        assert_eq!(e, InstallError::Mismatch(NAMES[i].into()));
        assert_eq!(left(dir.path()), NOTHING, "file {i}");
    }
}

/// A full disk or a lost connection part-way through any file leaves nothing, and trying again
/// works.
#[test]
fn a_failure_part_way_leaves_nothing_and_can_be_tried_again() {
    for i in 0..NAMES.len() {
        let dir = tempfile::tempdir().unwrap();
        let fake = Fake { fails: Some((i, 2)), ..Default::default() };
        let e = install(dir.path(), &small_files(), &fake, &mut |_, _| true).unwrap_err();
        assert!(matches!(&e, InstallError::Fetch(_, why) if why.contains("No space")), "{e:?}");
        assert_eq!(left(dir.path()), NOTHING, "file {i}");
        install(dir.path(), &small_files(), &Fake::default(), &mut |_, _| true).unwrap();
        assert_installed(dir.path());
    }
}

/// Cancelling at any moment there is to cancel leaves nothing.
#[test]
fn cancelling_at_any_moment_leaves_nothing() {
    let mut cancelled = 0;
    for stop_at in 0..20 {
        let dir = tempfile::tempdir().unwrap();
        let mut calls = 0;
        let r = install(dir.path(), &small_files(), &Fake::default(), &mut |_, _| {
            calls += 1;
            calls <= stop_at
        });
        match r {
            Ok(_) => assert_installed(dir.path()),
            Err(e) => {
                assert_eq!(e, InstallError::Cancelled, "at {stop_at}");
                assert_eq!(left(dir.path()), NOTHING, "at {stop_at}");
                cancelled += 1;
            }
        }
    }
    assert_eq!(cancelled, 2 * NAMES.len() + 1, "before and after each file, and before they are put in place");
}

/// What a process killed while downloading leaves is not taken for models, and the next install
/// clears it. The lock was the system's, so the file it leaves blocks nothing.
#[test]
fn what_a_killed_download_left_is_never_used_and_is_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let staging = dir.path().join(STAGING);
    std::fs::create_dir(&staging).unwrap();
    std::fs::write(staging.join(PPOCR_DETECTION_MODEL), b"half").unwrap();
    std::fs::write(staging.join("left.part"), b"more").unwrap();
    std::fs::write(dir.path().join(LOCK), b"").unwrap();
    assert!(crate::ppocr::PpOcrModels::in_dir(&installed_dir(dir.path())).is_none());
    install(dir.path(), &small_files(), &Fake::default(), &mut |_, _| true).unwrap();
    assert_installed(dir.path());
    // Killed between the two renames: the folder that was there comes back, and is kept when
    // it is intact.
    std::fs::rename(installed_dir(dir.path()), dir.path().join(REPLACED)).unwrap();
    let fake = Fake::default();
    install(dir.path(), &small_files(), &fake, &mut |_, _| true).unwrap();
    assert_installed(dir.path());
    assert_eq!(fake.asked.load(SeqCst), 0);
}

/// A damaged set is replaced whole by a good one; a failed try leaves it as it was.
#[test]
fn a_damaged_set_is_replaced_only_by_a_good_one() {
    let dir = tempfile::tempdir().unwrap();
    install(dir.path(), &small_files(), &Fake::default(), &mut |_, _| true).unwrap();
    let detector = installed_dir(dir.path()).join(PPOCR_DETECTION_MODEL);
    std::fs::write(&detector, b"damaged").unwrap();
    // The damaged file is the one fetched again, and the fetch fails.
    let fake = Fake { fails: Some((0, 1)), ..Default::default() };
    assert!(install(dir.path(), &small_files(), &fake, &mut |_, _| true).is_err());
    assert_eq!(std::fs::read(&detector).unwrap(), b"damaged");
    assert_eq!(left(dir.path()), [SET]);
    install(dir.path(), &small_files(), &Fake::default(), &mut |_, _| true).unwrap();
    assert_installed(dir.path());
}

/// Waits in the middle of the first file until told to go on.
struct Waits {
    started: Mutex<mpsc::Sender<()>>,
    go_on: Mutex<mpsc::Receiver<()>>,
    inner: Fake,
}

impl Fetch for Waits {
    fn fetch(&self, file: &ModelFile, dest: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<(), String> {
        if self.inner.asked.load(SeqCst) == 0 {
            std::fs::write(dest, b"part").unwrap();
            self.started.lock().unwrap().send(()).unwrap();
            self.go_on.lock().unwrap().recv_timeout(Duration::from_secs(30)).unwrap();
        }
        self.inner.fetch(file, dest, progress)
    }
}

/// While one install runs, another is refused at once and disturbs nothing; afterwards it finds
/// the models there.
#[test]
fn a_second_install_at_the_same_time_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let (started, has_started) = mpsc::channel();
    let (go, go_on) = mpsc::channel();
    let first = Waits { started: Mutex::new(started), go_on: Mutex::new(go_on), inner: Fake::default() };
    let second = Fake::default();
    std::thread::scope(|s| {
        let running = s.spawn(|| install(dir.path(), &small_files(), &first, &mut |_, _| true));
        has_started.recv_timeout(Duration::from_secs(30)).unwrap();
        let refused = install(dir.path(), &small_files(), &second, &mut |_, _| true);
        let staged = dir.path().join(STAGING).join(PPOCR_DETECTION_MODEL).is_file();
        go.send(()).unwrap();
        assert_eq!(refused, Err(InstallError::Busy));
        assert!(staged, "the refused install removed the other one's files");
        running.join().unwrap().unwrap();
    });
    assert_eq!((first.inner.asked.load(SeqCst), second.asked.load(SeqCst)), (4, 0));
    assert_installed(dir.path());
    install(dir.path(), &small_files(), &second, &mut |_, _| true).unwrap();
    assert_eq!(second.asked.load(SeqCst), 0);
}

/// A place nothing can be saved in is an error naming it, before anything is fetched.
#[test]
fn a_folder_that_cannot_be_made_is_an_error() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a file");
    std::fs::write(&file, b"x").unwrap();
    let fake = Fake::default();
    let e = install(&file, &small_files(), &fake, &mut |_, _| true).unwrap_err();
    assert!(matches!(&e, InstallError::Io(at, _) if at.contains("a file")), "{e:?}");
    assert_eq!(fake.asked.load(SeqCst), 0);
}
