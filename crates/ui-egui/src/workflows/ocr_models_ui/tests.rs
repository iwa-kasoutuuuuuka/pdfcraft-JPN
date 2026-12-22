#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::sync::atomic::AtomicUsize;

use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::ocr::ppocr_install::ModelFile;

use super::*;

/// Stays in the middle of the first file until cancelled, or fails at once.
struct Fake {
    asked: Arc<AtomicUsize>,
    fails: bool,
}

impl Fetch for Fake {
    fn fetch(&self, file: &ModelFile, dest: &Path, progress: &mut dyn FnMut(u64) -> bool) -> Result<(), String> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        if self.fails {
            return Err("the disk is full".into());
        }
        std::fs::write(dest, b"part").unwrap();
        let until = Instant::now() + Duration::from_secs(30);
        while progress(file.size / 2) && Instant::now() < until {
            std::thread::sleep(Duration::from_millis(5));
        }
        Err("stopped".into())
    }
}

/// Preferences, where the models are not installed, with `fake` for the network.
fn harness(root: &Path, fails: bool) -> (Harness<'static, PdfCraftApp>, Arc<AtomicUsize>) {
    let (made, asked) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (count, seen, root) = (made.clone(), asked, root.to_path_buf());
    let mut h = Harness::builder().with_size(egui::vec2(1000.0, 3200.0)).build_eframe(move |cc| {
        PdfCraftApp::install_runtime(&cc.egui_ctx);
        let ctx = cc.egui_ctx.clone();
        let mut app = PdfCraftApp::for_unit_tests();
        app.set_option(&ctx, "language", "en").unwrap();
        app.set_option(&ctx, "dialog", "preferences").unwrap();
        app.ocr_models.installed = Some(false);
        app.ocr_models.root = Some(root);
        app.ocr_models.make_fetch = Some(Arc::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
            Ok(Arc::new(Fake { asked: seen.clone(), fails }) as Arc<dyn Fetch>)
        }));
        app
    });
    h.run_steps(6);
    (h, made)
}

/// Text recognition is the last card of the window, below what it shows at first: scroll to the
/// button, then press it.
fn press_download(h: &mut Harness<'static, PdfCraftApp>) {
    // The wheel, over the window's middle.
    h.hover_at(egui::pos2(500.0, 1600.0));
    h.run_steps(1);
    h.event(egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Point,
        delta: egui::vec2(0.0, -10_000.0),
        phase: egui::TouchPhase::Move,
        modifiers: egui::Modifiers::NONE,
        source: egui::MouseWheelSource::Unknown,
    });
    h.run_steps(30);
    let b = h.get_by_label("Download PP-OCRv5 (177.6 MB)");
    b.click();
    h.run_steps(2);
}

fn wait(h: &mut Harness<'static, PdfCraftApp>, done: impl Fn(&PdfCraftApp) -> bool) {
    let until = Instant::now() + Duration::from_secs(20);
    while !done(h.state()) {
        assert!(Instant::now() < until, "nothing happened");
        std::thread::sleep(Duration::from_millis(10));
        h.run_steps(1);
    }
    h.run_steps(2);
}

fn empty_but_for_the_lock(root: &Path) -> bool {
    std::fs::read_dir(root).unwrap().all(|e| e.unwrap().file_name().to_string_lossy().ends_with(".lock"))
}

/// Opening Preferences makes no fetcher and touches no folder: what would be fetched, from
/// where, its size and its licence are on screen first. The button starts one download, and
/// Cancel ends it with nothing saved.
#[test]
fn nothing_is_fetched_before_the_button_and_cancel_saves_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("Models");
    let (mut h, made) = harness(&root, false);
    for f in ppocr_install::files() {
        h.get_by_label_contains(&f.url);
    }
    h.get_by_label_contains("177.6 MB. Licence: Apache-2.0");
    h.get_by_label_contains("Nothing is downloaded until you press the button");
    assert!(h.query_by_label_contains("Use the GPU").is_none(), "no GPU setting for an engine that is not there");
    h.run_steps(20);
    assert_eq!(made.load(Ordering::SeqCst), 0, "a fetcher was made without the button");
    assert!(!root.exists(), "a folder was made without the button");

    press_download(&mut h);
    assert!(h.state().ocr_models.running());
    wait(&mut h, |app| app.ocr_models.run.as_ref().is_some_and(|r| r.state.lock().unwrap().done > 0));
    h.get_by_label_contains("Downloading: 44.1 of 177.6 MB");
    assert!(h.query_by_label("Download PP-OCRv5 (177.6 MB)").is_none(), "a second download can't be started");
    h.get_by_label("Cancel download").click();
    wait(&mut h, |app| !app.ocr_models.running());
    let ctx = h.ctx.clone();
    let toast = crate::notices::texts(h.state_mut(), &ctx).join("\n");
    assert!(toast.contains("cancelled"), "{toast}");
    assert!(empty_but_for_the_lock(&root));
    assert_eq!(made.load(Ordering::SeqCst), 1);
    h.get_by_label("Download PP-OCRv5 (177.6 MB)");
}

/// A failure says why where the button is, and the button is there to try again.
#[test]
fn a_failed_download_says_why_and_can_be_tried_again() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, made) = harness(dir.path(), true);
    for n in 1..=2 {
        press_download(&mut h);
        wait(&mut h, |app| !app.ocr_models.running());
        assert_eq!(made.load(Ordering::SeqCst), n);
        let error = h.state().ocr_models.error.clone().unwrap_or_default();
        assert!(error.contains("the disk is full"), "{error}");
        assert!(empty_but_for_the_lock(dir.path()));
    }
}

/// Where the models are installed, the card is the GPU setting and nothing offers a download.
#[test]
fn installed_models_show_the_gpu_setting_instead() {
    let dir = tempfile::tempdir().unwrap();
    let (mut h, made) = harness(dir.path(), false);
    h.state_mut().ocr_models.installed = Some(true);
    h.run_steps(3);
    h.get_by_label("Use the GPU to speed up PP-OCRv5");
    assert!(h.query_by_label_contains("Download PP-OCRv5").is_none());
    assert_eq!(made.load(Ordering::SeqCst), 0);
}
