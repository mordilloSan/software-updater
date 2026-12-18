//! The Updates page. First a summary: what is ready, how big, whether a restart follows, and
//! one Install button. The full list (to tick, sort, hold back) is behind "Show Details": one
//! line per update in plain words, packages from one source gathered under one line, and under
//! the list the notes of the update clicked (what it is and what changed).

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{glib, pango};
use updates_core::backend::{self, Group, Installed, Update};
use updates_core::dates::Moment;
use updates_core::pk::Progress;
use updates_core::prefs;

use crate::kit::{apart, apart_reporting, plain, size, start};
use crate::host::Host;

pub const SORT_CHOICES: [(&str, &str); 4] = [("type", "Type"), ("name", "Name"), ("size", "Size"), ("source", "Source")];

fn sort_note(by: &str) -> Option<&'static str> {
    match by {
        "name" => Some("Sorted by name"),
        "size" => Some("Largest download first"),
        "source" => Some("Sorted by where they come from"),
        _ => None,
    }
}

pub struct UpdatesPage {
    pub root: gtk::Box,
    window: Weak<Host>,
    /// Every update in the list with its tick box.
    rows: RefCell<Vec<(Rc<Update>, gtk::CheckButton)>>,
    /// The tick box of each gathered entry, with the boxes of its packages.
    gathered: RefCell<Vec<(gtk::CheckButton, Vec<gtk::CheckButton>)>>,
    /// The updates on offer, as last loaded.
    found: RefCell<Vec<Rc<Update>>>,
    sort_by: RefCell<String>,
    busy: Cell<bool>,
    /// How many packages are held back (not offered).
    held: Cell<usize>,
    /// True while ticks are set by the program (Select All, Clear, a gathered entry's box).
    selecting: Cell<bool>,
    stack: gtk::Stack,
    loading: adw::StatusPage,
    none: adw::StatusPage,
    error: adw::StatusPage,
    /// The summary over the list: what is ready, and the Install button.
    summary: gtk::Box,
    summary_icon: gtk::Image,
    summary_words: gtk::Box,
    summary_title: gtk::Label,
    summary_text: gtk::Label,
    progress: gtk::ProgressBar,
    install_button: gtk::Button,
    details_button: gtk::Button,
    /// The list, its bar and the notes under it, shown with "Show Details".
    details: gtk::Revealer,
    details_box: gtk::Box,
    details_bar: gtk::Box,
    /// The list (as wide as the window, like the notes under it).
    list: RefCell<gtk::ScrolledWindow>,
    all_button: gtk::Button,
    clear_button: gtk::Button,
    count_label: gtk::Label,
    held_button: gtk::Button,
    /// Under the list: what the picked update is and what changed in it.
    notes: Notes,
    /// The row whose notes are shown (marked in the list).
    picked: RefCell<Option<gtk::Widget>>,
    /// The first entry of the list (and its line, when it is one update), picked when the
    /// details open with nothing picked.
    first: RefCell<Option<(Entry, Option<gtk::Widget>)>>,
    /// Changelogs already fetched, by source package.
    changelogs: RefCell<HashMap<String, String>>,
}

/// The area under the list.
struct Notes {
    stack: gtk::Stack,
    title: gtk::Label,
    facts: gtk::Label,
    skip: gtk::Button,
    never: gtk::Button,
    log: gtk::Label,
    scroller: gtk::ScrolledWindow,
    /// What the notes are about now (a late changelog for something else is dropped).
    showing: RefCell<Option<Entry>>,
}

/// One line of the list: one update, or the packages built from one source ("Vi IMproved (2)").
#[derive(Clone)]
struct Entry {
    title: String,
    members: Vec<Rc<Update>>,
}

impl Entry {
    fn size(&self) -> u64 {
        self.members.iter().map(|u| u.size).sum()
    }

    fn first(&self) -> &Update {
        &self.members[0]
    }

    /// Whose changelog it is: one for all the packages of a source.
    fn key(&self) -> String {
        let first = self.first();
        if first.source_package.is_empty() { first.name.clone() } else { first.source_package.clone() }
    }
}

