//! The Software Updater's Updates and History tabs, the restart reminder, and the new-Ubuntu
//! notice that the System tab shows.
//! It is also what the update pages and the tools' dialogs know of the window (toasts, the
//! tab's count, "read everything again").

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use updates_core::dates::nice_day;
use updates_core::{backend, prefs};

use crate::history::HistoryPage;
use crate::kit::{apart, start};
use crate::tools::Kind;
use crate::updates::UpdatesPage;
use crate::{repos, settings, tools};

/// The big check on the "up to date" screen is green.
pub const CSS: &str = "statuspage.up-to-date image.icon { color: var(--success-color); opacity: 1; }
row.picked { background-color: color-mix(in srgb, var(--accent-bg-color) 22%, transparent); }";

pub struct Host {
    pub window: adw::ApplicationWindow,
    /// The window's pages: the tools open as pages on top of its tabs (pane.rs).
    pub pages: adw::NavigationView,
    toasts: adw::ToastOverlay,
    /// What the Updates tab shows.
    pub root: gtk::Box,
    updates: Rc<UpdatesPage>,
    history: Rc<HistoryPage>,
    /// The tab itself, for its count of updates.
    tab: RefCell<Option<adw::ViewStackPage>>,
    restart_banner: adw::Banner,
    /// On the System tab, shown only when a new Ubuntu version is out.
    pub release_group: adw::PreferencesGroup,
    release_row: adw::ActionRow,
    working: Cell<bool>,
}

impl Host {
    pub fn new(window: &adw::ApplicationWindow, pages: &adw::NavigationView, toasts: &adw::ToastOverlay) -> Rc<Host> {
        let this = Rc::new_cyclic(|weak| {
            let updates = UpdatesPage::new(weak.clone());
            let history = HistoryPage::new();
            let restart_banner = adw::Banner::new("Restart to finish installing updates");
            restart_banner.set_button_label(Some("Restart…"));
            // (On the System tab, not over the updates: a new Ubuntu is news, not a chore.)
            let release_row = adw::ActionRow::builder().title("A new Ubuntu version is available").build();
            release_row.add_prefix(&gtk::Image::from_icon_name("software-update-urgent-symbolic"));
            let upgrade = gtk::Button::builder().label("Upgrade…").valign(gtk::Align::Center).build();
            release_row.add_suffix(&upgrade);
            let release_group = adw::PreferencesGroup::builder().title("Ubuntu").visible(false).build();
            release_group.add(&release_row);
            upgrade.connect_clicked(|_| {
                let command = std::env::var("UPDATES_UPGRADE_CMD").unwrap_or_else(|_| "sudo do-release-upgrade".to_string());
                start("ptyxis", &["--new-window", "--", "bash", "-c", &format!("{command}; echo; read -rp 'Press Enter to close this window.'")]);
            });
            Host {
                window: window.clone(),
                pages: pages.clone(),
                toasts: toasts.clone(),
                root: gtk::Box::new(gtk::Orientation::Vertical, 0),
                updates,
                history,
                tab: RefCell::default(),
                restart_banner,
                release_group,
                release_row,
                working: Cell::new(false),
            }
        });

        // GNOME's own restart dialog, which lets you cancel.
        this.restart_banner.connect_button_clicked(|_| start("gnome-session-quit", &["--reboot"]));
        this.root.append(&this.restart_banner);
        this.updates.root.set_vexpand(true);
        this.root.append(&this.updates.root);

        let actions: [(&str, fn(&Rc<Host>)); 5] = [
            ("refresh", |host| host.refresh_all(true)),
            ("repositories", |host| host.show_repositories(None)),
            ("kernels", Host::show_kernels),
            ("maintenance", Host::show_maintenance),
            ("preferences", |host| host.show_preferences(None)),
        ];
        for (name, run) in actions {
            let action = gio::SimpleAction::new(name, None);
            action.connect_activate(glib::clone!(
                #[weak]
                this,
                move |_, _| run(&this)
            ));
            this.window.add_action(&action);
        }
        let sort = gio::SimpleAction::new_stateful("sort", Some(glib::VariantTy::STRING), &this.updates.sort_by().to_variant());
        sort.connect_activate(glib::clone!(
            #[weak]
            this,
            move |action, value| {
                if let Some(by) = value.and_then(|value| value.str()) {
                    action.set_state(&by.to_variant());
                    this.updates.set_sort(by);
                }
            }
        ));
        this.window.add_action(&sort);

        // Like the top-bar icon: download fresh lists first if they are older than your checking interval.
        this.refresh_all(backend::lists_age() > (prefs::load().check_every * 3600) as f64);
        apart(
            || (backend::new_ubuntu_release(), backend::ubuntu_support_end()),
            glib::clone!(
                #[weak]
                this,
                move |(version, support): (Option<String>, Option<(String, String)>)| {
                    let Some(version) = version else { return };
                    this.release_row.set_title(&format!("Ubuntu {version} is available"));
                    if let Some((current, until)) = support {
                        this.release_row.set_subtitle(&format!("Ubuntu {current}, on this computer now, is supported until {}", nice_day(&until)));
                    }
                    this.release_group.set_visible(true);
                }
            ),
        );
        this
    }

    /// The window tells the tab which one it is, so the tab can show how many updates wait.
    pub fn set_tab(&self, tab: adw::ViewStackPage) {
        self.tab.replace(Some(tab));
    }

    /// What the History tab shows.
    pub fn history_root(&self) -> &gtk::Box {
        &self.history.root
    }

    /// Opens the list of updates under the summary.
    pub fn show_details(&self) {
        self.updates.set_details(true);
    }

    /// The Updates tab's content (for test pictures).
    pub fn shown(&self) -> Option<gtk::Widget> {
        Some(self.updates.root.clone().upcast())
    }

    // ---------------------------------------------------------------- refresh

    pub fn refresh_all(self: &Rc<Self>, fresh_lists: bool) {
        self.updates.refresh(fresh_lists);
        self.history.refresh();
        // (Which packages asked for it means little to most people: just that it is needed.)
        self.restart_banner.set_revealed(backend::restart_needed().is_some());
    }

    pub fn set_update_count(&self, n: usize) {
        if let Some(tab) = self.tab.borrow().as_ref() {
            tab.set_badge_number(n as u32);
            tab.set_needs_attention(n > 0);
        }
    }

    /// While updates are being installed there is no checking for new ones.
    pub fn set_working(&self, working: bool) {
        self.working.set(working);
        if let Some(refresh) = self.window.lookup_action("refresh").and_downcast::<gio::SimpleAction>() {
            refresh.set_enabled(!working);
        }
    }

    /// Updates are being installed right now.
    pub fn working(&self) -> bool {
        self.working.get()
    }

    /// (for test pictures)
    pub fn press_install(&self) {
        self.updates.press_install();
    }

    pub fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    // ---------------------------------------------------------------- dialogs

    pub fn show_repositories(self: &Rc<Self>, page: Option<&str>) {
        repos::show(self, page);
    }

    pub fn show_kernels(self: &Rc<Self>) {
        tools::show(self, Kind::Kernels);
    }

    pub fn show_maintenance(self: &Rc<Self>) {
        tools::show(self, Kind::Maintenance);
    }

    pub fn show_preferences(self: &Rc<Self>, page: Option<&str>) {
        settings::show(self, page);
    }
}
