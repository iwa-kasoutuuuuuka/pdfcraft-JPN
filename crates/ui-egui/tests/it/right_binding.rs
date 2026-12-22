//! Right-edge binding (右綴じ): two-page spreads and the Organize grid run right to left.

use egui_kittest::{Harness, kittest::Queryable};
use pdfcraft_ui_egui::PdfCraftApp;
use pdfcraft_ui_egui::canvas::PageDisplay;

fn open(pages: usize) -> Harness<'static, PdfCraftApp> {
    let bytes = pdfcraft_engine::Session::new().create_blank(200.0, 300.0, pages).expect("blank pages");
    let mut h = Harness::builder().with_size(egui::vec2(1400.0, 900.0)).build_eframe(move |cc| {
        crate::support::install_runtime(&cc.egui_ctx);
        let mut app = crate::control::new_app();
        app.set_option(&egui::Context::default(), "language", "en").expect("language");
        app.open_bytes(&egui::Context::default(), "book.pdf", None, bytes.as_ref().clone()).expect("opens");
        app
    });
    h.run_steps(4);
    h
}

fn page(h: &Harness<'static, PdfCraftApp>, n: usize) -> egui::Rect {
    h.state().views[0].page_screen_rect(n).expect("the page is on screen")
}

#[test]
fn right_bound_spreads_put_the_first_page_on_the_right_and_the_cover_on_the_left() {
    let mut h = open(5);
    h.state_mut().views[0].view.display = PageDisplay::TwoUp;
    h.run_steps(4);
    let (first, second) = (page(&h, 0), page(&h, 1));
    assert!(first.right() < second.left(), "left-bound: page 1 on the left");

    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, "view.layout.right_to_left");
    h.run_steps(4);
    let (a, b) = (page(&h, 0), page(&h, 1));
    assert!(b.right() < a.left(), "right-bound: page 1 {a:?} on the right of page 2 {b:?}");
    assert!((a.top() - b.top()).abs() < 1.0, "side by side");

    h.state_mut().views[0].view.cover = true;
    h.run_steps(4);
    let viewport = h.state().views[0].viewport_rect();
    let cover = page(&h, 0);
    assert!(cover.right() < viewport.center().x + 1.0, "the cover {cover:?} sits left of the middle of {viewport:?}");
    let (b, c) = (page(&h, 1), page(&h, 2));
    assert!(c.right() < b.left() && b.top() > cover.bottom(), "then pairs, right to left");

    // Back to left binding: the cover returns to the right.
    h.state_mut().run_command(&ctx, "view.layout.right_to_left");
    h.run_steps(4);
    assert!(page(&h, 0).left() > h.state().views[0].viewport_rect().center().x - 1.0);
}

#[test]
fn right_binding_leaves_single_pages_where_they_are() {
    let mut h = open(3);
    let before = page(&h, 0);
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, "view.layout.right_to_left");
    h.run_steps(4);
    assert_eq!(page(&h, 0), before);
}

#[test]
fn right_bound_documents_order_the_organize_grid_right_to_left() {
    let thumbnail = |h: &Harness<'static, PdfCraftApp>, n: usize| {
        use egui_kittest::kittest::NodeT;
        h.get_all_by_label_contains(&format!("Page {n}"))
            .find(|node| node.accesskit_node().role() == egui::accesskit::Role::ListItem)
            .expect("a thumbnail")
            .rect()
    };
    let mut h = open(4);
    h.state_mut().set_option(&egui::Context::default(), "organize", "on").expect("organize");
    h.run_steps(4);
    assert!(thumbnail(&h, 1).left() < thumbnail(&h, 2).left(), "left-bound grid");
    let ctx = h.ctx.clone();
    h.state_mut().run_command(&ctx, "view.layout.right_to_left");
    h.run_steps(4);
    let (one, two) = (thumbnail(&h, 1), thumbnail(&h, 2));
    assert!(one.left() > two.left(), "right-bound grid: page 1 {one:?} on the right of page 2 {two:?}");
}