impl UpdatesPage {
    pub fn new(window: Weak<Host>) -> Rc<UpdatesPage> {
        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let stack = gtk::Stack::builder().transition_type(gtk::StackTransitionType::Crossfade).vexpand(true).build();
        root.append(&stack);

        let spinner = adw::Spinner::builder().width_request(32).height_request(32).halign(gtk::Align::Center).build();
        let loading = adw::StatusPage::builder().title("Checking for updates…").child(&spinner).build();
        stack.add_named(&loading, Some("loading"));
        let check_again = gtk::Button::builder().label("Check Again").halign(gtk::Align::Center).css_classes(["pill"]).action_name("win.refresh").build();
        let none = adw::StatusPage::builder().icon_name("object-select-symbolic").title("Your computer is up to date").css_classes(["up-to-date"]).child(&check_again).build();
        stack.add_named(&none, Some("none"));
        let retry = gtk::Button::builder().label("Try Again").halign(gtk::Align::Center).css_classes(["pill"]).build();
        let error = adw::StatusPage::builder().icon_name("dialog-warning-symbolic").title("Could not check for updates").child(&retry).build();
        stack.add_named(&error, Some("error"));

        // Updates are ready: the summary, and the list behind "Show Details".
        let summary = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).halign(gtk::Align::Center).margin_top(24).margin_bottom(12).margin_start(24).margin_end(24).build();
        let summary_icon = gtk::Image::builder().icon_name("software-update-available-symbolic").pixel_size(64).css_classes(["dim-label"]).build();
        summary.append(&summary_icon);
        let summary_words = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(12).build();
        let summary_title = gtk::Label::builder().css_classes(["title-1"]).wrap(true).justify(gtk::Justification::Center).build();
        let summary_text = gtk::Label::builder().css_classes(["dim-label"]).wrap(true).justify(gtk::Justification::Center).build();
        summary_words.append(&summary_title);
        summary_words.append(&summary_text);
        summary.append(&summary_words);
        let install_button = gtk::Button::builder().label("Install Updates").halign(gtk::Align::Center).valign(gtk::Align::Center).margin_top(6).css_classes(["pill", "suggested-action"]).build();
        summary.append(&install_button);
        let progress = gtk::ProgressBar::builder().show_text(true).visible(false).width_request(360).halign(gtk::Align::Center).valign(gtk::Align::Center).ellipsize(pango::EllipsizeMode::End).build();
        summary.append(&progress);
        let details_button = gtk::Button::builder().label("Show Details").halign(gtk::Align::Center).valign(gtk::Align::Center).css_classes(["flat"]).build();
        summary.append(&details_button);

        let details_bar = gtk::Box::builder().spacing(6).margin_start(12).margin_end(12).margin_top(6).margin_bottom(6).build();
        let all_button = gtk::Button::builder().label("Select All").css_classes(["flat"]).build();
        let clear_button = gtk::Button::builder().label("Clear").css_classes(["flat"]).build();
        let count_label = gtk::Label::builder().css_classes(["dim-label"]).hexpand(true).ellipsize(pango::EllipsizeMode::End).build();
        let held_button = gtk::Button::builder().css_classes(["flat"]).tooltip_text("Packages and apps you chose not to update").visible(false).build();
        let order = gtk::gio::Menu::new();
        for (value, label) in SORT_CHOICES {
            order.append(Some(label), Some(&format!("win.sort::{value}")));
        }
        let sort_button = gtk::MenuButton::builder().icon_name("view-sort-descending-symbolic").tooltip_text("Sort Updates By").menu_model(&order).css_classes(["flat"]).build();
        for widget in [all_button.upcast_ref::<gtk::Widget>(), clear_button.upcast_ref(), count_label.upcast_ref(), held_button.upcast_ref(), sort_button.upcast_ref()] {
            details_bar.append(widget);
        }
        let list = wide_list().0;
        let notes = Notes::new();
        let details_box = gtk::Box::new(gtk::Orientation::Vertical, 0);
        details_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        details_box.append(&details_bar);
        details_box.append(&list);
        details_box.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        details_box.append(&notes.stack);
        let details = gtk::Revealer::builder().child(&details_box).reveal_child(false).transition_type(gtk::RevealerTransitionType::SlideDown).build();

        let ready = gtk::Box::new(gtk::Orientation::Vertical, 0);
        ready.append(&summary);
        ready.append(&details);
        stack.add_named(&ready, Some("list"));

