//! The Software Updater's window: three tabs, Updates (host.rs, updates.rs), History
//! (history.rs) and System (a new Ubuntu version when there is one, then the tools: Software
//! Repositories, Linux Kernels, Maintenance, and Firmware, which is here).

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use crate::common::role::Role;
use crate::common::shell::{self, Shortcut};
use crate::common::{follow, gave_up, nice_size, one_line, testing as aids, Step};

use crate::firmware::{self, Device};
use crate::host::Host;
use crate::kit::{apart, count, plain};

const ROLE: Role = Role::Updater;
/// The Firmware page's width.
const WIDTH: i32 = 760;
/// The System tab's width (as the Updates tab's, which libadwaita sizes itself).
const TAB_WIDTH: i32 = 600;

/// Keyboard shortcuts (set in shell.rs, shown by the Keyboard Shortcuts dialog).
pub const SHORTCUTS: [Shortcut; 11] = [
    ("Updates and system", "Updates", "win.tab::updates", &["<Alt>1"]),
    ("Updates and system", "History", "win.tab::history", &["<Alt>2"]),
    ("Updates and system", "System", "win.tab::system", &["<Alt>3"]),
    ("Updates and system", "Check for Updates", "win.refresh", &["<Control>r", "F5"]),
    ("Updates and system", "Software Repositories", "win.repositories", &["<Control>period"]),
    ("Updates and system", "Linux Kernels", "win.kernels", &["<Control>k"]),
    ("Updates and system", "Maintenance", "win.maintenance", &["<Control>m"]),
    ("General", "Preferences", "win.preferences", &["<Control>comma"]),
    ("General", "Keyboard Shortcuts", "win.shortcuts", &["<Control>question"]),
    ("General", "Close Window", "window.close", &["<Control>w"]),
    ("General", "Quit", "app.quit", &["<Control>q"]),
];

pub struct Ui {
    window: adw::ApplicationWindow,
    pages: adw::NavigationView,
    toasts: adw::ToastOverlay,
    /// "updates", "history" and "system".
    tabs: adw::ViewStack,
    firmware_row: adw::ActionRow,
    /// The Updates tab, and the tools' pages.
    host: Rc<Host>,
    /// A firmware update is running.
    busy: Cell<bool>,
}

fn escape(text: &str) -> String {
    glib::markup_escape_text(text).to_string()
}

fn column() -> gtk::Box {
    gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(24).margin_top(24).margin_bottom(24).margin_start(12).margin_end(12).build()
}

/// A scrolling column of limited width, for a tab.
fn scrolled(child: &impl IsA<gtk::Widget>) -> gtk::ScrolledWindow {
    let column = adw::Clamp::builder().maximum_size(TAB_WIDTH).tightening_threshold(400).child(child).build();
    gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&column).build()
}

/// A row of the System tab: opens a tool.
fn tool_row(title: &str, subtitle: &str, icon: &str) -> adw::ActionRow {
    let row = adw::ActionRow::builder().title(title).subtitle(subtitle).subtitle_lines(1).activatable(true).build();
    row.add_prefix(&gtk::Image::from_icon_name(icon));
    row.add_suffix(&gtk::Image::from_icon_name("go-next-symbolic"));
    row
}

impl shell::Window for Ui {
    fn new(app: &adw::Application) -> Rc<Ui> {
        let window = adw::ApplicationWindow::builder().application(app).title(ROLE.title()).default_width(920).default_height(760).build();
        let provider = gtk::CssProvider::new();
        provider.load_from_string(crate::host::CSS);
        gtk::style_context_add_provider_for_display(&WidgetExt::display(&window), &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        let pages = adw::NavigationView::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&pages));
        window.set_content(Some(&toasts));

