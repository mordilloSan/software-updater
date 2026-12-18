//! The two apps: the Software Store (finding, installing and removing apps) and the Software
//! Updater (updates, sources, kernels, maintenance, firmware). Each is its own program,
//! `software` and `software-updater`, installed side by side; what one is asked for that
//! belongs to the other is passed on to it.

use std::path::PathBuf;

use gtk::gio;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Role {
    Store,
    Updater,
}

impl Role {
    pub fn title(self) -> &'static str {
        match self {
            Role::Store => "Software Store",
            Role::Updater => "Software Updater",
        }
    }

    /// The name on the session bus, which is also the name of the app's menu entry.
    pub fn app_id(self) -> &'static str {
        match self {
            Role::Store => "local.Software",
            Role::Updater => "local.SoftwareUpdater",
        }
    }

    /// The program's name.
    pub fn program(self) -> &'static str {
        match self {
            Role::Store => "software",
            Role::Updater => "software-updater",
        }
    }

    pub fn icon(self) -> &'static str {
        match self {
            Role::Store => "software-store",
            Role::Updater => "software-updater",
        }
    }

    pub fn about(self) -> &'static str {
        match self {
            Role::Store => "Find, install and remove apps: Ubuntu packages and Flatpak apps, side by side.",
            Role::Updater => "Keep this computer up to date, and look after where its software comes from: updates, software sources, Linux kernels, maintenance and firmware.",
        }
    }

    pub fn other(self) -> Role {
        match self {
            Role::Store => Role::Updater,
            Role::Updater => Role::Store,
        }
    }

    /// Whether a page (as given to `--page`) is one of this app's. Unknown pages are nobody's
    /// in particular: each app just ignores them.
    pub fn owns(self, page: &str) -> bool {
        match page.split(':').next().unwrap_or("") {
            "explore" | "installed" | "search" | "group" | "app" | "file" => self == Role::Store,
            "updates" | "history" | "system" | "settings" | "repositories" | "kernels" | "maintenance" | "firmware" => self == Role::Updater,
            _ => true,
        }
    }
}

/// Starts the other app (or reaches its open window) on `page`, with `files` to open: what this
/// one was asked for belongs there. It is the program of that name next to this one (both are
/// installed in one folder), else the one found on the PATH.
pub fn hand_over(to: Role, page: Option<&str>, files: &[PathBuf]) {
    let beside = std::env::current_exe().ok().and_then(|me| me.parent().map(|folder| folder.join(to.program())));
    let program = beside.filter(|path| path.exists()).map_or_else(|| to.program().into(), PathBuf::into_os_string);
    let mut arguments: Vec<std::ffi::OsString> = vec![program];
    if let Some(page) = page {
        arguments.push(format!("--page={page}").into());
    }
    arguments.extend(files.iter().map(|file| file.clone().into_os_string()));
    let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::STDIN_INHERIT);
    // (an older top-bar icon still says which app it wants this way: not passed on)
    launcher.unsetenv("SOFTWARE_ROLE");
    let arguments: Vec<&std::ffi::OsStr> = arguments.iter().map(|a| a.as_os_str()).collect();
    if let Err(why) = launcher.spawn(&arguments) {
        eprintln!("could not start the {}: {why}", to.title());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages() {
        for page in ["explore", "installed", "search:gimp", "group:3", "app:org.gimp.GIMP:click", "file:/tmp/x.deb"] {
            assert!(Role::Store.owns(page) && !Role::Updater.owns(page), "{page}");
        }
        for page in ["updates", "updates:sort=size", "history", "system", "settings:held", "repositories:ppas", "kernels", "maintenance", "firmware:run"] {
            assert!(Role::Updater.owns(page) && !Role::Store.owns(page), "{page}");
        }
        assert!(Role::Store.owns("nonsense") && Role::Updater.owns("nonsense"));
        assert_eq!((Role::Store.program(), Role::Updater.program()), ("software", "software-updater"));
    }
}
