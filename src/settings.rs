//! Preferences: what updates itself automatically, the top-bar icon, and what is held back.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::glib;
use updates_core::backend::{self, AutoSettings, Held, BATTERY_DEFAULT, PLUGGED_ONLY};
use updates_core::dates::{nice_date, nice_when};
use updates_core::history::{self, Run};
use updates_core::prefs::{self, Prefs, CHECK_CHOICES};

use crate::kit::{add_button, apart, boxed, count, nothing, plain};
use crate::host::Host;

const CHECK_TITLES: [&str; 4] = ["Every hour", "Every 4 hours", "Every 12 hours", "Once a day"];
const BATTERY_CHOICES: [(u32, &str); 5] = [(0, "At any charge"), (25, "At 25% or more"), (50, "At 50% or more"), (75, "At 75% or more"), (PLUGGED_ONLY, "Only when plugged in")];

pub struct Settings {
    dialog: adw::PreferencesDialog,
    window: Weak<Host>,
    /// True while showing loaded values (changes of switches are then not yours).
    loading: Cell<bool>,
    security_row: adw::SwitchRow,
    deb_row: adw::SwitchRow,
    flatpak_row: adw::SwitchRow,
    battery_row: adw::ComboRow,
    last_row: adw::ActionRow,
    next_row: adw::ActionRow,
    check_row: adw::ComboRow,
    icon_row: adw::SwitchRow,
    notify_row: adw::SwitchRow,
    held_group: adw::PreferencesGroup,
    held_rows: RefCell<Vec<adw::ActionRow>>,
    hold_button: gtk::Button,
}

/// Opens the Preferences dialog (on its "held" page, if asked).
pub fn show(window: &Rc<Host>, page_name: Option<&str>) {
    let dialog = adw::PreferencesDialog::builder().title("Preferences").search_enabled(false).build();

    let general = adw::PreferencesPage::builder().title("General").name("general").icon_name("emblem-system-symbolic").build();
    let auto = adw::PreferencesGroup::builder().title("Automatic updates").description("Installed daily in the background, without restarting.").build();
    general.add(&auto);
    let security_row = adw::SwitchRow::builder().title("Security updates").subtitle("Fixes for security problems. Recommended.").build();
    let deb_row = adw::SwitchRow::builder().title("All other .deb updates").subtitle("Ubuntu fixes, Firefox, VS Code, Claude and other apps").build();
    let flatpak_row = adw::SwitchRow::builder().title("Flatpak apps").subtitle("Apps installed from Flathub").build();
    let battery_row = adw::ComboRow::builder().title("On battery").model(&gtk::StringList::new(&BATTERY_CHOICES.map(|(_, title)| title))).build();
    let last_row = adw::ActionRow::builder().title("Last automatic update").subtitle("…").build();
    let next_row = adw::ActionRow::builder().title("Next automatic update").subtitle("…").build();
    auto.add(&security_row);
    auto.add(&deb_row);
    auto.add(&flatpak_row);
    auto.add(&battery_row);
    auto.add(&last_row);
    auto.add(&next_row);

    let mine = adw::PreferencesGroup::builder().title("Top bar and notifications").description("Restart and new-Ubuntu reminders are always shown.").build();
    general.add(&mine);
    let check_row = adw::ComboRow::builder().title("Look for new updates").model(&gtk::StringList::new(&CHECK_TITLES)).build();
    let icon_row = adw::SwitchRow::builder().title("Show the top-bar icon only when something needs you").subtitle("Off: always visible, like in Linux Mint").build();
    let notify_row = adw::SwitchRow::builder().title("Notify after automatic updates").build();
    mine.add(&check_row);
    mine.add(&icon_row);
    mine.add(&notify_row);

    // A second page of the dialog.
    let held_page = adw::PreferencesPage::builder().title("Held Back").name("held").icon_name("changes-prevent-symbolic").build();
    let held_group = adw::PreferencesGroup::builder().title("Held back").description("Packages and apps you chose not to update").build();
    held_page.add(&held_group);
    let hold_button = add_button("Hold Back a Package…");
    held_group.set_header_suffix(Some(&hold_button));

    dialog.add(&general);
    dialog.add(&held_page);
    if let Some(name) = page_name {
        dialog.set_visible_page_name(name);
    }

    let settings = Rc::new(Settings {
        dialog: dialog.clone(),
        window: Rc::downgrade(window),
        loading: Cell::new(false),
        security_row,
        deb_row,
        flatpak_row,
        battery_row,
        last_row,
        next_row,
        check_row,
        icon_row,
        notify_row,
        held_group,
        held_rows: RefCell::default(),
        hold_button,
    });
    for (row, command) in [(&settings.security_row, "security"), (&settings.deb_row, "deb"), (&settings.flatpak_row, "flatpak")] {
        row.connect_active_notify(glib::clone!(
            #[weak]
            settings,
            move |row| settings.change(command, if row.is_active() { "on" } else { "off" }.to_string())
        ));
    }
    settings.battery_row.connect_selected_notify(glib::clone!(
        #[weak]
        settings,
        move |row| settings.change("battery", BATTERY_CHOICES[(row.selected() as usize).min(BATTERY_CHOICES.len() - 1)].0.to_string())
    ));
    settings.check_row.connect_selected_notify(glib::clone!(
        #[weak]
        settings,
        move |row| {
            if !settings.loading.get() {
                prefs::save("check_every", &CHECK_CHOICES[(row.selected() as usize).min(CHECK_CHOICES.len() - 1)].to_string());
            }
        }
    ));
    for (row, key) in [(&settings.icon_row, "icon_only_when_needed"), (&settings.notify_row, "notify_installed")] {
        row.connect_active_notify(glib::clone!(
            #[weak]
            settings,
            move |row| {
                if !settings.loading.get() {
                    prefs::save(key, if row.is_active() { "true" } else { "false" });
                }
            }
        ));
    }
    settings.hold_button.connect_clicked(glib::clone!(
        #[weak]
        settings,
        move |_| settings.ask_hold()
    ));
    settings.refresh();
    // The dialog keeps its own state until it is closed (everything else only points at it loosely).
    let keep = RefCell::new(Some(settings));
    dialog.connect_closed(move |_| drop(keep.take()));
    dialog.present(Some(&window.window));
}

