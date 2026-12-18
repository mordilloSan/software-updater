//! Linux Kernels and Maintenance: two pages of the Software Updater's window (pane.rs) that
//! show what was found and look again after every change.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use updates_core::backend::run_helper;
use updates_core::care::{self, Checkup};
use updates_core::kernels::{self, Kernel, Offer};

use crate::kit::{apart, confirm, count, listed, nothing, plain, push_page, size, trash_button};
use crate::host::Host;
use crate::pane::Pane;

#[derive(Clone, Copy, PartialEq)]
pub enum Kind {
    Kernels,
    Maintenance,
}

pub struct Tool {
    kind: Kind,
    /// Its page in the window (it was a dialog once, hence the name).
    dialog: Pane,
    window: Weak<Host>,
    page: RefCell<Option<adw::PreferencesPage>>,
    /// Something was changed: the window's lists are read again when the page is left.
    changed: Cell<bool>,
}

type Work = Box<dyn FnOnce() -> Result<(), String> + Send>;

pub fn show(window: &Rc<Host>, kind: Kind) {
    let title = match kind {
        Kind::Kernels => "Linux Kernels",
        Kind::Maintenance => "Maintenance",
    };
    let dialog = Pane::new(&window.pages, title);
    let tool = Rc::new(Tool { kind, dialog: dialog.clone(), window: Rc::downgrade(window), page: RefCell::default(), changed: Cell::new(false) });
    let waiting = adw::PreferencesGroup::new();
    waiting.add(&adw::Spinner::builder().height_request(32).margin_top(48).build());
    tool.show_page(&[waiting]);
    tool.reload();
    let keep = RefCell::new(Some(tool));
    dialog.connect_closed(move || {
        if let Some(tool) = keep.take() {
            if tool.changed.get() {
                if let Some(window) = tool.window.upgrade() {
                    window.refresh_all(false);
                }
            }
        }
    });
    dialog.present();
}

impl Tool {
    fn toast(&self, text: &str) {
        self.dialog.add_toast(adw::Toast::new(text));
    }

    fn show_page(&self, groups: &[adw::PreferencesGroup]) {
        let page = adw::PreferencesPage::new();
        for group in groups {
            page.add(group);
        }
        if let Some(old) = self.page.replace(Some(page.clone())) {
            self.dialog.remove(&old);
        }
        self.dialog.add(&page);
    }

    fn set_sensitive(&self, on: bool) {
        if let Some(page) = self.page.borrow().as_ref() {
            page.set_sensitive(on);
        }
    }

    fn reload(self: &Rc<Self>) {
        match self.kind {
            Kind::Kernels => apart(
                || (kernels::get_kernels(), kernels::get_offers()),
                glib::clone!(
                    #[weak(rename_to = tool)]
                    self,
                    move |(installed, offers): (Vec<Kernel>, Vec<Offer>)| tool.show_page(&tool.kernel_groups(&installed, &offers))
                ),
            ),
            Kind::Maintenance => apart(
                care::checkup,
                glib::clone!(
                    #[weak(rename_to = tool)]
                    self,
                    move |found: Checkup| tool.show_page(&tool.maintenance_groups(Rc::new(found)))
                ),
            ),
        }
    }

    /// Makes a change apart, says how it went, then shows the new state.
    fn act(self: &Rc<Self>, doing: &str, done: String, work: Work) {
        self.set_sensitive(false);
        let working = adw::Toast::builder().title(doing).timeout(0).build();
        self.dialog.add_toast(working.clone());
        apart(
            work,
            glib::clone!(
                #[weak(rename_to = tool)]
                self,
                move |result: Result<(), String>| {
                    working.dismiss();
                    match result {
                        Ok(()) => {
                            tool.changed.set(true);
                            tool.toast(&done);
                        }
                        Err(why) => tool.toast(&why),
                    }
                    tool.reload();
                }
            ),
        );
    }

    /// Asks first; on yes, makes the change as `act` does.
    fn ask(self: &Rc<Self>, heading: &str, body: &str, label: &str, destructive: bool, doing: String, done: String, work: impl Fn() -> Result<(), String> + Send + Clone + 'static) {
        let weak = Rc::downgrade(self);
        confirm(&self.dialog.page, heading, body, label, destructive, move || {
            if let Some(tool) = weak.upgrade() {
                tool.act(&doing, done.clone(), Box::new(work.clone()));
            }
        });
    }

    // ---------------------------------------------------------------- kernels

