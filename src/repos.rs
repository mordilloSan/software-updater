//! Software Repositories, like Linux Mint's Software Sources: Ubuntu's own sources, PPAs,
//! other repositories, Flatpak remotes and the signing keys.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use adw::prelude::*;
use gtk::{gio, glib};
use updates_core::backend::{run_flatpak, run_helper};
use updates_core::dates::nice_day_of;
use updates_core::sources::{self, Key, Mirror, Official, Remote, Source, Tested, COMPONENTS, KEY_WARN_DAYS, POCKETS};

use crate::kit::{add_button, apart, apart_reporting, boxed, count, nothing, plain, push_page, row, trash_button};
use crate::host::Host;
use crate::pane::Pane;

pub struct Repos {
    /// Its page in the window (it was a dialog once, hence the name).
    dialog: Pane,
    window: Weak<Host>,
    /// The page to open on: official, ppas, additional, flatpak, keys or mirrors.
    first_page: RefCell<Option<String>>,
    /// Something was changed: the list of updates depends on the sources.
    changed: Cell<bool>,
    official: RefCell<Option<Official>>,
    pages: RefCell<Vec<adw::PreferencesPage>>,
}

struct Loaded {
    official: Official,
    sources: Vec<Source>,
    remotes: Vec<Remote>,
    keys: Vec<Key>,
}

/// Puts the mirrors' rows fastest first; those not measured yet (or that failed) come after,
/// as they were; those that do not work are left out.
fn in_order(group: &adw::PreferencesGroup, rows: &[(adw::ActionRow, gtk::Label)], speeds: &[Option<f64>], gone: &[bool], shown: &RefCell<Vec<gtk::Widget>>) {
    for row in shown.take() {
        group.remove(&row);
    }
    for at in sources::fastest_first(speeds).into_iter().filter(|at| !gone.get(*at).copied().unwrap_or(false)) {
        if let Some((row, _)) = rows.get(at) {
            group.add(row);
            shown.borrow_mut().push(row.clone().upcast());
        }
    }
}

/// A mirror's speed as the list tells it.
fn speed_text(speed: Option<f64>) -> String {
    match speed {
        Some(speed) if speed >= 9_950_000.0 => format!("{:.0} MB/s", speed / 1e6),
        Some(speed) if speed >= 100_000.0 => format!("{:.1} MB/s", speed / 1e6),
        Some(speed) if speed > 0.0 => format!("{:.0} kB/s", speed / 1e3),
        _ => "Not working".to_string(),
    }
}

fn host(address: &str) -> &str {
    address.split('/').nth(2).unwrap_or(address)
}

pub fn show(window: &Rc<Host>, first_page: Option<&str>) {
    let dialog = Pane::new(&window.pages, "Software Repositories");
    let repos = Rc::new(Repos { dialog: dialog.clone(), window: Rc::downgrade(window), first_page: RefCell::new(first_page.map(str::to_string)), changed: Cell::new(false), official: RefCell::default(), pages: RefCell::default() });
    repos.reload();
    let keep = RefCell::new(Some(repos));
    dialog.connect_closed(move || {
        if let Some(repos) = keep.take() {
            if repos.changed.get() {
                if let Some(window) = repos.window.upgrade() {
                    window.refresh_all(true);
                }
            }
        }
    });
    dialog.present();
}

impl Repos {
    fn toast(&self, text: &str) {
        self.dialog.add_toast(adw::Toast::new(text));
    }

    // ------------------------------------------------------------ loading

    fn reload(self: &Rc<Self>) {
        apart(
            || Loaded { official: sources::official_sources(), sources: sources::get_sources(), remotes: sources::get_remotes(), keys: sources::get_keys() },
            glib::clone!(
                #[weak(rename_to = repos)]
                self,
                move |loaded: Loaded| repos.loaded(loaded)
            ),
        );
    }

    fn loaded(self: &Rc<Self>, loaded: Loaded) {
        let visible = self.dialog.visible_page_name().map(|name| name.to_string());
        for page in self.pages.take() {
            self.dialog.remove(&page);
        }
        self.official.replace(Some(loaded.official.clone()));
        let pages = vec![self.official_page(&loaded.official), self.sources_page(&loaded.sources, true), self.sources_page(&loaded.sources, false), self.flatpak_page(&loaded.remotes), self.keys_page(&loaded.keys)];
        for page in &pages {
            self.dialog.add(page);
        }
        self.pages.replace(pages);
        match self.first_page.take().or(visible) {
            Some(name) if name == "mirrors" => {
                self.show_mirrors();
            }
            // (For testing: the mirrors page, and a press on "Test Again" once the first test is over.)
            Some(name) if name == "mirrors-again" => {
                let again = self.show_mirrors();
                glib::timeout_add_seconds_local_once(14, move || again.emit_clicked());
            }
            Some(name) => self.dialog.set_visible_page_name(&name),
            None => {}
        }
    }