        // The header: the tabs, and a short menu.
        let tabs = adw::ViewStack::new();
        let switcher = adw::ViewSwitcher::builder().stack(&tabs).policy(adw::ViewSwitcherPolicy::Wide).build();
        let header = adw::HeaderBar::builder().title_widget(&switcher).build();
        let menu = gio::Menu::new();
        menu.append(Some("Check for Updates"), Some("win.refresh"));
        menu.append(Some("Preferences"), Some("win.preferences"));
        menu.append(Some("Keyboard Shortcuts"), Some("win.shortcuts"));
        menu.append(Some(&format!("About {}", ROLE.title())), Some("win.about"));
        header.pack_end(&gtk::MenuButton::builder().icon_name("open-menu-symbolic").tooltip_text("Main Menu").menu_model(&menu).primary(true).build());

        // System: where software comes from, and looking after the computer.
        let tools = adw::PreferencesGroup::builder().title("System").description("Where software comes from, and looking after this computer").build();
        let repositories = tool_row("Software Repositories", "Ubuntu's servers, PPAs, other sources, Flatpak remotes and signing keys", "network-server-symbolic");
        repositories.set_action_name(Some("win.repositories"));
        let kernels = tool_row("Linux Kernels", "The kernels on this computer, and other versions", "system-run-symbolic");
        kernels.set_action_name(Some("win.kernels"));
        let maintenance = tool_row("Maintenance", "Free space, leftovers and repairs", "applications-utilities-symbolic");
        maintenance.set_action_name(Some("win.maintenance"));
        let firmware_row = tool_row("Firmware", "…", "application-x-firmware-symbolic");
        firmware_row.set_visible(firmware::available());
        for row in [&repositories, &kernels, &maintenance, &firmware_row] {
            tools.add(row);
        }
        let system_column = column();
        system_column.append(&tools);

        // (The Updates tab checks for updates as soon as it is made.)
        let host = Host::new(&window, &pages, &toasts);
        host.set_tab(tabs.add_titled_with_icon(&host.root, Some("updates"), "Updates", "software-update-available-symbolic"));
        tabs.add_titled_with_icon(host.history_root(), Some("history"), "History", "document-open-recent-symbolic");
        // (A new Ubuntu version, when there is one, heads the System tab.)
        system_column.prepend(&host.release_group);
        tabs.add_titled_with_icon(&scrolled(&system_column), Some("system"), "System", "applications-system-symbolic");

        let frame = adw::ToolbarView::new();
        frame.add_top_bar(&header);
        frame.set_content(Some(&tabs));
        pages.add(&adw::NavigationPage::builder().title(ROLE.title()).tag("home").child(&frame).build());

        let ui = Rc::new(Ui { window, pages, toasts, tabs, firmware_row, host, busy: Cell::new(false) });
        // Closing the window in the middle of an install would leave it half-watched.
        ui.window.connect_close_request(glib::clone!(
            #[weak]
            ui,
            #[upgrade_or]
            glib::Propagation::Proceed,
            move |_| {
                if ui.busy.get() || ui.host.working() {
                    ui.toast("Wait for it to finish first");
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            }
        ));
        ui.firmware_row.connect_activated(glib::clone!(
            #[weak]
            ui,
            move |_| ui.pages.push(&ui.firmware_page())
        ));
        if firmware::available() {
            apart(
                firmware::read,
                glib::clone!(
                    #[weak]
                    ui,
                    move |found| ui.note_firmware(&found)
                ),
            );
        }
        ui.add_actions();
        // The window keeps all of this alive for as long as it is open.
        let keep = std::cell::RefCell::new(Some(ui.clone()));
        ui.window.connect_destroy(move |_| drop(keep.take()));
        glib::idle_add_local_once(glib::clone!(
            #[weak]
            ui,
            move || crate::testing::after_loading(&ui)
        ));
        ui
    }

    fn present(&self) {
        self.window.present();
    }

    fn go_to(self: &Rc<Self>, page: &str) {
        let (kind, rest) = page.split_once(':').unwrap_or((page, ""));
        let rest = Some(rest).filter(|rest| !rest.is_empty());
        match kind {
            // "updates:details", "updates:sort=size" and "updates:install" are test aids.
            "updates" => {
                self.show_tab("updates");
                if let Some(aid) = rest {
                    crate::testing::on_updates_page(&self.host, aid);
                }
            }
            "history" | "system" => self.show_tab(kind),
            "settings" => self.host.show_preferences(rest),
            "repositories" => self.host.show_repositories(rest),
            "kernels" => self.host.show_kernels(),
            "maintenance" => self.host.show_maintenance(),
            "firmware" => {
                self.show_tab("system");
                ActionRowExt::activate(&self.firmware_row);
                if let Some(then @ ("click" | "run")) = rest {
                    let pages = self.pages.clone();
                    aids::press_later(&self.window, move || pages.visible_page().and_then(|p| p.child()), &["Update"], then == "run", 1500);
                }
            }
            _ => {}
        }
    }
}