    fn kernel_groups(self: &Rc<Self>, installed: &[Kernel], offers: &[Offer]) -> Vec<adw::PreferencesGroup> {
        let group = adw::PreferencesGroup::builder().title("Installed kernels").description("Automatic updates keep the newest two and remove older ones.").build();
        for kernel in installed {
            let spare = !kernel.running && !kernel.newest;
            let mut notes = Vec::new();
            if kernel.running {
                notes.push("In use".to_string());
            }
            if kernel.newest && !kernel.running {
                notes.push("Newest, starts at the next restart".to_string());
            }
            if spare {
                notes.push("Older, kept as a spare".to_string());
            }
            notes.push(size(kernel.size));
            let row = adw::ActionRow::builder().title(&kernel.release).subtitle(notes.join(" · ")).subtitle_lines(1).build();
            if spare {
                let remove = trash_button();
                let (release, freed, only_spare) = (kernel.release.clone(), size(kernel.size), installed.len() <= 2);
                remove.connect_clicked(glib::clone!(
                    #[weak(rename_to = tool)]
                    self,
                    move |_| {
                        let spare = if only_spare { "It is your only spare: if the newest kernel ever fails to start, nothing is left to fall back on." } else { "The other kernels stay." };
                        let name = release.clone();
                        tool.ask(&format!("Remove kernel {release}?"), &format!("Frees {freed}. {spare}"), "Remove", true, format!("Removing kernel {release}…"), format!("Kernel {release} removed"), move || kernels::remove_kernel(&name));
                    }
                ));
                row.add_suffix(&remove);
            }
            group.add(&row);
        }
        if installed.is_empty() {
            group.add(&nothing("None found"));
        }
        if offers.is_empty() {
            return vec![group];
        }
        let others = adw::PreferencesGroup::builder().title("Other versions").description("Other builds of your kernel, from Ubuntu. They get no updates.").build();
        for offer in offers {
            let row = adw::ActionRow::builder().title(&offer.release).subtitle(format!("Version {}", offer.version)).subtitle_lines(1).build();
            let install = gtk::Button::builder().label("Install").valign(gtk::Align::Center).build();
            install.connect_clicked(glib::clone!(
                #[weak(rename_to = tool)]
                self,
                #[strong]
                offer,
                move |_| tool.ask_install(&offer)
            ));
            row.add_suffix(&install);
            others.add(&row);
        }
        vec![group, others]
    }

    /// Works out what it takes first (the download), then asks.
    fn ask_install(self: &Rc<Self>, offer: &Offer) {
        self.set_sensitive(false);
        let (release, newer) = (offer.release.clone(), offer.newer);
        apart(
            {
                let release = release.clone();
                move || kernels::plan(&release)
            },
            glib::clone!(
                #[weak(rename_to = tool)]
                self,
                move |plan: kernels::Plan| {
                    tool.set_sensitive(true);
                    if !plan.remove.is_empty() {
                        tool.toast(&format!("Not possible: it would remove {}", listed(&plan.remove, 3)));
                        return;
                    }
                    if plan.install.is_empty() {
                        tool.toast("Not possible: nothing to install");
                        return;
                    }
                    let start = if newer { "It is newer than your kernels, so it starts at the next restart." } else { "It does not start by itself: choose it under “Advanced options for Ubuntu” at startup." };
                    let name = release.clone();
                    tool.ask(
                        &format!("Install kernel {release}?"),
                        &format!("Downloads {} ({}). {start}", size(plan.download), count(plan.install.len(), "package")),
                        "Install",
                        false,
                        format!("Installing kernel {release}… this takes a few minutes"),
                        format!("Kernel {release} installed"),
                        move || kernels::install_kernel(&name),
                    );
                }
            ),
        );
    }

    // ---------------------------------------------------------------- maintenance

