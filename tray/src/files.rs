//! The small files the icon reads and writes itself: your preferences, what it has already
//! told you, and the system's own marks ("restart needed", "lists fetched", "apt is busy").

use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{env, fs};

/// Lists of available packages: whichever of these changed last says when they were fetched.
const LIST_STAMPS: [&str; 3] = [
    "/var/lib/apt/periodic/update-success-stamp",
    "/var/lib/apt/lists/partial",
    "/var/lib/apt/lists",
];
const CHECK_CHOICES: [u64; 4] = [1, 4, 12, 24];

/// Test mode: made-up updates, nothing on the system is read or changed (same as the window).
pub fn demo() -> bool {
    env::var("UPDATES_DEMO").as_deref() == Ok("1")
}

fn folder(var: &str, fallback: &str) -> PathBuf {
    match env::var_os(var) {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(env::var_os("HOME").unwrap_or_default()).join(fallback),
    }
}

pub fn prefs_path() -> PathBuf {
    folder("XDG_CONFIG_HOME", ".config").join("updates-app/settings.ini")
}

pub fn state_path() -> PathBuf {
    folder("XDG_STATE_HOME", ".local/state").join("updates-app/state.ini")
}

/// The "key = value" lines of one [section], as Python's configparser writes them.
fn section_of(text: &str, section: &str) -> Vec<(String, String)> {
    let mut inside = false;
    let mut found = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = name == section;
        } else if inside {
            if let Some(at) = line.find(['=', ':']) {
                found.push((line[..at].trim().to_lowercase(), line[at + 1..].trim().to_string()));
            }
        }
    }
    found
}

fn truth(value: &str) -> Option<bool> {
    match value.to_lowercase().as_str() {
        "1" | "yes" | "true" | "on" => Some(true),
        "0" | "no" | "false" | "off" => Some(false),
        _ => None,
    }
}

/// Your preferences (the window's Preferences dialog writes them).
#[derive(Debug, PartialEq)]
pub struct Prefs {
    pub icon_only_when_needed: bool,
    pub notify_installed: bool,
    /// How often to look for new updates, in hours.
    pub check_every: u64,
}

impl Prefs {
    pub fn load() -> Prefs {
        Prefs::parse(&fs::read_to_string(prefs_path()).unwrap_or_default())
    }

    fn parse(text: &str) -> Prefs {
        let mut prefs = Prefs { icon_only_when_needed: false, notify_installed: true, check_every: 4 };
        for (key, value) in section_of(text, "prefs") {
            match key.as_str() {
                "icon_only_when_needed" => {
                    prefs.icon_only_when_needed = truth(&value).unwrap_or(prefs.icon_only_when_needed)
                }
                "notify_installed" => prefs.notify_installed = truth(&value).unwrap_or(prefs.notify_installed),
                "check_every" => {
                    prefs.check_every = value.parse().ok().filter(|h| CHECK_CHOICES.contains(h)).unwrap_or(4)
                }
                _ => {}
            }
        }
        prefs
    }
}

/// Remembers what was already notified, across logins.
pub struct State {
    path: PathBuf,
    values: Vec<(String, String)>,
}

impl State {
    pub fn load() -> State {
        State::at(state_path())
    }

    pub fn at(path: PathBuf) -> State {
        let values = section_of(&fs::read_to_string(&path).unwrap_or_default(), "state");
        State { path, values }
    }

    pub fn get(&self, key: &str) -> &str {
        self.values.iter().rev().find(|(k, _)| k == key).map_or("", |(_, v)| v.as_str())
    }

    pub fn set(&mut self, key: &str, value: &str) {
        match self.values.iter_mut().find(|(k, _)| k == key) {
            Some(entry) => entry.1 = value.to_string(),
            None => self.values.push((key.to_string(), value.to_string())),
        }
        let mut text = String::from("[state]\n");
        for (key, value) in &self.values {
            text += &format!("{key} = {value}\n");
        }
        text.push('\n');
        let tmp = self.path.with_extension("ini.tmp");
        let written = self
            .path
            .parent()
            .map_or(Ok(()), fs::create_dir_all)
            .and_then(|_| fs::write(&tmp, text))
            .and_then(|_| fs::rename(&tmp, &self.path));
        if let Err(e) = written {
            eprintln!("could not save {}: {e}", self.path.display());
        }
    }
}