/// What the dialog shows, read apart.
struct Loaded {
    auto: AutoSettings,
    /// The last automatic run.
    last: Option<Run>,
    mine: Prefs,
    held: Vec<Held>,
}

impl Settings {
    fn toast(&self, text: &str) {
        self.dialog.add_toast(adw::Toast::new(text));
    }

    fn system_rows(&self) -> [&gtk::Widget; 4] {
        [self.security_row.upcast_ref(), self.deb_row.upcast_ref(), self.flatpak_row.upcast_ref(), self.battery_row.upcast_ref()]
    }

    fn refresh(self: &Rc<Self>) {
        apart(
            || Loaded { auto: backend::auto_settings(), last: history::load(200).into_iter().find(|run| run.who == history::AUTOMATIC), mine: prefs::load(), held: backend::get_held() },
            glib::clone!(
                #[weak(rename_to = settings)]
                self,
                move |loaded: Loaded| settings.loaded(loaded)
            ),
        );
    }

    fn loaded(self: &Rc<Self>, loaded: Loaded) {
        let Loaded { auto: s, last, mine, held } = loaded;
        self.show_held(&held, s.helper_installed);
        self.loading.set(true);
        self.security_row.set_active(s.security);
        self.deb_row.set_active(s.deb);
        self.flatpak_row.set_active(s.flatpak);
        let place = |battery: u32| BATTERY_CHOICES.iter().position(|(value, _)| *value == battery);
        self.battery_row.set_selected(place(s.battery).or(place(BATTERY_DEFAULT)).unwrap_or(0) as u32);
        self.check_row.set_selected(CHECK_CHOICES.iter().position(|hours| *hours == mine.check_every).unwrap_or(1) as u32);
        self.icon_row.set_active(mine.icon_only_when_needed);
        self.notify_row.set_active(mine.notify_installed);
        self.loading.set(false);

        let any_on = s.security || s.deb || s.flatpak;
        for row in self.system_rows() {
            row.set_sensitive(s.helper_installed);
        }
        self.flatpak_row.set_sensitive(s.helper_installed && s.flatpak_installed);
        self.battery_row.set_sensitive(s.helper_installed && any_on);
        match last {
            Some(last) => {
                let n = last.upgraded.len() + last.installed.len();
                self.last_row.set_subtitle(&format!("{} at {} · {}", nice_date(last.when.day(), false), last.when.clock(), count(n, "update")));
            }
            None => self.last_row.set_subtitle("None yet"),
        }
        self.next_row.set_subtitle(&if any_on { nice_when(&s.next_run) } else { "Automatic updates are off".to_string() });
    }