    fn maintenance_groups(self: &Rc<Self>, found: Rc<Checkup>) -> Vec<adw::PreferencesGroup> {
        let c = &found;
        // A row that says what was found, with a button when there is something to do about it.
        let add = |group: &adw::PreferencesGroup, title: &str, subtitle: String, button: Option<&str>, action: Box<dyn Fn(&Rc<Tool>)>| {
            let row = adw::ActionRow::builder().title(title).subtitle(plain(&subtitle)).subtitle_lines(1).build();
            if let Some(label) = button {
                let button = gtk::Button::builder().label(label).valign(gtk::Align::Center).build();
                button.connect_clicked(glib::clone!(
                    #[weak(rename_to = tool)]
                    self,
                    move |_| action(&tool)
                ));
                row.add_suffix(&button);
            }
            group.add(&row);
            row
        };
        let helper = |command: &'static str| move || run_helper(&[command]);
        let none = || "None".to_string();

        let clean = adw::PreferencesGroup::builder().title("Clean up").description("Frees disk space. Nothing you use is removed.").build();
        add(
            &clean,
            "Downloaded package files",
            if c.cache > 0 { format!("{}, already installed", size(c.cache)) } else { none() },
            (c.cache > 0).then_some("Clear"),
            Box::new(move |tool| tool.act("Clearing…", "Downloaded files cleared".to_string(), Box::new(helper("clean-cache")))),
        );
        let packages = count(c.unneeded.len(), "package");
        add(
            &clean,
            "Packages no longer needed",
            if c.unneeded.is_empty() { none() } else { format!("{packages}: {}", listed(&c.unneeded, 3)) },
            (!c.unneeded.is_empty()).then_some("Remove"),
            Box::new(glib::clone!(
                #[strong]
                found,
                move |tool| tool.ask(&format!("Remove {packages}?"), &listed(&found.unneeded, 12), "Remove", true, "Removing…".to_string(), format!("{packages} removed"), helper("autoremove"))
            )),
        );
        add(
            &clean,
            "Leftover settings",
            if c.leftovers.is_empty() { none() } else { format!("Of {}: {}", count(c.leftovers.len(), "removed package"), listed(&c.leftovers, 3)) },
            (!c.leftovers.is_empty()).then_some("Remove"),
            Box::new(glib::clone!(
                #[strong]
                found,
                move |tool| tool.ask("Remove leftover settings?", &format!("System-wide settings of {}. Your own files stay.", listed(&found.leftovers, 12)), "Remove", true, "Removing…".to_string(), "Leftover settings removed".to_string(), helper("purge-leftovers"))
            )),
        );

        let check = adw::PreferencesGroup::builder().title("Check").description("Problems that can get in the way of updates").build();
        add(
            &check,
            "Broken packages",
            if c.broken.is_empty() { "None found".to_string() } else { c.broken.clone() },
            (!c.broken.is_empty()).then_some("Fix"),
            Box::new(move |tool| tool.act("Repairing…", "Packages repaired".to_string(), Box::new(helper("fix-broken")))),
        );
        add(
            &check,
            "Sources listed twice",
            c.duplicates.first().map_or("None found".to_string(), |first| format!("{} found: {first}", c.duplicates.len())),
            (!c.duplicates.is_empty()).then_some("Open Repositories"),
            Box::new(|tool| tool.open_repositories("additional")),
        );
        add(
            &check,
            "Signing keys",
            c.keys.first().map_or("None missing or expired".to_string(), |first| format!("{} found: {first}", c.keys.len())),
            (!c.keys.is_empty()).then_some("Open Repositories"),
            Box::new(|tool| tool.open_repositories("keys")),
        );
        let foreign = add(
            &check,
            "Packages from no source",
            if c.foreign.is_empty() { "None found".to_string() } else { format!("{} that get no updates", count(c.foreign.len(), "installed package")) },
            None,
            Box::new(|_| {}),
        );
        if !c.foreign.is_empty() {
            foreign.set_activatable(true);
            foreign.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
            foreign.connect_activated(glib::clone!(
                #[weak(rename_to = tool)]
                self,
                #[strong]
                found,
                move |_| tool.show_foreign(&found.foreign)
            ));
        }
        vec![clean, check]
    }

    /// Opens Software Repositories on top (the back arrow returns here).
    fn open_repositories(&self, page: &str) {
        if let Some(window) = self.window.upgrade() {
            crate::repos::show(&window, Some(page));
        }
    }

    fn show_foreign(self: &Rc<Self>, packages: &[(String, String)]) {
        let group = adw::PreferencesGroup::builder().title("Packages from no source").description("Installed by hand or from a source you removed").build();
        for (name, version) in packages {
            let row = adw::ActionRow::builder().title(plain(name)).subtitle(plain(version)).subtitle_lines(1).build();
            let remove = trash_button();
            remove.connect_clicked(glib::clone!(
                #[weak(rename_to = tool)]
                self,
                #[strong]
                name,
                move |_| {
                    let weak = Rc::downgrade(&tool);
                    let name = name.clone();
                    confirm(&tool.dialog.page, &format!("Remove {name}?"), "The app or package is uninstalled. Your own files stay.", "Remove", true, move || {
                        let Some(tool) = weak.upgrade() else { return };
                        tool.dialog.pop_subpage();
                        let package = name.clone();
                        tool.act(&format!("Removing {name}…"), format!("{name} removed"), Box::new(move || care::remove_package(&package)));
                    });
                }
            ));
            row.add_suffix(&remove);
            group.add(&row);
        }
        push_page(&self.dialog, "Packages From No Source", &group);
    }
}
