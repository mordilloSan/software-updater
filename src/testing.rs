//! The Software Updater's test aids (the ones both apps have are in common/testing.rs):
//!
//!   SOFTWARE_PAGE=...          go straight to: updates, updates:details (its list open),
//!                              updates:sort=size, updates:install (demo only), history, system,
//!                              settings[:held], kernels, maintenance,
//!                              repositories[:ppas|additional|flatpak|keys|mirrors|mirrors-again],
//!                              firmware, firmware:click (press Update), firmware:run (and say yes)
//!   SOFTWARE_EXPAND=1          open the first row of the Updates tab that opens
//!   UPDATES_APT_LOG_DIR, UPDATES_FLATPAK_JOURNAL   read the history from here (see ../core)
//!   UPDATES_UPGRADE_CMD        what the Upgrade… button runs in a terminal

use std::rc::Rc;
use std::time::Duration;

use adw::prelude::*;
use gtk::glib;
use crate::common::shell::Window;
use crate::common::testing as aids;

use crate::host::Host;
use crate::ui::Ui;

/// "details": open the list; "sort=size": order it; "install": press Install (played, in demo mode only).
pub fn on_updates_page(host: &Rc<Host>, aid: &str) {
    let aid = aid.to_string();
    glib::timeout_add_local_once(
        Duration::from_millis(2500),
        glib::clone!(
            #[weak]
            host,
            move || {
                if aid == "details" {
                    host.show_details();
                } else if let Some(by) = aid.strip_prefix("sort=") {
                    WidgetExt::activate_action(&host.window, "win.sort", Some(&by.to_variant())).ok();
                } else if aid == "install" && updates_core::demo() {
                    host.press_install();
                }
            }
        ),
    );
}

pub fn after_loading(ui: &Rc<Ui>) {
    let scrolling = ui.clone();
    aids::after_loading(ui.window(), |page| ui.go_to(page), move || scrolling.scroll_to_end());
    if std::env::var_os("SOFTWARE_EXPAND").is_some() {
        glib::timeout_add_local_once(
            Duration::from_millis(2500),
            glib::clone!(
                #[weak]
                ui,
                move || {
                    if let Some(row) = ui.updates_shown().and_then(|page| aids::find::<adw::ExpanderRow>(&page)) {
                        row.set_expanded(true);
                    }
                }
            ),
        );
    }
}