    /// Changes a system setting through the root helper (which asks for the password).
    fn change(self: &Rc<Self>, command: &'static str, value: String) {
        if self.loading.get() {
            return;
        }
        for row in self.system_rows() {
            row.set_sensitive(false);
        }
        apart(
            move || backend::run_helper(&[command, &value]),
            glib::clone!(
                #[weak(rename_to = settings)]
                self,
                move |result: Result<(), String>| {
                    if let Err(why) = result {
                        settings.toast(&why);
                    }
                    settings.refresh(); // show what is really set now (puts the switch back if it failed)
                }
            ),
        );
    }

    // ---- held-back packages

    fn show_held(self: &Rc<Self>, held: &[Held], can_change: bool) {
        for row in self.held_rows.take() {
            self.held_group.remove(&row);
        }
        self.hold_button.set_sensitive(can_change);
        let mut rows = Vec::new();
        if held.is_empty() {
            rows.push(nothing("None"));
        }
        for h in held {
            let note = if h.flatpak {
                "Flatpak app  ·  never updated".to_string()
            } else if h.version.is_empty() {
                "Never updated".to_string()
            } else {
                format!("Skipping version {}", h.version)
            };
            let row = adw::ActionRow::builder().title(plain(if h.title.is_empty() { &h.name } else { &h.title })).subtitle_lines(1).title_lines(1).subtitle(plain(&note)).build();
            let release = gtk::Button::builder().label("Release").valign(gtk::Align::Center).sensitive(can_change).build();
            release.connect_clicked(glib::clone!(
                #[weak(rename_to = settings)]
                self,
                #[strong]
                h,
                move |_| {
                    let held = h.clone();
                    settings.change_held(move || backend::release(&held));
                }
            ));
            row.add_suffix(&release);
            rows.push(row);
        }
        for row in &rows {
            self.held_group.add(row);
        }
        self.held_rows.replace(rows);
    }

    fn change_held(self: &Rc<Self>, work: impl FnOnce() -> Result<(), String> + Send + 'static) {
        self.held_group.set_sensitive(false);
        apart(
            work,
            glib::clone!(
                #[weak(rename_to = settings)]
                self,
                move |result: Result<(), String>| {
                    settings.held_group.set_sensitive(true);
                    match result {
                        // (the list of updates depends on it)
                        Ok(()) => {
                            if let Some(window) = settings.window.upgrade() {
                                window.refresh_all(false);
                            }
                        }
                        Err(why) => settings.toast(&why),
                    }
                    settings.refresh();
                }
            ),
        );
    }

    fn ask_hold(self: &Rc<Self>) {
        let entry = adw::EntryRow::builder().title("Package name, e.g. firefox").build();
        let dialog = adw::AlertDialog::new(Some("Hold Back a Package"), Some("It will not be updated until you release it."));
        dialog.set_extra_child(Some(&boxed(&[entry.clone()])));
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("hold", "Hold Back");
        dialog.set_response_appearance("hold", adw::ResponseAppearance::Suggested);
        dialog.connect_response(
            Some("hold"),
            glib::clone!(
                #[weak(rename_to = settings)]
                self,
                move |_, _| {
                    let name = entry.text().trim().to_lowercase();
                    if !name.is_empty() {
                        settings.change_held(move || backend::hold(&name));
                    }
                }
            ),
        );
        dialog.present(Some(&self.held_group));
    }
}
