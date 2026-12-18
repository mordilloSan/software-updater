//! What the top bar shows: one icon, a line of status and a short menu.

use ksni::menu::StandardItem;
use ksni::MenuItem;
use tokio::sync::mpsc::UnboundedSender;

use crate::Event;

const ALL_FINE: &str = "security-high-symbolic";

/// Everything that can change about the icon.
#[derive(Clone, Debug, PartialEq)]
pub struct Look {
    pub icon: &'static str,
    pub text: String,
    /// Show "Restart…" in the menu.
    pub restart: bool,
    /// Preferences say: show the icon only when something needs you, and nothing does.
    pub hidden: bool,
}

impl Look {
    pub fn checking() -> Look {
        Look { icon: ALL_FINE, text: "Checking…".into(), restart: false, hidden: false }
    }

    /// The most important thing first: a restart, then updates, then a new Ubuntu version.
    pub fn of(restart: &Option<Vec<String>>, pending: u64, release: &Option<String>, only_when_needed: bool) -> Look {
        let (icon, text) = if let Some(packages) = restart {
            let which = if packages.is_empty() { String::new() } else { format!(" ({})", packages.join(", ")) };
            ("system-reboot-symbolic", format!("Restart when convenient{which}"))
        } else if pending > 0 {
            let s = if pending == 1 { "" } else { "s" };
            ("software-update-available-symbolic", format!("{pending} update{s} available"))
        } else if let Some(version) = release {
            ("software-update-urgent-symbolic", format!("Ubuntu {version} is available"))
        } else {
            (ALL_FINE, "Your system is up to date".to_string())
        };
        Look { icon, text, restart: restart.is_some(), hidden: only_when_needed && icon == ALL_FINE }
    }
}

pub struct Icon {
    pub id: String,
    pub look: Look,
    pub events: UnboundedSender<Event>,
}

impl Icon {
    fn item(&self, label: &str, event: fn() -> Event) -> MenuItem<Icon> {
        StandardItem {
            label: label.into(),
            activate: Box::new(move |icon: &mut Icon| {
                let _ = icon.events.send(event());
            }),
            ..Default::default()
        }
        .into()
    }
}

fn open(page: &'static str) -> Event {
    Event::Open(page, ksni::current_xdg_activation_token())
}

impl ksni::Tray for Icon {
    const MENU_ON_ACTIVATE: bool = true;

    fn id(&self) -> String {
        self.id.clone()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::SystemServices
    }

    fn title(&self) -> String {
        "Updates".into()
    }

    fn status(&self) -> ksni::Status {
        if self.look.hidden {
            ksni::Status::Passive
        } else {
            ksni::Status::Active
        }
    }

    fn icon_name(&self) -> String {
        self.look.icon.into()
    }

    fn icon_accessible_desc(&self) -> String {
        self.look.text.clone()
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: self.look.text.clone(), ..Default::default() }
    }

    fn menu(&self) -> Vec<MenuItem<Icon>> {
        let mut menu = vec![
            StandardItem { label: self.look.text.clone(), enabled: false, ..Default::default() }.into(),
            MenuItem::Separator,
            self.item("Open Updates", || open("updates")),
            self.item("History", || open("history")),
            self.item("Settings", || open("settings")),
        ];
        if self.look.restart {
            menu.push(self.item("Restart…", || Event::Restart));
        }
        menu
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_comes_first() {
        let look = Look::of(&Some(vec!["dbus-broker".into(), "linux-image".into()]), 3, &Some("27.04".into()), true);
        assert_eq!(look.icon, "system-reboot-symbolic");
        assert_eq!(look.text, "Restart when convenient (dbus-broker, linux-image)");
        assert!(look.restart && !look.hidden);
        assert_eq!(Look::of(&Some(vec![]), 0, &None, false).text, "Restart when convenient");
    }

    #[test]
    fn then_updates_then_a_new_ubuntu() {
        assert_eq!(Look::of(&None, 1, &Some("27.04".into()), true).text, "1 update available");
        let look = Look::of(&None, 7, &None, true);
        assert_eq!((look.icon, look.text.as_str()), ("software-update-available-symbolic", "7 updates available"));
        let look = Look::of(&None, 0, &Some("27.04".into()), true);
        assert_eq!((look.icon, look.text.as_str()), ("software-update-urgent-symbolic", "Ubuntu 27.04 is available"));
        assert!(!look.hidden && !look.restart);
    }

    #[test]
    fn hides_only_when_asked_and_nothing_needs_you() {
        assert!(Look::of(&None, 0, &None, true).hidden);
        assert!(!Look::of(&None, 0, &None, false).hidden);
        assert_eq!(Look::of(&None, 0, &None, false).text, "Your system is up to date");
    }
}
