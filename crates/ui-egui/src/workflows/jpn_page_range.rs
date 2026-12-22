//! pdfcraft-JPN: the page range row of the fork's own egui dialogs (blank pages, text and table
//! export). The framework's page range is a row of its parameter dialogs only.

use craft::pages::Subset;
use craft::ui::contract::{Bind, Entry, Show as _};
use craft::ui::pickers::Select;

use crate::dialogs::jpn_widgets as widgets;

/// Which pages a fork dialog acts on. Pages are 1-based.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRange {
    pub all: bool,
    pub from: usize,
    pub to: usize,
    pub subset: Subset,
}

impl Default for PageRange {
    /// From the first page to the last: `to` starts past any page count, and the range field
    /// shows (and clamps it to) the document's last page.
    fn default() -> Self {
        Self { all: true, from: 1, to: usize::MAX, subset: Subset::All }
    }
}

impl PageRange {
    /// The pages (0-based) the range selects in a document of `count` pages.
    pub fn pages(&self, count: usize) -> Vec<usize> {
        let (a, b) = if self.all { (1, count) } else { (self.from.max(1), self.to.min(count)) };
        (a..=b)
            .filter(|p| match self.subset {
                Subset::All => true,
                Subset::Even => p % 2 == 0,
                Subset::Odd => p % 2 == 1,
            })
            .map(|p| p - 1)
            .collect()
    }

    pub(crate) fn ui(&mut self, ui: &mut egui::Ui, count: usize) {
        ui.horizontal(|ui| {
            widgets::radio_value(ui, &mut self.all, true, tl!("All pages"));
            widgets::radio_value(ui, &mut self.all, false, tl!("Pages from"));
            ui.add_enabled(!self.all, egui::DragValue::new(&mut self.from).range(1..=count.max(1)));
            ui.label(tl!("to"));
            ui.add_enabled(!self.all, egui::DragValue::new(&mut self.to).range(1..=count.max(1)));
            ui.label(tl!("Subset"));
            const SUBSETS: [Subset; 3] = [Subset::All, Subset::Even, Subset::Odd];
            let entries = [
                Entry::new(0usize, tl!("All pages in range")),
                Entry::new(1usize, tl!("Even pages only")),
                Entry::new(2usize, tl!("Odd pages only")),
            ];
            let at = SUBSETS.iter().position(|s| *s == self.subset).unwrap_or(0);
            if let Some(chosen) = Select::new(tl!("Subset"), Bind::given(at), &entries).show(ui).value().and_then(|at| SUBSETS.get(*at)) {
                self.subset = *chosen;
            }
        });
    }
}
