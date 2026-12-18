//! Root helper for the Updates app: changes update settings and software sources.
//!
//! A service on the system bus (service.rs: local.Updates.Helper, started by the bus when the
//! app calls it, gone a minute later). It accepts only the commands in USAGE, and asks polkit
//! before each one whether the caller may (the rules are in local.Updates.policy). Everything
//! it is given is checked letter by letter (check.rs) before it is used, and every changed
//! file is first copied to /var/backups/updates-app.

mod check;
mod files;
mod packages;
mod service;
mod sources;

use std::process::Command;

use files::Paths;

pub const USAGE: &str = "Root helper for the Updates app: changes update settings and software sources.

A service on the system bus, started by the bus itself: local.Updates.Helper, object
/local/Updates/Helper, method Run(command: as). polkit asks for the password. Run accepts only:
  Automatic updates
    security on|off            Ubuntu security updates (off also turns the other .deb updates off)
    deb on|off                 all other .deb updates too (on also turns security updates on)
    flatpak on|off             daily Flatpak app updates
    battery N                  minimum battery % on battery (0-100; 101 = only when plugged in)
  Software sources
    official MIRROR COMPONENTS POCKETS SOURCE
                               rewrite ubuntu.sources: mirror URL, components (main,universe,...),
                               pockets (updates,security,backports,proposed or \"none\"), SOURCE on|off
    repo-enable FILE on|off    switch a file in /etc/apt/sources.list.d on or off
    repo-remove FILE           remove it (a copy is kept in /var/backups/updates-app)
    ppa-add ppa:USER/NAME      add a Launchpad PPA (with its signing key)
    repo-add NAME URI SUITE COMPONENTS KEY_BASE64
                               add a repository with its signing key
    key-remove FILE            remove a signing key in /etc/apt/keyrings that no source uses
  Held-back packages
    hold NAME | unhold NAME    never update this package (apt-mark hold) / release it
    skip NAME VERSION          do not install this one version (a pin in /etc/apt/preferences.d)
    unskip NAME                release it
    flatpak-hold APP-ID        never update this Flatpak app (flatpak mask)
    flatpak-release PATTERN    release it (a pattern that \"flatpak mask\" lists)
  Kernels
    kernel-remove RELEASE      remove an old kernel, e.g. 7.3.0-9-generic (never the one in use or the newest)
    kernel-install RELEASE     install another version of the kernel from your sources (removes nothing)
  Maintenance
    clean-cache                delete downloaded package files (apt-get clean)
    autoremove                 remove packages nothing needs any more
    purge-leftovers            remove settings left behind by removed packages
    fix-broken                 finish interrupted installs and repair dependencies
Every changed file is first copied to /var/backups/updates-app.";

/// What went wrong, in one line (the app shows it), or that the command was not understood.
pub enum Stop {
    Because(String),
    Usage,
}

pub type Done = Result<(), Stop>;

pub fn fail<T>(why: impl Into<String>) -> Result<T, Stop> {
    Err(Stop::Because(why.into()))
}

/// The marker shows up in apt's history log, so the app's History can tell who ran it.
pub const APT: [&str; 9] = ["apt-get", "-o", "Updates-App::Tools=1", "-o", "DPkg::Lock::Timeout=60", "-o", "Dpkg::Options::=--force-confdef", "-o", "Dpkg::Options::=--force-confold"];

/// A command with nothing of the caller's surroundings: its own PATH, no questions, English.
pub fn command(args: &[&str]) -> Command {
    let mut command = Command::new(args[0]);
    command.args(&args[1..]).env_clear().env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin").env("DEBIAN_FRONTEND", "noninteractive").env("LC_ALL", "C.UTF-8");
    command
}

pub struct Ran {
    pub ok: bool,
    pub out: String,
    pub err: String,
}

/// Runs a command quietly, whatever its result.
pub fn try_run(args: &[&str]) -> Ran {
    match command(args).stdin(std::process::Stdio::null()).output() {
        Ok(output) => Ran { ok: output.status.success(), out: String::from_utf8_lossy(&output.stdout).into_owned(), err: String::from_utf8_lossy(&output.stderr).into_owned() },
        Err(e) => Ran { ok: false, out: String::new(), err: format!("{}: {e}", args[0]) },
    }
}

/// Runs a command quietly; on failure stops with its last line of output.
pub fn run(args: &[&str]) -> Result<Ran, Stop> {
    let ran = try_run(args);
    if ran.ok {
        return Ok(ran);
    }
    let said = format!("{}{}", ran.err, ran.out);
    match said.lines().rev().find(|line| !line.trim().is_empty()) {
        Some(line) => fail(line),
        None => fail(format!("{} failed", args[0])),
    }
}

fn on_off(value: &str) -> Result<bool, Stop> {
    match value {
        "on" => Ok(true),
        "off" => Ok(false),
        _ => Err(Stop::Usage),
    }
}

pub fn act(args: &[&str]) -> Done {
    let paths = Paths::system();
    match args {
        ["security", value] => {
            let on = on_off(value)?;
            files::unattended(&paths, on)?;
            if on { Ok(()) } else { files::other_sources(&paths, false) }
        }
        ["deb", value] => {
            let on = on_off(value)?;
            files::other_sources(&paths, on)?;
            if on { files::unattended(&paths, true) } else { Ok(()) }
        }
        ["flatpak", value] => {
            let action = if on_off(value)? { "enable" } else { "disable" };
            run(&["systemctl", action, "--now", files::FLATPAK_TIMER]).map(|_| ())
        }
        ["battery", value] => files::battery(&paths, value),
        ["official", mirror, components, pockets, source] => sources::official(&paths, mirror, components, pockets, source),
        ["repo-enable", name, value] => sources::repo_enable(&paths, name, on_off(value)?),
        ["repo-remove", name] => sources::repo_remove(&paths, name),
        ["ppa-add", ppa] => sources::ppa_add(ppa),
        ["repo-add", name, uri, suite, components, key] => sources::repo_add(&paths, name, uri, suite, components, key),
        ["key-remove", name] => sources::key_remove(&paths, name),
        ["hold" | "unhold", name] => run(&["apt-mark", args[0], packages::package(name)?]).map(|_| ()),
        ["skip", name, version] => packages::skip(&paths, name, version),
        ["unskip", name] => packages::unskip(&paths, name),
        ["kernel-remove", release] => packages::kernel_remove(release),
        ["kernel-install", release] => packages::kernel_install(release),
        ["flatpak-hold", app] => packages::flatpak_hold(app),
        ["flatpak-release", pattern] => packages::flatpak_release(pattern),
        ["clean-cache"] => apt(&["clean"]),
        ["autoremove"] => apt(&["-y", "autoremove"]),
        ["purge-leftovers"] => packages::purge_leftovers(),
        ["fix-broken"] => packages::fix_broken(),
        _ => Err(Stop::Usage),
    }
}

/// apt-get with our marker and these arguments.
pub fn apt(args: &[&str]) -> Done {
    run(&[&APT[..], args].concat()).map(|_| ())
}

fn main() {
    match std::env::args().nth(1).as_deref() {
        None => {}
        Some("--help") => {
            println!("{USAGE}");
            return;
        }
        // (a window of an earlier version, still open, starts it with a command: that must not look done)
        Some(_) => {
            eprintln!("updates-helper takes its commands over the system bus (--help says more). Close the Software Updater and open it again.");
            std::process::exit(2);
        }
    }
    // SAFETY: geteuid only reads this process's own identity; it cannot fail.
    if unsafe { libc::geteuid() } != 0 {
        eprintln!("updates-helper must run as root (the system bus starts it; --help says more)");
        std::process::exit(1);
    }
    if let Err(why) = service::run() {
        eprintln!("updates-helper: {why}");
        std::process::exit(1);
    }
}
