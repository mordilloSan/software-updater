//! The History page: what was updated, when, and by what.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::glib;
use updates_core::dates::{nice_date, Moment};
use updates_core::history::{self, Run};

use crate::kit::{apart, plain};

fn icon_of(who: &str) -> &'static str {
    match who {
        history::AUTOMATIC => "emblem-synchronizing-symbolic",
        history::BUTTON => "software-update-available-symbolic",
        history::TERMINAL => "utilities-terminal-symbolic",
        history::TOOLS => "applications-utilities-symbolic",
        history::YOU_FLATPAK => "system-software-install-symbolic",
        _ => "package-x-generic-symbolic",
    }
}

/// What the list shows, in short: to skip rebuilding it when nothing changed.
type Shown = (Vec<(Moment, &'static str, usize, usize, usize)>, i64);

pub struct HistoryPage {
    pub root: gtk::Box,
    stack: gtk::Stack,
    list: RefCell<Option<adw::PreferencesPage>>,
    shown: RefCell<Option<Shown>>,
}

impl HistoryPage {
    pub fn new() -> Rc<HistoryPage> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let stack = gtk::Stack::builder().vexpand(true).build();
        root.append(&stack);
        stack.add_named(&adw::StatusPage::builder().icon_name("document-open-recent-symbolic").title("No updates yet").build(), Some("empty"));
        Rc::new(HistoryPage { root, stack, list: RefCell::default(), shown: RefCell::default() })
    }

    pub fn refresh(self: &Rc<Self>) {
        apart(
            || history::load(80),
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |runs: Vec<Run>| page.loaded(runs)
            ),
        );
    }

    fn loaded(&self, runs: Vec<Run>) {
        // ("Today" and "Yesterday" titles change at midnight)
        let shown: Shown = (runs.iter().map(|r| (r.when, r.who, r.upgraded.len(), r.installed.len(), r.removed.len())).collect(), Moment::now().day());
        if self.shown.borrow().as_ref() == Some(&shown) {
            return;
        }
        self.shown.replace(Some(shown));
        let list = adw::PreferencesPage::new();
        if let Some(old) = self.list.replace(Some(list.clone())) {
            self.stack.remove(&old);
        }
        self.stack.add_named(&list, Some("list"));
        if runs.is_empty() {
            self.stack.set_visible_child_name("empty");
            return;
        }
        let mut group: Option<(i64, adw::PreferencesGroup)> = None;
        for run in runs {
            let day = run.when.day();
            if group.as_ref().is_none_or(|(known, _)| *known != day) {
                let new = adw::PreferencesGroup::builder().title(nice_date(day, false)).build();
                list.add(&new);
                group = Some((day, new));
            }
            if let Some((_, group)) = &group {
                group.add(&make_row(run));
            }
        }
        self.stack.set_visible_child_name("list");
    }
}

fn make_row(run: Run) -> adw::ExpanderRow {
    let mut parts = Vec::new();
    for (changes, word) in [(&run.upgraded, "updated"), (&run.installed, "installed"), (&run.removed, "removed")] {
        if !changes.is_empty() {
            parts.push(format!("{} {word}", changes.len()));
        }
    }
    let what = if run.flatpak && run.who != history::YOU_FLATPAK { "  ·  Flatpak" } else { "" };
    let row = adw::ExpanderRow::builder().title(format!("{}  ·  {}{what}", run.when.clock(), run.who)).subtitle(parts.join(", ")).build();
    row.add_prefix(&gtk::Image::from_icon_name(icon_of(run.who)));
    // The package rows are built only when the run is opened.
    let filled = Cell::new(false);
    row.connect_expanded_notify(move |row| {
        if !row.is_expanded() || filled.replace(true) {
            return;
        }
        let add = |name: &str, note: String| row.add_row(&adw::ActionRow::builder().title(plain(name)).subtitle(plain(&note)).build());
        for change in run.upgraded.iter().take(300) {
            add(&change.name, format!("{} → {}", change.old, change.new));
        }
        for change in run.installed.iter().take(300) {
            add(&change.name, format!("installed {}", change.new));
        }
        for change in run.removed.iter().take(300) {
            add(&change.name, format!("removed {}", change.old));
        }
    });
    row
}