        let page = Rc::new(UpdatesPage {
            root,
            window,
            rows: RefCell::default(),
            gathered: RefCell::default(),
            found: RefCell::default(),
            sort_by: RefCell::new(prefs::load().sort_by),
            busy: Cell::new(false),
            held: Cell::new(0),
            selecting: Cell::new(false),
            stack,
            loading,
            none,
            error,
            summary,
            summary_icon,
            summary_words,
            summary_title,
            summary_text,
            progress,
            install_button,
            details_button,
            details,
            details_box,
            details_bar,
            list: RefCell::new(list),
            all_button,
            clear_button,
            count_label,
            held_button,
            notes,
            picked: RefCell::default(),
            first: RefCell::default(),
            changelogs: RefCell::default(),
        });
        page.set_details(false);
        page.details_button.connect_clicked(glib::clone!(
            #[weak]
            page,
            move |_| page.set_details(!page.details.reveals_child())
        ));
        page.held_button.connect_clicked(glib::clone!(
            #[weak]
            page,
            move |_| {
                if let Some(window) = page.window.upgrade() {
                    window.show_preferences(Some("held"));
                }
            }
        ));
        retry.connect_clicked(glib::clone!(
            #[weak]
            page,
            move |_| page.refresh(true)
        ));
        page.all_button.connect_clicked(glib::clone!(
            #[weak]
            page,
            move |_| page.select(true)
        ));
        page.clear_button.connect_clicked(glib::clone!(
            #[weak]
            page,
            move |_| page.select(false)
        ));
        page.install_button.connect_clicked(glib::clone!(
            #[weak]
            page,
            move |_| page.install()
        ));
        for only_this_version in [true, false] {
            let button = if only_this_version { &page.notes.skip } else { &page.notes.never };
            button.connect_clicked(glib::clone!(
                #[weak]
                page,
                move |_| {
                    let showing = page.notes.showing.borrow().clone();
                    if let Some(entry) = showing {
                        page.hold_back(&entry, only_this_version);
                    }
                }
            ));
        }
        page
    }

    /// Shows or hides the list of updates. With the list, the summary shrinks to one line over it.
    pub fn set_details(self: &Rc<Self>, on: bool) {
        self.details.set_reveal_child(on);
        self.details.set_vexpand(on);
        let s = &self.summary;
        s.set_orientation(if on { gtk::Orientation::Horizontal } else { gtk::Orientation::Vertical });
        s.set_vexpand(!on);
        s.set_valign(if on { gtk::Align::Start } else { gtk::Align::Center });
        s.set_halign(if on { gtk::Align::Fill } else { gtk::Align::Center });
        s.set_margin_top(if on { 12 } else { 24 });
        s.set_margin_bottom(12);
        self.summary_icon.set_visible(!on);
        self.summary_words.set_spacing(if on { 2 } else { 12 });
        self.summary_words.set_hexpand(on);
        self.summary_words.set_valign(gtk::Align::Center);
        for label in [&self.summary_title, &self.summary_text] {
            label.set_xalign(if on { 0.0 } else { 0.5 });
            label.set_justify(if on { gtk::Justification::Left } else { gtk::Justification::Center });
        }
        self.summary_title.set_css_classes(if on { &["title-4"] } else { &["title-1"] });
        self.install_button.set_margin_top(if on { 0 } else { 6 });
        self.progress.set_width_request(if on { 220 } else { 360 });
        self.details_button.set_label(if on { "Hide Details" } else { "Show Details" });
        if on && self.notes.showing.borrow().is_none() {
            let first = self.first.borrow().clone();
            if let Some((entry, row)) = first {
                self.show_notes(&entry, row.as_ref());
            }
        }
    }

    /// (for test pictures)
    pub fn press_install(&self) {
        self.install_button.emit_clicked();
    }

    pub fn sort_by(&self) -> String {
        self.sort_by.borrow().clone()
    }

    // ---------------------------------------------------------------- loading

    pub fn refresh(self: &Rc<Self>, fresh_lists: bool) {
        if self.busy.replace(true) {
            return;
        }
        self.loading.set_title("Checking for updates…");
        self.stack.set_visible_child_name("loading");
        apart(
            move || backend::get_updates(fresh_lists, |_| {}).map(|updates| (updates, backend::get_held().len())),
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |result: Result<(Vec<Update>, usize), String>| page.loaded(result)
            ),
        );
    }

    fn loaded(self: &Rc<Self>, result: Result<(Vec<Update>, usize), String>) {
        self.busy.set(false);
        let (updates, held) = match result {
            Ok(found) => found,
            Err(why) => {
                self.error.set_description(Some(&plain(&why)));
                self.stack.set_visible_child_name("error");
                return;
            }
        };
        self.held.set(held);
        // (fresh lists: changelogs may be of newer versions now)
        self.changelogs.borrow_mut().clear();
        let updates: Vec<Rc<Update>> = updates.into_iter().map(Rc::new).collect();
        if let Some(window) = self.window.upgrade() {
            window.set_update_count(updates.len());
        }
        if updates.is_empty() {
            self.found.replace(updates);
            let held = if held > 0 { format!(" · {held} held back") } else { String::new() };
            self.none.set_description(Some(&format!("Last checked at {}{held}", Moment::now().clock())));
            self.stack.set_visible_child_name("none");
            return;
        }
        self.fill(&updates, &[]);
        self.found.replace(updates);
        self.stack.set_visible_child_name("list");
    }

    /// Orders the list by type (in groups), name, size or source; your ticks are kept.
    pub fn set_sort(self: &Rc<Self>, by: &str) {
        self.sort_by.replace(by.to_string());
        prefs::save("sort_by", by);
        let found = self.found.borrow().clone();
        if !found.is_empty() && !self.busy.get() && self.stack.visible_child_name().as_deref() == Some("list") {
            let ticked: Vec<(Rc<Update>, bool)> = self.rows.borrow().iter().map(|(update, check)| (update.clone(), check.is_active())).collect();
            self.fill(&found, &ticked);
        }
    }

    fn fill(self: &Rc<Self>, updates: &[Rc<Update>], ticked: &[(Rc<Update>, bool)]) {
        let (list, groups) = wide_list();
        let old = self.list.replace(list.clone());
        self.details_box.insert_child_after(&list, Some(&old));
        self.details_box.remove(&old);
        self.picked.replace(None);
        let was_ticked = |update: &Rc<Update>| ticked.iter().find(|(known, _)| Rc::ptr_eq(known, update)).is_none_or(|(_, ticked)| *ticked);
        let mut entries = gather(updates);
        let mut rows = Vec::new();
        let mut gathered = Vec::new();
        let mut lines: Vec<gtk::Widget> = Vec::new();
        let by = self.sort_by();
        if let Some(note) = sort_note(&by) {
            match by.as_str() {
                "name" => entries.sort_by_key(|e| e.title.to_lowercase()),
                "size" => entries.sort_by_key(|e| (std::cmp::Reverse(e.size()), e.title.to_lowercase())),
                _ => entries.sort_by_key(|e| (e.first().source.to_lowercase(), e.title.to_lowercase())),
            }
            let group = adw::PreferencesGroup::builder().title("All updates").description(note).build();
            groups.append(&group);
            for entry in &entries {
                let row = self.make_row(entry, &was_ticked, true, &mut rows, &mut gathered);
                group.add(&row);
                lines.push(row);
            }
        } else {
            entries.sort_by_key(|e| (e.first().group, e.title.to_lowercase()));
            let mut group: Option<(Group, adw::PreferencesGroup)> = None;
            for entry in &entries {
                let kind = entry.first().group;
                if group.as_ref().is_none_or(|(known, _)| *known != kind) {
                    let total: u64 = entries.iter().filter(|e| e.first().group == kind).map(Entry::size).sum();
                    let new = adw::PreferencesGroup::builder().title(kind.title()).build();
                    if total > 0 {
                        new.set_header_suffix(Some(&size_label(total, kind == Group::Flatpak)));
                    }
                    groups.append(&new);
                    group = Some((kind, new));
                }
                if let Some((_, group)) = &group {
                    let row = self.make_row(entry, &was_ticked, false, &mut rows, &mut gathered);
                    group.add(&row);
                    lines.push(row);
                }
            }
        }
        self.rows.replace(rows);
        self.gathered.replace(gathered);
        // (a line can be marked as picked when it is one update; a gathered one opens instead)
        let line_of = |n: usize| lines.get(n).filter(|_| entries[n].members.len() == 1).cloned();
        self.first.replace(entries.first().map(|entry| (entry.clone(), line_of(0))));
        // The notes stay on what they showed if it is still on offer; else on the first entry.
        let showing = self.notes.showing.take();
        let still = showing.and_then(|old| entries.iter().position(|e| e.key() == old.key() && e.first().group == old.first().group));
        match still.or((!entries.is_empty()).then_some(0)) {
            Some(n) if self.details.reveals_child() => self.show_notes(&entries[n], line_of(n).as_ref()),
            _ => self.notes.stack.set_visible_child_name("empty"),
        }
        self.sync_gathered();
        self.update_count();
    }

    /// One line: tick box, plain name, size. Packages from one source are gathered under one line
    /// that opens to show them.
    fn make_row(self: &Rc<Self>, entry: &Entry, was_ticked: &dyn Fn(&Rc<Update>) -> bool, show_type: bool, rows: &mut Vec<(Rc<Update>, gtk::CheckButton)>, gathered: &mut Vec<(gtk::CheckButton, Vec<gtk::CheckButton>)>) -> gtk::Widget {
        let first = entry.first();
        let flatpak = first.group == Group::Flatpak;
        let suffixes = |row: &dyn Fn(&gtk::Widget)| {
            if show_type {
                row(gtk::Label::builder().label(first.group.word()).css_classes(["dim-label", "caption"]).build().upcast_ref());
            }
            if entry.members.iter().any(|u| u.needs_restart) {
                // (in words: an icon of a circling arrow looked like "check again")
                row(gtk::Label::builder().label("Needs restart").css_classes(["dim-label", "caption"]).tooltip_text("Takes full effect after a restart").build().upcast_ref());
            }
            if entry.size() > 0 {
                row(size_label(entry.size(), flatpak).upcast_ref());
            }
        };
        if entry.members.len() == 1 {
            let row = adw::ActionRow::builder().title(plain(&entry.title)).title_lines(1).activatable(true).tooltip_text(plain(&first.name)).build();
            let check = self.tick_box(was_ticked(&entry.members[0]));
            row.add_prefix(&check);
            suffixes(&|widget| row.add_suffix(widget));
            self.when_picked(&row, entry);
            rows.push((entry.members[0].clone(), check));
            return row.upcast();
        }
        let row = adw::ExpanderRow::builder().title(plain(&format!("{} ({})", entry.title, entry.members.len()))).title_lines(1).build();
        let all = gtk::CheckButton::builder().valign(gtk::Align::Center).build();
        row.add_prefix(&all);
        suffixes(&|widget| row.add_suffix(widget));
        let mut members = Vec::new();
        for update in &entry.members {
            let one = Entry { title: plain_name(update), members: vec![update.clone()] };
            let line = adw::ActionRow::builder().title(plain(&one.title)).title_lines(1).activatable(true).tooltip_text(plain(&update.name)).build();
            let check = self.tick_box(was_ticked(update));
            line.add_prefix(&check);
            if update.size > 0 {
                line.add_suffix(&size_label(update.size, flatpak));
            }
            self.when_picked(&line, &one);
            row.add_row(&line);
            rows.push((update.clone(), check.clone()));
            members.push(check);
        }
        all.connect_toggled(glib::clone!(
            #[weak(rename_to = page)]
            self,
            #[strong]
            members,
            move |all| {
                if page.selecting.get() {
                    return;
                }
                page.selecting.set(true);
                let on = all.is_active() || all.is_inconsistent();
                all.set_inconsistent(false);
                all.set_active(on);
                for check in &members {
                    check.set_active(on);
                }
                page.selecting.set(false);
                page.update_count();
            }
        ));
        // Opening it shows the notes of the source (one changelog for all its packages).
        let whole = entry.clone();
        row.connect_expanded_notify(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |row| {
                if row.is_expanded() {
                    page.show_notes(&whole, None);
                }
            }
        ));
        gathered.push((all, members));
        row.upcast()
    }

    fn tick_box(self: &Rc<Self>, ticked: bool) -> gtk::CheckButton {
        let check = gtk::CheckButton::builder().active(ticked).valign(gtk::Align::Center).build();
        check.connect_toggled(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |_| {
                if !page.selecting.get() {
                    page.sync_gathered();
                    page.update_count();
                }
            }
        ));
        check
    }

    /// A click on the row shows its notes under the list.
    fn when_picked(self: &Rc<Self>, row: &adw::ActionRow, entry: &Entry) {
        let entry = entry.clone();
        row.connect_activated(glib::clone!(
            #[weak(rename_to = page)]
            self,
            move |row| page.show_notes(&entry, Some(row.upcast_ref()))
        ));
    }

    /// A gathered entry's box: ticked, empty, or a dash when only some of its packages are ticked.
    fn sync_gathered(&self) {
        self.selecting.set(true);
        for (all, members) in self.gathered.borrow().iter() {
            let on = members.iter().filter(|check| check.is_active()).count();
            all.set_inconsistent(on > 0 && on < members.len());
            all.set_active(on == members.len());
        }
        self.selecting.set(false);
    }

    // ---------------------------------------------------------------- the notes

    /// Shows what `entry` is and what changed in it under the list; `row` is marked as picked.
    fn show_notes(self: &Rc<Self>, entry: &Entry, row: Option<&gtk::Widget>) {
        if let Some(old) = self.picked.replace(row.cloned()) {
            old.remove_css_class("picked");
        }
        if let Some(row) = row {
            row.add_css_class("picked");
        }
        let notes = &self.notes;
        let first = entry.first();
        let flatpak = first.group == Group::Flatpak;
        notes.title.set_label(&entry.title);
        notes.facts.set_label(&facts(entry));
        notes.skip.set_visible(!flatpak);
        notes.never.set_visible(!flatpak || !first.app_id.is_empty());
        notes.stack.set_visible_child_name("shown");
        notes.scroller.vadjustment().set_value(0.0);
        let same = notes.showing.borrow().as_ref().is_some_and(|old| old.key() == entry.key());
        notes.showing.replace(Some(entry.clone()));
        if same && !notes.log.label().is_empty() && notes.log.label() != "Loading what changed…" {
            return;
        }
        let key = entry.key();
        if let Some(text) = self.changelogs.borrow().get(&key) {
            notes.log.set_markup(&linkify(text));
            return;
        }
        notes.log.set_label("Loading what changed…");
        let update = first.clone();
        apart(
            move || backend::get_changelog(&update).chars().take(6000).collect::<String>(),
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |text: String| {
                    page.changelogs.borrow_mut().insert(key.clone(), text.clone());
                    if page.notes.showing.borrow().as_ref().is_some_and(|now| now.key() == key) {
                        page.notes.log.set_markup(&linkify(&text));
                    }
                }
            ),
        );
    }

    fn selected(&self) -> Vec<Rc<Update>> {
        self.rows.borrow().iter().filter(|(_, check)| check.is_active()).map(|(update, _)| update.clone()).collect()
    }

    fn select(&self, on: bool) {
        self.selecting.set(true);
        for (_, check) in self.rows.borrow().iter() {
            check.set_active(on);
        }
        self.selecting.set(false);
        self.sync_gathered();
        self.update_count();
    }

    fn update_count(&self) {
        let chosen = self.selected();
        let (n, total) = (chosen.len(), self.rows.borrow().len());
        let (title, text) = summary_words(&chosen, total);
        self.summary_title.set_label(&title);
        self.summary_text.set_label(&text);
        self.summary_text.set_visible(!text.is_empty());
        self.count_label.set_label(&format!("{n} of {total} selected"));
        let held = self.held.get();
        self.held_button.set_label(&format!("{held} held back"));
        self.held_button.set_visible(held > 0);
        let free = !self.busy.get();
        self.all_button.set_sensitive(n < total && free);
        self.clear_button.set_sensitive(n > 0 && free);
        self.install_button.set_sensitive(n > 0 && free);
        self.install_button.set_label(if n == 1 { "Install Update" } else { "Install Updates" });
    }

    // ---------------------------------------------------------------- holding back

    fn hold_back(self: &Rc<Self>, entry: &Entry, only_this_version: bool) {
        if self.busy.get() {
            return;
        }
        self.list.borrow().set_sensitive(false);
        self.notes.stack.set_sensitive(false);
        let members: Vec<Update> = entry.members.iter().map(|update| (**update).clone()).collect();
        let what = if only_this_version { format!("{} {} will be skipped", entry.title, entry.first().new_version) } else { format!("{} will not be updated", entry.title) };
        apart(
            move || {
                for u in &members {
                    if u.group == Group::Flatpak {
                        backend::hold_flatpak(&u.app_id)?;
                    } else if only_this_version {
                        backend::skip_version(&u.name, &u.new_version)?;
                    } else {
                        backend::hold(&u.name)?;
                    }
                }
                Ok(())
            },
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |result: Result<(), String>| {
                    page.list.borrow().set_sensitive(true);
                    page.notes.stack.set_sensitive(true);
                    let Some(window) = page.window.upgrade() else { return };
                    match result {
                        Ok(()) => {
                            window.toast(&format!("{what}. Release it in Preferences."));
                            window.refresh_all(false);
                        }
                        Err(why) => window.toast(&why),
                    }
                }
            ),
        );
    }

    // ---------------------------------------------------------------- installing

    fn working(&self, on: bool) {
        self.list.borrow().set_sensitive(!on);
        self.notes.stack.set_sensitive(!on);
        self.details_bar.set_sensitive(!on);
        self.install_button.set_visible(!on);
        self.progress.set_visible(on);
        if let Some(window) = self.window.upgrade() {
            window.set_working(on);
        }
    }

    fn install(self: &Rc<Self>) {
        let chosen: Vec<Update> = self.selected().iter().map(|update| (**update).clone()).collect();
        if chosen.is_empty() {
            return;
        }
        self.busy.set(true);
        self.install_button.set_sensitive(false);
        self.working(true);
        self.progress.set_fraction(0.0);
        self.progress.set_text(Some("Starting…"));
        let wanted = chosen.len();
        self.summary_title.set_label(&if wanted == 1 { "Installing 1 update…".to_string() } else { format!("Installing {wanted} updates…") });
        apart_reporting(
            move |report: &mut dyn FnMut(Progress)| backend::install(&chosen, report),
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |step: Progress| {
                    match step.percent {
                        Some(percent) => page.progress.set_fraction(f64::from(percent) / 100.0),
                        None => page.progress.pulse(),
                    }
                    if !step.text.is_empty() {
                        page.progress.set_text(Some(&step.text));
                    }
                }
            ),
            glib::clone!(
                #[weak(rename_to = page)]
                self,
                move |result: Installed| page.installed(wanted, result)
            ),
        );
    }

    fn installed(self: &Rc<Self>, wanted: usize, result: Installed) {
        self.busy.set(false);
        self.working(false);
        let Some(window) = self.window.upgrade() else { return };
        match result.error {
            Some(mut why) => {
                if !result.done.is_empty() {
                    why = format!("{} of {wanted} were installed before the problem.\n\n{why}", result.done.len());
                }
                let dialog = adw::AlertDialog::new(Some("Updates were not installed"), Some(&why));
                dialog.add_response("ok", "OK");
                dialog.present(Some(&window.window));
            }
            None => {
                window.toast(&format!("{} installed", crate::kit::count(result.done.len(), "update")));
                // Ask now rather than leave it to the reminder at the top.
                if backend::restart_needed().is_some() {
                    let dialog = adw::AlertDialog::new(Some("Restart to Finish Installing?"), Some("Some of the updates take full effect only after a restart. You can keep working and restart later."));
                    dialog.add_responses(&[("later", "Later"), ("restart", "Restart…")]);
                    dialog.set_response_appearance("restart", adw::ResponseAppearance::Suggested);
                    dialog.set_default_response(Some("restart"));
                    dialog.set_close_response("later");
                    // (GNOME's own restart question follows, which can still be cancelled)
                    dialog.connect_response(Some("restart"), |_, _| start("gnome-session-quit", &["--reboot"]));
                    dialog.present(Some(&window.window));
                }
            }
        }
        window.refresh_all(false);
    }
}

