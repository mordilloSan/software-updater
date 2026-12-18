//! The Software Updater: keeps this computer up to date and looks after where its software
//! comes from. Its window (ui.rs) has three tabs: Updates (host.rs, updates.rs), History
//! (history.rs) and System, whose tools are Software Repositories (repos.rs), Linux Kernels and
//! Maintenance (tools.rs), each a page of the window (pane.rs), and Firmware (firmware.rs);
//! Preferences is settings.rs. They use the updates-core library (core/); changes
//! to the system go through the root helper (helper/). The top-bar icon is tray/.
//! The Software Store is its own program (../software-store); the pieces both windows have
//! (common/) are kept in each, so either folder stands on its own. It needs nothing installed beyond what Ubuntu's desktop already has.

mod common;
mod firmware;
mod history;
mod host;
mod kit;
mod pane;
mod repos;
mod settings;
mod testing;
mod tools;
mod ui;
mod updates;

use gtk::glib;
use crate::common::role::Role;

fn main() -> glib::ExitCode {
    match std::env::args().nth(1).as_deref() {
        Some("--version") => println!("{} {}", Role::Updater.title(), env!("CARGO_PKG_VERSION")),
        Some("--firmware") => match firmware::read() {
            Ok(devices) => {
                for device in devices {
                    println!("{:28} {:18} {:14} covered {:5} restart {:5} update {:?}", device.name, device.vendor, device.version, device.covered, device.restart, device.update);
                }
            }
            Err(why) => println!("could not ask: {why}"),
        },
        Some("--help") => println!(
            "usage: software-updater                 open the Software Updater\n       software-updater --page=PAGE     open it on: updates, history, system, settings,\n                                        repositories, kernels, maintenance or firmware\n       software-updater --firmware      the parts of this computer that take firmware updates\n       software-updater --version"
        ),
        _ => return crate::common::shell::run::<ui::Ui>(Role::Updater, "Open on: updates, history, system, settings, repositories, kernels, maintenance or firmware", &ui::SHORTCUTS),
    }
    glib::ExitCode::SUCCESS
}