impl Ui {
    fn add_actions(self: &Rc<Self>) {
        let tab = gio::SimpleAction::new("tab", Some(glib::VariantTy::STRING));
        tab.connect_activate(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |_, name| {
                if let Some(name) = name.and_then(|name| name.str()) {
                    ui.show_tab(name);
                }
            }
        ));
        let about = gio::SimpleAction::new("about", None);
        about.connect_activate(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |_, _| shell::about(ROLE, env!("CARGO_PKG_VERSION"), &ui.window)
        ));
        let shortcuts = gio::SimpleAction::new("shortcuts", None);
        shortcuts.connect_activate(glib::clone!(
            #[weak(rename_to = ui)]
            self,
            move |_, _| shell::shortcuts(&SHORTCUTS, &ui.window)
        ));
        for action in [tab, about, shortcuts] {
            self.window.add_action(&action);
        }
    }

    /// Goes to one of the tabs: "updates", "history", "system".
    fn show_tab(&self, name: &str) {
        self.pages.pop_to_tag("home");
        self.tabs.set_visible_child_name(name);
    }

    fn toast(&self, text: &str) {
        self.toasts.add_toast(adw::Toast::new(text));
    }

    fn tell(&self, heading: &str, body: &str) {
        // (One line, as everywhere: a reason too long for the screen is cut, and whole in its tooltip.)
        let dialog = adw::AlertDialog::new(Some(heading), None);
        let reason = gtk::Label::builder().label(one_line(body)).ellipsize(gtk::pango::EllipsizeMode::End).tooltip_text(body).build();
        reason.set_width_chars(body.chars().count().min(90) as i32);
        dialog.set_extra_child(Some(&reason));
        dialog.set_prefer_wide_layout(true);
        dialog.add_response("close", "Close");
        dialog.present(Some(&self.window));
    }

    // (for the test aids, testing.rs)
    pub fn window(&self) -> &adw::ApplicationWindow {
        &self.window
    }

    /// The Updates tab with its list open.
    pub fn updates_shown(&self) -> Option<gtk::Widget> {
        self.host.show_details();
        self.host.shown()
    }

    pub fn scroll_to_end(&self) {
        if let Some(found) = self.pages.visible_page().and_then(|page| page.child()).and_then(|w| aids::find::<gtk::ScrolledWindow>(&w)) {
            let range = found.vadjustment();
            range.set_value(range.upper() - range.page_size());
        }
    }
}

// ---------------------------------------------------------------- firmware

impl Ui {
    /// The System tab's Firmware row says how things stand.
    fn note_firmware(&self, found: &Result<Vec<Device>, String>) {
        let text = match found {
            Ok(devices) => match devices.iter().filter(|device| device.update.is_some()).count() {
                0 => "Up to date".to_string(),
                n => count(n, "update"),
            },
            Err(_) => "The firmware service did not answer".to_string(),
        };
        self.firmware_row.set_subtitle(&text);
    }