/// None if no restart is needed, else the packages that asked for one.
pub fn restart_needed() -> Option<Vec<String>> {
    if demo() {
        return Some(vec!["dbus-broker".into()]);
    }
    if !Path::new("/run/reboot-required").exists() {
        return None;
    }
    let mut names: Vec<String> = fs::read_to_string("/run/reboot-required.pkgs")
        .unwrap_or_default()
        .lines()
        .map(|l| l.trim().to_string())
        .filter(|l| !l.is_empty())
        .collect();
    names.sort();
    names.dedup();
    Some(names)
}

/// Seconds since the lists of available packages were last fetched, by anything.
pub fn lists_age() -> f64 {
    if demo() {
        return 0.0;
    }
    let newest = LIST_STAMPS.iter().filter_map(|p| fs::metadata(p).and_then(|m| m.modified()).ok()).max();
    match newest {
        Some(when) => SystemTime::now().duration_since(when).map_or(0.0, |d| d.as_secs_f64()),
        None => f64::INFINITY,
    }
}

/// True while unattended-upgrades or dpkg is running (wait, so one run gives one notification).
pub fn apt_busy() -> bool {
    let Ok(procs) = fs::read_dir("/proc") else { return false };
    procs.flatten().any(|entry| {
        entry.file_name().to_string_lossy().bytes().all(|b| b.is_ascii_digit())
            && fs::read(entry.path().join("cmdline")).is_ok_and(|cmdline| is_apt_work(&cmdline))
    })
}

fn is_apt_work(cmdline: &[u8]) -> bool {
    let mut args = cmdline.split(|&b| b == 0);
    let first = args.next().unwrap_or_default();
    let second = args.next().unwrap_or_default();
    let unattended: &[u8] = b"/usr/bin/unattended-upgrade";
    first.rsplit(|&b| b == b'/').next() == Some(b"dpkg".as_slice()) || first == unattended || second == unattended
}

pub fn boot_id() -> String {
    fs::read_to_string("/proc/sys/kernel/random/boot_id").unwrap_or_default().trim().to_string()
}

pub fn now() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_configparser_writes() {
        let prefs = Prefs::parse("[prefs]\nicon_only_when_needed = true\nnotify_installed = False\ncheck_every = 12\n\n");
        assert_eq!(prefs, Prefs { icon_only_when_needed: true, notify_installed: false, check_every: 12 });
    }

    #[test]
    fn bad_values_keep_the_defaults() {
        let prefs = Prefs::parse("# a comment\n[other]\ncheck_every = 1\n[prefs]\ncheck_every = 5\nnotify_installed = maybe\nICON_ONLY_WHEN_NEEDED: yes\n");
        assert_eq!(prefs, Prefs { icon_only_when_needed: true, notify_installed: true, check_every: 4 });
        assert_eq!(Prefs::parse(""), Prefs { icon_only_when_needed: false, notify_installed: true, check_every: 4 });
    }

    #[test]
    fn state_survives_a_round_trip() {
        let path = env::temp_dir().join(format!("updates-tray-test-{}/state.ini", std::process::id()));
        let mut state = State::at(path.clone());
        assert_eq!(state.get("last_seen_run"), "");
        state.set("last_seen_run", "2026-12-14T07:46:25");
        state.set("release_notified_time", "1797000000");
        state.set("last_seen_run", "2026-12-14T09:00:00");
        let again = State::at(path.clone());
        assert_eq!(again.get("last_seen_run"), "2026-12-14T09:00:00");
        assert_eq!(again.get("release_notified_time"), "1797000000");
        assert_eq!(fs::read_to_string(&path).unwrap(),
                   "[state]\nlast_seen_run = 2026-12-14T09:00:00\nrelease_notified_time = 1797000000\n\n");
        fs::remove_dir_all(path.parent().unwrap()).unwrap();
    }

    #[test]
    fn knows_apt_at_work() {
        assert!(is_apt_work(b"/usr/bin/dpkg\0--configure\0-a\0"));
        assert!(is_apt_work(b"dpkg\0-i\0x.deb\0"));
        assert!(is_apt_work(b"/usr/bin/python3\0/usr/bin/unattended-upgrade\0"));
        assert!(!is_apt_work(b"/usr/bin/dpkg-query\0-W\0"));
        assert!(!is_apt_work(b"/usr/bin/python3\0-I\0/usr/local/bin/updates-tray\0"));
        assert!(!is_apt_work(b""));
    }
}
