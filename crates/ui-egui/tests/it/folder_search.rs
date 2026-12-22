//! Edit ▸ Search a folder in the real shell (egui_kittest): the search runs, lists its matches by
//! file, and clicking one opens that file at the page of the match.

use crate::support::AppHarness as _;
use egui_kittest::Harness;
use egui_kittest::kittest::Queryable;
use pdfcraft_engine::Session;
use pdfcraft_ui_egui::Dialog;

fn temp(name: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(format!("pdfcraft-ui-folder-search-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn search_a_folder_lists_matches_and_a_click_opens_the_page() {
    let dir = temp("open");
    std::fs::create_dir_all(dir.join("sub")).unwrap();
    // Enough lines to run onto a second page; the word is on the last line.
    let mut long = (1..=150).map(|i| format!("Line {i} of filler text")).collect::<Vec<_>>().join("\n");
    long.push_str("\nThe ZEBRA invoice is here");
    let s = Session::new();
    std::fs::write(dir.join("sub").join("long.pdf"), s.create_from_text("t", &long).unwrap().as_slice()).unwrap();
    std::fs::write(dir.join("other.pdf"), s.create_from_text("t", "Nothing to see").unwrap().as_slice()).unwrap();
    std::fs::write(dir.join("broken.pdf"), b"%PDF-1.4 truncated").unwrap();
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(|cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::support::test_app(crate::support::host());
        app.set_option(&cc.egui_ctx, "language", "en").unwrap();
        app.run_inline = true;
        app
    });
    h.run_steps(2);
    assert!(h.execute("edit.search_folder"));
    h.run_steps(2);
    assert!(matches!(h.state().dialog, Some(Dialog::SearchFolder)), "{:?}", h.state().dialog);
    // A full-width query finds the plain one: Japanese variants are ignored by default.
    let s = &mut h.state_mut().folder_search;
    s.folder = Some(dir.clone());
    s.query = "ｚｅｂｒａ".into();
    h.state_mut().start_folder_search();
    h.run_steps(3);
    assert!(h.state().folder_search.run.is_none(), "finished");
    let report = h.state().folder_search.report.clone().unwrap().unwrap();
    assert_eq!((report.hits.len(), report.searched, report.failed), (1, 2, 1), "{report:?}");
    let page = report.hits[0].page;
    assert!(page >= 1, "the match is past the first page: {report:?}");
    h.get_by_label_contains("Matches: 1 · files with matches: 1");
    h.get_by_label_contains("ZEBRA").click();
    crate::support::wait_until(&mut h, "the file to open", |app| !app.views.is_empty());
    h.run_steps(4);
    assert!(h.state().dialog.is_none(), "a click closes the dialog");
    assert_eq!(h.state().views.len(), 1, "the file opened");
    let i = h.state().active.unwrap();
    assert_eq!(h.state().views[i].current(), page, "at the page of the match");
    // The results stay for the next time the dialog opens.
    assert!(h.state().folder_search.report.is_some());
}