    fn firmware_page(self: &Rc<Self>) -> adw::NavigationPage {
        let doing = gtk::Label::builder().xalign(0.0).css_classes(["dim-label"]).build();
        let bar = gtk::ProgressBar::new();
        let progress = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(6).visible(false).build();
        progress.append(&bar);
        progress.append(&doing);
        let list = gtk::Box::builder().orientation(gtk::Orientation::Vertical).spacing(24).build();
        let content = column();
        content.append(&progress);
        content.append(&list);

        let again = gtk::Button::builder().icon_name("view-refresh-symbolic").tooltip_text("Check Again").build();
        let header = adw::HeaderBar::new();
        header.pack_end(&again);
        let clamp = adw::Clamp::builder().maximum_size(WIDTH).child(&content).build();
        let scroll = gtk::ScrolledWindow::builder().hscrollbar_policy(gtk::PolicyType::Never).child(&clamp).build();
        let frame = adw::ToolbarView::new();
        frame.add_top_bar(&header);
        frame.set_content(Some(&scroll));

        let page = Rc::new(FirmwarePage { ui: Rc::downgrade(self), list, progress, bar, doing, again });
        page.load(false);
        page.again.connect_clicked(glib::clone!(
            #[strong]
            page,
            move |_| page.load(true)
        ));
        adw::NavigationPage::builder().title("Firmware").child(&frame).build()
    }
}

struct FirmwarePage {
    ui: std::rc::Weak<Ui>,
    /// The devices, in groups.
    list: gtk::Box,
    progress: gtk::Box,
    bar: gtk::ProgressBar,
    doing: gtk::Label,
    again: gtk::Button,
}

impl FirmwarePage {
    fn clear(&self) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
    }

    /// Asks the firmware service; `fetch`: after it has fetched the makers' current list.
    fn load(self: &Rc<Self>, fetch: bool) {
        self.again.set_sensitive(false);
        self.clear();
        self.list.append(&adw::Spinner::builder().width_request(32).height_request(32).halign(gtk::Align::Center).margin_top(48).build());
        apart(
            move || if fetch { firmware::check_again() } else { firmware::read() },
            glib::clone!(
                #[strong(rename_to = page)]
                self,
                move |found| page.show(found)
            ),
        );
    }

    fn show(self: &Rc<Self>, found: Result<Vec<Device>, String>) {
        let Some(ui) = self.ui.upgrade() else { return };
        ui.note_firmware(&found);
        self.again.set_sensitive(!ui.busy.get());
        self.clear();
        let devices = match found {
            Ok(devices) if !devices.is_empty() => devices,
            Ok(_) => {
                let nothing = adw::StatusPage::builder().icon_name("application-x-firmware-symbolic").title("Nothing to Update Here");
                self.list.append(&nothing.description("No part of this computer takes firmware updates from here.").build());
                return;
            }
            Err(why) => {
                let failed = adw::StatusPage::builder().icon_name("dialog-warning-symbolic").title("The Firmware Service Did Not Answer");
                self.list.append(&failed.description(escape(&why)).build());
                return;
            }
        };
        let group = |title: &str, about: &str, keep: &dyn Fn(&Device) -> bool| {
            let group = adw::PreferencesGroup::builder().title(title).description(about).build();
            let mut any = false;
            for device in devices.iter().filter(|device| keep(device)) {
                group.add(&self.row(device));
                any = true;
            }
            if any {
                self.list.append(&group);
            }
        };
        group("Updates", "", &|device| device.update.is_some());
        group("Up to Date", "", &|device| device.update.is_none() && device.covered);
        group("No Updates Published", "Their makers offer no updates through this service.", &|device| !device.covered);
    }

    fn row(self: &Rc<Self>, device: &Device) -> adw::ActionRow {
        let row = adw::ActionRow::builder().title(plain(&one_line(&device.name))).title_lines(1).subtitle_lines(1).build();
        row.set_subtitle(&escape(&firmware_line(device)));
        if device.update.is_some() {
            let update = gtk::Button::builder().label("Update").valign(gtk::Align::Center).css_classes(["suggested-action"]).build();
            let device = device.clone();
            update.connect_clicked(glib::clone!(
                #[strong(rename_to = page)]
                self,
                move |_| page.ask(&device)
            ));
            row.add_suffix(&update);
        }
        row
    }

    fn ask(self: &Rc<Self>, device: &Device) {
        let Some(ui) = self.ui.upgrade() else { return };
        if ui.busy.get() {
            ui.toast("Wait for the other one to finish first");
            return;
        }
        let name = one_line(&device.name);
        let body = if device.restart { "Keep the computer on. It finishes at the next restart." } else { "Keep the computer on and the device connected." };
        let dialog = adw::AlertDialog::new(Some(&format!("Update {name}?")), None);
        dialog.set_extra_child(Some(&gtk::Label::new(Some(body))));
        dialog.set_prefer_wide_layout(true);
        dialog.add_response("cancel", "Cancel");
        dialog.add_response("go", "Update");
        dialog.set_close_response("cancel");
        dialog.set_default_response(Some("go"));
        dialog.set_response_appearance("go", adw::ResponseAppearance::Suggested);
        let device = device.clone();
        dialog.connect_response(
            Some("go"),
            glib::clone!(
                #[strong(rename_to = page)]
                self,
                move |_, _| page.run(&device)
            ),
        );
        dialog.present(Some(&ui.window));
    }

    fn run(self: &Rc<Self>, device: &Device) {
        let Some(ui) = self.ui.upgrade() else { return };
        ui.busy.set(true);
        self.again.set_sensitive(false);
        self.list.set_sensitive(false);
        self.bar.set_fraction(0.0);
        self.doing.set_label("Starting");
        self.progress.set_visible(true);
        glib::timeout_add_local(
            Duration::from_millis(150),
            glib::clone!(
                #[strong(rename_to = page)]
                self,
                move || {
                    if !page.progress.is_visible() {
                        return glib::ControlFlow::Break;
                    }
                    if page.bar.fraction() == 0.0 {
                        page.bar.pulse();
                    }
                    glib::ControlFlow::Continue
                }
            ),
        );
        let device = device.clone();
        follow(
            firmware::start(&device),
            glib::clone!(
                #[strong(rename_to = page)]
                self,
                move |step| match step {
                    Step::Doing(what) => page.doing.set_label(&what),
                    Step::Percent(0) => {}
                    Step::Percent(percent) => page.bar.set_fraction(f64::from(percent.min(100)) / 100.0),
                    Step::Done(result) => {
                        let Some(ui) = page.ui.upgrade() else { return };
                        ui.busy.set(false);
                        page.progress.set_visible(false);
                        page.list.set_sensitive(true);
                        let name = one_line(&device.name);
                        match result {
                            Ok(()) if device.restart => ui.toast(&format!("{name} is ready: restart to finish")),
                            Ok(()) => ui.toast(&format!("{name} updated")),
                            Err(why) if gave_up(&why) => {}
                            Err(why) => ui.tell(&format!("Could Not Update {name}"), &why),
                        }
                        // (In play mode the made-up list would only offer the same update again.)
                        if crate::common::demo() {
                            page.again.set_sensitive(true);
                        } else {
                            page.load(false);
                        }
                    }
                }
            ),
        );
    }
}