/// A scrolled column of groups across the whole width (a preferences page would keep them in
/// a narrow column in the middle).
fn wide_list() -> (gtk::ScrolledWindow, gtk::Box) {
    let groups = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(18).margin_top(12).margin_bottom(18).margin_start(12).margin_end(12).build();
    let list = gtk::ScrolledWindow::builder().child(&groups).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
    (list, groups)
}

impl Notes {
    fn new() -> Notes {
        let stack = gtk::Stack::builder().height_request(230).transition_type(gtk::StackTransitionType::Crossfade).build();
        let empty = gtk::Label::builder().label("Click an update to see what changed").css_classes(["dim-label"]).build();
        stack.add_named(&empty, Some("empty"));
        let shown = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).margin_top(10).margin_start(18).margin_end(12).build();
        let head = gtk::Box::builder().spacing(6).build();
        let words = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(2).hexpand(true).valign(gtk::Align::Center).build();
        let title = gtk::Label::builder().xalign(0.0).css_classes(["heading"]).ellipsize(pango::EllipsizeMode::End).build();
        let facts = gtk::Label::builder().xalign(0.0).css_classes(["dim-label", "caption"]).ellipsize(pango::EllipsizeMode::End).selectable(true).build();
        words.append(&title);
        words.append(&facts);
        head.append(&words);
        let skip = gtk::Button::builder().label("Skip This Version").css_classes(["flat"]).valign(gtk::Align::Center).tooltip_text("Do not install this version; newer ones are offered again").build();
        let never = gtk::Button::builder().label("Never Update").css_classes(["flat"]).valign(gtk::Align::Center).tooltip_text("Hold it back until you release it in Preferences").build();
        head.append(&skip);
        head.append(&never);
        shown.append(&head);
        let log = gtk::Label::builder().xalign(0.0).yalign(0.0).wrap(true).wrap_mode(pango::WrapMode::WordChar).selectable(true).margin_bottom(12).margin_end(6).build();
        let scroller = gtk::ScrolledWindow::builder().child(&log).vexpand(true).hscrollbar_policy(gtk::PolicyType::Never).build();
        shown.append(&scroller);
        stack.add_named(&shown, Some("shown"));
        stack.set_visible_child_name("empty");
        // (its height stays put: the list above gets the rest of the window)
        stack.set_vexpand(false);
        Notes { stack, title, facts, skip, never, log, scroller, showing: RefCell::default() }
    }
}