    /// Makes a change apart; then says `what` (or what went wrong) and shows what is really set now.
    fn change(self: &Rc<Self>, what: String, work: impl FnOnce() -> Result<(), String> + Send + 'static) {
        apart(
            work,
            glib::clone!(
                #[weak(rename_to = repos)]
                self,
                move |result: Result<(), String>| {
                    match result {
                        Ok(()) => {
                            repos.changed.set(true);
                            repos.toast(&what);
                        }
                        Err(why) => repos.toast(&why),
                    }
                    repos.reload();
                }
            ),
        );
    }

    // ------------------------------------------------------------ Ubuntu's own sources

    fn official_page(self: &Rc<Self>, official: &Official) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::builder().title("Ubuntu").name("official").icon_name("distributor-logo-symbolic").build();

        let server = adw::PreferencesGroup::builder().title("Download server").build();
        page.add(&server);
        let mirror = adw::ActionRow::builder().title("Mirror").subtitle(plain(&official.mirror)).activatable(true).build();
        mirror.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
        mirror.connect_activated(glib::clone!(
            #[weak(rename_to = repos)]
            self,
            move |_| {
                repos.show_mirrors();
            }
        ));
        server.add(&mirror);

        // A switch that rewrites Ubuntu's sources with one thing turned on or off.
        let switch = |title: &str, subtitle: &str, active: bool, set: Rc<dyn Fn(&mut Official, bool)>| {
            let row = adw::SwitchRow::builder().title(title).subtitle(subtitle).active(active).build();
            row.connect_active_notify(glib::clone!(
                #[weak(rename_to = repos)]
                self,
                move |row| {
                    let Some(mut official) = repos.official.borrow().clone() else { return };
                    set(&mut official, row.is_active());
                    row.set_sensitive(false);
                    repos.change(format!("{} turned {}", row.title(), if row.is_active() { "on" } else { "off" }), move || sources::set_official(&official));
                }
            ));
            row
        };
        let in_list = |list: fn(&mut Official) -> &mut Vec<String>, key: &'static str| -> Rc<dyn Fn(&mut Official, bool)> {
            Rc::new(move |official, on| {
                let chosen = list(official);
                chosen.retain(|known| known != key);
                if on {
                    chosen.push(key.to_string());
                }
            })
        };

        let parts = adw::PreferencesGroup::builder().title("Components").description("What kinds of Ubuntu software to offer").build();
        page.add(&parts);
        for (key, title, subtitle) in COMPONENTS {
            let row = switch(title, subtitle, official.components.iter().any(|c| c == key), in_list(|o| &mut o.components, key));
            row.set_sensitive(key != "main");
            parts.add(&row);
        }
        let pockets = adw::PreferencesGroup::builder().title("Updates").description("Which Ubuntu updates to offer").build();
        page.add(&pockets);
        for (key, title, subtitle) in POCKETS {
            pockets.add(&switch(title, subtitle, official.pockets.iter().any(|p| p == key), in_list(|o| &mut o.pockets, key)));
        }
        let developers = adw::PreferencesGroup::builder().title("For developers").build();
        page.add(&developers);
        developers.add(&switch("Source code", "Download package sources with apt source", official.source_code, Rc::new(|official, on| official.source_code = on)));
        page
    }

    // ------------------------------------------------------------ mirrors

    /// The page to choose a mirror from: those of your country and the countries around it,
    /// each one's speed measured as you watch (a real download of about two seconds from each,
    /// one at a time), fastest first once all are known.
    fn show_mirrors(self: &Rc<Self>) -> gtk::Button {
        let group = adw::PreferencesGroup::builder().title("Mirrors near you").build();
        let again = gtk::Button::builder().icon_name("view-refresh-symbolic").tooltip_text("Test Again").build();
        push_page(&self.dialog, "Choose a Mirror", &group).pack_end(&again);
        let shown: Rc<RefCell<Vec<gtk::Widget>>> = Rc::default();
        let test = glib::clone!(
            #[weak(rename_to = repos)]
            self,
            #[weak]
            group,
            #[strong]
            shown,
            move |again: &gtk::Button| repos.test_mirrors(&group, again, &shown)
        );
        test(&again);
        again.connect_clicked(test);
        again
    }

    /// Fills the group: finds the mirrors, shows them, tests them, then puts the fastest first.
    fn test_mirrors(self: &Rc<Self>, group: &adw::PreferencesGroup, again: &gtk::Button, shown: &Rc<RefCell<Vec<gtk::Widget>>>) {
        let Some(official) = self.official.borrow().clone() else { return };
        for row in shown.take() {
            group.remove(&row);
        }
        again.set_sensitive(false);
        group.set_description(Some("Looking for mirrors…"));
        let spinner = adw::Spinner::builder().height_request(32).margin_top(24).build();
        group.add(&spinner);
        shown.borrow_mut().push(spinner.upcast());

        enum Said {
            Found(Vec<Mirror>),
            Tested(Tested),
        }
        // (The rows and their speeds, by the mirror's place in the list.)
        let rows: Rc<RefCell<Vec<(adw::ActionRow, gtk::Label)>>> = Rc::default();
        let speeds: Rc<RefCell<Vec<Option<f64>>>> = Rc::default();
        // (The mirrors themselves, for the row of one that turns out to have another address.)
        let found: Rc<RefCell<Vec<Mirror>>> = Rc::default();
        // (Those that do not work, and so have no row any more.)
        let gone: Rc<RefCell<Vec<bool>>> = Rc::default();
        // (How many answer, and how many of those have their speed.)
        let (answering, measured) = (Rc::new(Cell::new(0)), Rc::new(Cell::new(0)));
        // Leaving the page ends the test: it downloads a good deal.
        let stop = Arc::new(AtomicBool::new(false));
        let left = group.connect_unmap(glib::clone!(
            #[strong]
            stop,
            move |_| stop.store(true, Ordering::SeqCst)
        ));
        let (codename, current) = (official.codename.clone(), official.mirror.clone());
        apart_reporting(
            {
                let current = current.clone();
                move |tell: &mut dyn FnMut(Said)| {
                    let mirrors = sources::get_mirrors(&current);
                    tell(Said::Found(mirrors.clone()));
                    sources::test_mirrors(&mirrors, &codename, &stop, &mut |found| tell(Said::Tested(found)));
                }
            },
            glib::clone!(
                #[weak(rename_to = repos)]
                self,
                #[weak]
                group,
                #[strong]
                shown,
                #[strong]
                rows,
                #[strong]
                speeds,
                #[strong]
                answering,
                #[strong]
                measured,
                #[strong]
                gone,
                #[strong]
                found,
                move |said| match said {
                    Said::Found(mirrors) => {
                        found.replace(mirrors.clone());
                        for row in shown.take() {
                            group.remove(&row);
                        }
                        group.set_description(Some(&format!("Looking which of {} answer…", count(mirrors.len(), "mirror"))));
                        speeds.replace(vec![None; mirrors.len()]);
                        gone.replace(vec![false; mirrors.len()]);
                        for mirror in mirrors {
                            let (row, speed) = repos.mirror_row(&mirror, mirror.address == current);
                            group.add(&row);
                            shown.borrow_mut().push(row.clone().upcast());
                            rows.borrow_mut().push((row, speed));
                        }
                    }
                    Said::Tested(Tested::Moved(at, address)) => {
                        // A new row for its https address, to choose like any other: also when
                        // it is the one in use, whose http address is then no use any more.
                        let (mut rows, mut found) = (rows.borrow_mut(), found.borrow_mut());
                        let (Some(known), Some(mirror)) = (rows.get_mut(at), found.get_mut(at)) else { return };
                        mirror.address = address;
                        group.remove(&known.0);
                        shown.borrow_mut().retain(|row| row != known.0.upcast_ref::<gtk::Widget>());
                        *known = repos.mirror_row(mirror, false);
                        group.add(&known.0);
                        shown.borrow_mut().push(known.0.clone().upcast());
                    }
                    Said::Tested(Tested::Answers(at, answers)) => {
                        let rows = rows.borrow();
                        let Some((row, label)) = rows.get(at) else { return };
                        if answers {
                            answering.set(answering.get() + 1);
                        } else if row.widget_name() == "in-use" {
                            // (That the one in use does not work is worth knowing.)
                            label.set_label(&speed_text(None));
                        } else {
                            // One that cannot be chosen is not worth a row.
                            group.remove(row);
                            shown.borrow_mut().retain(|known| known != row.upcast_ref::<gtk::Widget>());
                            gone.borrow_mut()[at] = true;
                        }
                    }
                    Said::Tested(Tested::Again(at, speed)) => {
                        let rows = rows.borrow();
                        let Some((_, label)) = rows.get(at) else { return };
                        label.set_label(&speed_text(speed));
                        speeds.borrow_mut()[at] = speed;
                        group.set_description(Some("Measuring the slowest ones once more…"));
                        in_order(&group, &rows, &speeds.borrow(), &gone.borrow(), &shown);
                    }
                    Said::Tested(Tested::Speed(at, speed)) => {
                        let rows = rows.borrow();
                        let Some((row, label)) = rows.get(at) else { return };
                        label.set_label(&speed_text(speed));
                        // (The one in use is there to compare with, not to choose again.)
                        row.set_activatable(speed.is_some() && row.widget_name() != "in-use");
                        speeds.borrow_mut()[at] = speed;
                        measured.set(measured.get() + 1);
                        group.set_description(Some(&format!("Measuring speed, one at a time… {} of {}", measured.get(), answering.get())));
                        // The fastest so far on top, as each one is measured.
                        in_order(&group, &rows, &speeds.borrow(), &gone.borrow(), &shown);
                    }
                }
            ),
            glib::clone!(
                #[weak]
                group,
                #[weak]
                again,
                #[strong]
                shown,
                move |()| {
                    group.disconnect(left);
                    again.set_sensitive(true);
                    for row in shown.take() {
                        group.remove(&row);
                    }
                    let (rows, speeds) = (rows.borrow(), speeds.borrow());
                    if rows.is_empty() {
                        group.set_description(Some("Could not get the list of mirrors."));
                        return;
                    }
                    let gone = gone.borrow();
                    let left_out = gone.iter().filter(|gone| **gone).count();
                    let said = match left_out {
                        0 => "Fastest first, measured just now".to_string(),
                        1 => "Fastest first, measured just now · 1 that does not work is left out".to_string(),
                        n => format!("Fastest first, measured just now · {n} that do not work are left out"),
                    };
                    group.set_description(Some(&said));
                    in_order(&group, &rows, &speeds, &gone, &shown);
                }
            ),
        );
    }

    /// A mirror's row, and the label that tells its speed.
    fn mirror_row(self: &Rc<Self>, mirror: &Mirror, chosen: bool) -> (adw::ActionRow, gtk::Label) {
        let place = if mirror.country.is_empty() { mirror.address.clone() } else { format!("{}  ·  {}", mirror.country, mirror.address) };
        let row = adw::ActionRow::builder().title(host(&mirror.address)).subtitle(plain(&place)).subtitle_lines(1).build();
        let speed = gtk::Label::builder().label("…").css_classes(["dim-label", "numeric"]).build();
        row.add_suffix(&speed);
        if chosen {
            row.set_widget_name("in-use");
            row.add_suffix(&gtk::Image::builder().icon_name("object-select-symbolic").tooltip_text("In use now").build());
        }
        let address = mirror.address.clone();
        row.connect_activated(glib::clone!(
            #[weak(rename_to = repos)]
            self,
            move |_| {
                let Some(mut official) = repos.official.borrow().clone() else { return };
                official.mirror = address.clone();
                repos.dialog.pop_subpage();
                repos.change(format!("Now downloading from {}", host(&address)), move || sources::set_official(&official));
            }
        ));
        (row, speed)
    }

    // ------------------------------------------------------------ PPAs and additional repositories

    /// A row of something that can be switched off or removed.
    fn switched_row(self: &Rc<Self>, title: &str, detail: &str, enabled: bool, switch_it: impl Fn(bool) -> Result<(), String> + Send + Clone + 'static, remove_it: impl Fn() -> Result<(), String> + Send + Clone + 'static) -> adw::ActionRow {
        let row = row(&plain(title), detail);
        let name = title.to_string();
        let remove = trash_button();
        remove.connect_clicked(glib::clone!(
            #[weak(rename_to = repos)]
            self,
            #[strong]
            name,
            move |_| {
                let (remove_it, name) = (remove_it.clone(), name.clone());
                repos.confirm_remove(&name.clone(), "Its updates stop. Apps installed from it stay installed.", move |repos| repos.change(format!("{name} removed"), remove_it.clone()));
            }
        ));
        let switch = gtk::Switch::builder().active(enabled).valign(gtk::Align::Center).build();
        switch.connect_active_notify(glib::clone!(
            #[weak(rename_to = repos)]
            self,
            move |switch| {
                switch.set_sensitive(false);
                let (on, switch_it) = (switch.is_active(), switch_it.clone());
                repos.change(format!("{name} turned {}", if on { "on" } else { "off" }), move || switch_it(on));
            }
        ));
        row.add_suffix(&remove);
        row.add_suffix(&switch);
        row.set_activatable_widget(Some(&switch));
        row
    }

    fn sources_page(self: &Rc<Self>, sources: &[Source], ppa: bool) -> adw::PreferencesPage {
        let (page, group, add) = if ppa {
            (
                adw::PreferencesPage::builder().title("PPAs").name("ppas").icon_name("system-users-symbolic").build(),
                adw::PreferencesGroup::builder().title("PPAs").description("Personal package archives from Launchpad").build(),
                add_button("Add PPA…"),
            )
        } else {
            (
                adw::PreferencesPage::builder().title("Additional").name("additional").icon_name("application-x-addon-symbolic").build(),
                adw::PreferencesGroup::builder().title("Additional repositories").description("Apps from other publishers' own repositories").build(),
                add_button("Add Repository…"),
            )
        };
        add.connect_clicked(glib::clone!(
            #[weak(rename_to = repos)]
            self,
            move |_| if ppa { repos.add_ppa() } else { repos.add_repository() }
        ));
        group.set_header_suffix(Some(&add));
        page.add(&group);
        let mine: Vec<&Source> = sources.iter().filter(|source| source.ppa.is_empty() != ppa).collect();
        if mine.is_empty() {
            group.add(&nothing("None yet"));
        }
        for source in mine {
            let (file, other) = (source.file.clone(), source.file.clone());
            group.add(&self.switched_row(&source.name, &source.detail, source.enabled, move |on| run_helper(&["repo-enable", &file, if on { "on" } else { "off" }]), move || run_helper(&["repo-remove", &other])));
        }
        page
    }

    fn confirm_remove(self: &Rc<Self>, name: &str, body: &str, action: impl Fn(&Rc<Repos>) + 'static) {
        let weak = Rc::downgrade(self);
        crate::kit::confirm(&self.dialog.page, &format!("Remove {name}?"), body, "Remove", true, move || {
            if let Some(repos) = weak.upgrade() {
                action(&repos);
            }
        });
    }

    /// A small form; `on_ok` gets the entered texts. `key_field`: the row that can also take a chosen file.
    fn ask(self: &Rc<Self>, heading: &str, body: &str, fields: &[&str], key_field: Option<usize>, on_ok: impl Fn(&Rc<Repos>, Vec<String>) + 'static) {
        let rows: Vec<adw::EntryRow> = fields.iter().map(|label| adw::EntryRow::builder().title(*label).build()).collect();
        if let Some(row) = key_field.and_then(|at| rows.get(at)) {
            let choose = gtk::Button::builder().icon_name("document-open-symbolic").valign(gtk::Align::Center).css_classes(["flat"]).tooltip_text("Choose a key file…").build();
            choose.connect_clicked(glib::clone!(
                #[weak]
                row,
                move |button| {
                    let parent = button.root().and_downcast::<gtk::Window>();
                    gtk::FileDialog::builder().title("Signing key").build().open(parent.as_ref(), gio::Cancellable::NONE, move |chosen| {
                        if let Some(path) = chosen.ok().and_then(|file| file.path()) {
                            row.set_text(&path.to_string_lossy());
                        }
                    });
                }
            ));
            row.add_suffix(&choose);
        }
        let dialog = adw::AlertDialog::new(Some(heading), Some(body));
        dialog.set_extra_child(Some(&boxed(&rows)));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("add", "Add");
        dialog.set_response_appearance("add", adw::ResponseAppearance::Suggested);
        dialog.connect_response(
            Some("add"),
            glib::clone!(
                #[weak(rename_to = repos)]
                self,
                move |_, _| on_ok(&repos, rows.iter().map(|row| row.text().trim().to_string()).collect())
            ),
        );
        dialog.present(Some(&self.dialog.page));
    }

    fn add_ppa(self: &Rc<Self>) {
        self.ask("Add PPA", "Its name as shown on Launchpad, for example ppa:git-core/ppa", &["ppa:user/name"], None, |repos, values| {
            let name = if values[0].starts_with("ppa:") { values[0].clone() } else { format!("ppa:{}", values[0]) };
            repos.change(format!("{name} added"), move || run_helper(&["ppa-add", &name]));
        });
    }

    fn add_repository(self: &Rc<Self>) {
        let fields = ["Short name, e.g. spotify", "Address (https://…)", "Suite, e.g. stable", "Components, e.g. main", "Signing key: https address or file"];
        self.ask("Add Repository", "Find these on the publisher's Linux install page", &fields, Some(4), |repos, values| {
            let name = values[0].clone();
            repos.change(format!("{name} added"), move || {
                let parts: Vec<&str> = values[3].split_whitespace().collect();
                sources::add_repository(&values[0].to_lowercase(), &values[1], &values[2], &parts, &values[4])
            });
        });
    }

    // ------------------------------------------------------------ Flatpak

    fn flatpak_page(self: &Rc<Self>, remotes: &[Remote]) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::builder().title("Flatpak").name("flatpak").icon_name("package-x-generic-symbolic").build();
        let group = adw::PreferencesGroup::builder().title("Flatpak remotes").description("Where Flatpak apps come from").build();
        let add = add_button("Add Remote…");
        add.connect_clicked(glib::clone!(
            #[weak(rename_to = repos)]
            self,
            move |_| repos.add_remote()
        ));
        group.set_header_suffix(Some(&add));
        page.add(&group);
        if remotes.is_empty() {
            group.add(&nothing("None yet"));
        }
        for remote in remotes {
            let (name, other) = (remote.name.clone(), remote.name.clone());
            group.add(&self.switched_row(&remote.title, &remote.url, remote.enabled, move |on| run_flatpak(&["remote-modify", "--system", if on { "--enable" } else { "--disable" }, &name]), move || run_flatpak(&["remote-delete", "--system", &other])));
        }
        page
    }

    fn add_remote(self: &Rc<Self>) {
        self.ask("Add Flatpak Remote", "Use the .flatpakrepo link from its website", &["Short name, e.g. flathub-beta", "Address of the .flatpakrepo file"], None, |repos, values| {
            let name = values[0].clone();
            repos.change(format!("{name} added"), move || {
                let mut args = vec!["remote-add", "--system", "--if-not-exists"];
                if values[1].ends_with(".flatpakrepo") {
                    args.push("--from");
                }
                args.extend([values[0].as_str(), values[1].as_str()]);
                run_flatpak(&args)
            });
        });
    }

    // ------------------------------------------------------------ signing keys

    fn keys_page(self: &Rc<Self>, keys: &[Key]) -> adw::PreferencesPage {
        let page = adw::PreferencesPage::builder().title("Keys").name("keys").icon_name("dialog-password-symbolic").build();
        let group = adw::PreferencesGroup::builder().title("Signing keys").description("Every download is checked against its source's key").build();
        page.add(&group);
        let soon = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64()) + KEY_WARN_DAYS * 86_400.0;
        if keys.is_empty() {
            group.add(&nothing("None found"));
        }
        for key in keys {
            let title = if !key.used_by.is_empty() {
                key.used_by.join(", ")
            } else if key.shared() {
                "Sources without a key of their own".to_string()
            } else {
                "Not used by any source".to_string()
            };
            let state = if !key.problem.is_empty() {
                key.problem.clone()
            } else if key.expires > 0.0 {
                format!("Expires on {}", nice_day_of(key.expires))
            } else {
                "Never expires".to_string()
            };
            let row = row(&plain(&title), &format!("{}  ·  {state}", key.owner));
            row.set_tooltip_text(Some(if key.path.is_empty() { "Written inside the source's own file" } else { &key.path }));
            if !key.problem.is_empty() || (key.expires > 0.0 && key.expires < soon) {
                row.add_suffix(&gtk::Image::builder().icon_name("dialog-warning-symbolic").css_classes(["warning"]).build());
            }
            if key.removable {
                let remove = trash_button();
                remove.connect_clicked(glib::clone!(
                    #[weak(rename_to = repos)]
                    self,
                    #[strong]
                    key,
                    move |_| {
                        let key = key.clone();
                        repos.confirm_remove(&format!("the key of {}", key.owner), "No source uses it. A copy is kept in /var/backups/updates-app.", move |repos| {
                            let key = key.clone();
                            repos.change("Key removed".to_string(), move || sources::remove_key(&key));
                        });
                    }
                ));
                row.add_suffix(&remove);
            }
            group.add(&row);
        }
        page
    }
}