/// The one line under a device's name.
fn firmware_line(device: &Device) -> String {
    let Some(update) = &device.update else {
        return [device.vendor.as_str(), device.version.as_str()].iter().filter(|part| !part.is_empty()).copied().collect::<Vec<_>>().join(" · ");
    };
    let mut parts = vec![format!("{} → {}", device.version, update.version)];
    if update.urgent {
        parts.push("Important".to_string());
    }
    let size = nice_size(update.size);
    if !size.is_empty() {
        parts.push(size);
    }
    if !update.summary.is_empty() {
        parts.push(one_line(&update.summary));
    }
    parts.join(" · ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firmware_lines() {
        let mut device = Device { id: "1".into(), name: "System Firmware".into(), vendor: "HP".into(), version: "F.24".into(), restart: true, covered: true, update: None };
        assert_eq!(firmware_line(&device), "HP · F.24");
        device.vendor.clear();
        assert_eq!(firmware_line(&device), "F.24");
        device.update = Some(firmware::Update { version: "F.26".into(), summary: "Fixes a\nthing.".into(), size: 12_582_912, urgent: true });
        assert_eq!(firmware_line(&device), "F.24 → F.26 · Important · 12.6 MB · Fixes a thing.");
        device.update = Some(firmware::Update { version: "F.26".into(), summary: String::new(), size: 0, urgent: false });
        assert_eq!(firmware_line(&device), "F.24 → F.26");
    }
}