/// What a package is, in words: "Vi IMproved - Common files" (its name when it has no description).
fn plain_name(update: &Update) -> String {
    let mut letters = update.summary.trim().chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => update.name.clone(),
    }
}

/// Packages from one source (within one type of update) become one entry; the rest stay alone.
fn gather(updates: &[Rc<Update>]) -> Vec<Entry> {
    let mut entries: Vec<Entry> = Vec::new();
    let mut at: HashMap<(Group, String), usize> = HashMap::new();
    for update in updates {
        let key = (update.group, update.source_package.clone());
        match at.get(&key) {
            Some(&n) if !update.source_package.is_empty() => entries[n].members.push(update.clone()),
            _ => {
                at.insert(key, entries.len());
                entries.push(Entry { title: String::new(), members: vec![update.clone()] });
            }
        }
    }
    for entry in &mut entries {
        entry.members.sort_by_key(|u| u.name.clone());
        entry.title = if entry.members.len() == 1 { plain_name(&entry.members[0]) } else { gathered_title(&entry.members) };
    }
    entries
}

/// The name of a gathered entry: what its packages' descriptions begin with ("Vi IMproved" for
/// "Vi IMproved - Common files" and "Vi IMproved - enhanced vi editor"); else the description of
/// the package named like the source; else the source's name.
fn gathered_title(members: &[Rc<Update>]) -> String {
    let names: Vec<Vec<char>> = members.iter().map(|u| plain_name(u).chars().collect()).collect();
    let shortest = names.iter().map(Vec::len).min().unwrap_or(0);
    let common = (0..shortest).take_while(|&i| names.iter().all(|name| name[i] == names[0][i])).count();
    let apart = |c: Option<&char>| c.is_none_or(|c| c.is_whitespace() || ":-–—,;(".contains(*c));
    if let Some(end) = (1..=common).rev().find(|&end| names.iter().all(|name| apart(name.get(end)))) {
        let title: String = names[0][..end].iter().collect();
        let title = title.trim_end_matches(|c: char| c.is_whitespace() || ":-–—,;(".contains(c)).to_string();
        if title.chars().filter(|c| c.is_alphabetic()).count() >= 3 {
            return title;
        }
    }
    let source = &members[0].source_package;
    if let Some(named) = members.iter().find(|u| &u.name == source) {
        return plain_name(named);
    }
    let mut letters = source.chars();
    letters.next().map(|first| first.to_uppercase().chain(letters).collect()).unwrap_or_default()
}

/// The line under the notes' title: package names, versions, where from, restart.
fn facts(entry: &Entry) -> String {
    let first = entry.first();
    let names: Vec<&str> = entry.members.iter().map(|u| u.name.as_str()).collect();
    let mut parts = vec![names.join(", ")];
    parts.push(if first.old_version.is_empty() { first.new_version.clone() } else { format!("{} → {}", first.old_version, first.new_version) });
    parts.push(first.source.clone());
    if entry.members.iter().any(|u| u.needs_restart) {
        parts.push("needs a restart".to_string());
    }
    parts.join("  ·  ")
}

fn size_label(bytes: u64, up_to: bool) -> gtk::Label {
    let text = if up_to { format!("up to {}", size(bytes)) } else { size(bytes) };
    gtk::Label::builder().label(text).css_classes(["dim-label", "numeric"]).build()
}

/// A changelog as Pango markup, with security fixes (CVE-2026-1234) and Launchpad bugs
/// (LP: #2141234) as links.
fn linkify(text: &str) -> String {
    let escaped = glib::markup_escape_text(text).to_string();
    let mut out = String::with_capacity(escaped.len());
    let mut rest = escaped.as_str();
    loop {
        let cve = rest.find("CVE-");
        let bug = rest.find("LP: #");
        let next = match (cve, bug) {
            (Some(c), Some(b)) => Some(c.min(b)),
            (c, b) => c.or(b),
        };
        let Some(at) = next else { break };
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix("CVE-") {
            let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
            let year = digits(after);
            let number = after.get(year..).and_then(|s| s.strip_prefix('-')).map_or(0, digits);
            if year == 4 && number >= 4 {
                let id = &rest[..4 + year + 1 + number];
                out.push_str(&format!("<a href=\"https://ubuntu.com/security/{id}\">{id}</a>"));
                rest = &rest[id.len()..];
            } else {
                out.push_str("CVE-");
                rest = after;
            }
        } else {
            let after = &rest["LP: #".len()..];
            let number = after.find(|c: char| !c.is_ascii_digit()).unwrap_or(after.len());
            if number > 0 {
                out.push_str(&format!("LP: <a href=\"https://bugs.launchpad.net/bugs/{0}\">#{0}</a>", &after[..number]));
                rest = &after[number..];
            } else {
                out.push_str("LP: #");
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// The summary's two lines for the updates chosen: "7 updates are ready" and
/// "258 MB to download · includes security fixes · restart needed afterwards".
fn summary_words(chosen: &[Rc<Update>], total: usize) -> (String, String) {
    let n = chosen.len();
    let title = match (n, total) {
        (0, _) => "No updates chosen".to_string(),
        (1, 1) => "1 update is ready".to_string(),
        (n, total) if n == total => format!("{n} updates are ready"),
        (n, total) => format!("{n} of {total} updates chosen"),
    };
    let mut parts = Vec::new();
    let download: u64 = chosen.iter().map(|u| u.size).sum();
    if download > 0 {
        let up_to = if chosen.iter().any(|u| u.size > 0 && u.group == Group::Flatpak) { "up to " } else { "" };
        parts.push(format!("{up_to}{} to download", size(download)));
    }
    if chosen.iter().any(|u| u.group == Group::Security) {
        parts.push("includes security fixes".to_string());
    }
    if chosen.iter().any(|u| u.needs_restart) {
        parts.push("restart needed afterwards".to_string());
    }
    let mut text = parts.join(" · ");
    if let Some(first) = text.get(0..1) {
        text = first.to_uppercase() + &text[1..];
    }
    (title, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn update(group: Group, size: u64, restart: bool) -> Rc<Update> {
        let text = String::new;
        Rc::new(Update { name: text(), old_version: text(), new_version: text(), group, source: text(), summary: text(), package_id: text(), needs_restart: restart, size, app_id: text(), source_package: text() })
    }

    fn package(name: &str, source: &str, summary: &str) -> Rc<Update> {
        let mut u = (*update(Group::Ubuntu, 1000, false)).clone();
        (u.name, u.source_package, u.summary) = (name.into(), source.into(), summary.into());
        Rc::new(u)
    }

    #[test]
    fn gathers_by_source() {
        let all = vec![
            package("vim-tiny", "vim", "Vi IMproved - enhanced vi editor - compact version"),
            package("passwd", "shadow", "change and administer password and group data"),
            package("vim-common", "vim", "Vi IMproved - Common files"),
            package("libsubid5", "shadow", "subordinate id handling library -- shared library"),
            package("libc6", "glibc", "GNU C Library: Shared libraries"),
            package("libc-bin", "glibc", "GNU C Library: Binaries"),
            package("firefox", "firefox", "Mozilla Firefox"),
            package("dbus", "dbus", "simple interprocess messaging system (system message bus)"),
            package("libdbus-1-3", "dbus", "simple interprocess messaging system (library)"),
        ];
        let entries = gather(&all);
        let titles: Vec<(&str, usize)> = entries.iter().map(|e| (e.title.as_str(), e.members.len())).collect();
        assert_eq!(titles, [("Vi IMproved", 2), ("Shadow", 2), ("GNU C Library", 2), ("Mozilla Firefox", 1), ("Simple interprocess messaging system", 2)]);
        assert_eq!(entries[0].members[0].name, "vim-common");
        assert_eq!(entries[1].key(), "shadow");
        // A package named like its source lends its description.
        let named = [package("shadow", "shadow", "shadow utilities"), package("passwd", "shadow", "change and administer password")];
        assert_eq!(gathered_title(&named), "Shadow utilities");
        // Words are never cut in half.
        let half = [package("a", "s", "Changelog tools"), package("b", "s", "Change and administer")];
        assert_eq!(gathered_title(&half), "S");
    }

    #[test]
    fn links() {
        assert_eq!(
            linkify("* Fix <x> (CVE-2026-150246, LP: #2141234). CVE-12 LP: #x"),
            "* Fix &lt;x&gt; (<a href=\"https://ubuntu.com/security/CVE-2026-150246\">CVE-2026-150246</a>, LP: <a href=\"https://bugs.launchpad.net/bugs/2141234\">#2141234</a>). CVE-12 LP: #x"
        );
    }

    #[test]
    fn summary() {
        let all = vec![update(Group::Security, 1_400_000, false), update(Group::Kernel, 15_900_000, true), update(Group::Ubuntu, 0, false)];
        let (title, text) = summary_words(&all, 3);
        assert_eq!(title, "3 updates are ready");
        assert_eq!(text, format!("{} to download · includes security fixes · restart needed afterwards", size(17_300_000)));
        assert_eq!(summary_words(&all[2..], 3), ("1 of 3 updates chosen".to_string(), String::new()));
        assert_eq!(summary_words(&all[..1], 1).0, "1 update is ready");
        assert_eq!(summary_words(&[], 3).0, "No updates chosen");
        let (_, flatpak) = summary_words(&[update(Group::Flatpak, 2_000_000, false)], 1);
        assert!(flatpak.starts_with("Up to "), "{flatpak}");
    }
}
