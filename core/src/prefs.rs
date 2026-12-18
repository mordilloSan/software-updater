//! Your own preferences (no password needed), shared by the window and the top-bar icon.
//! Kept in ~/.config/updates-app/settings.ini, in the form the earlier Python app wrote.

use std::path::PathBuf;

pub const CHECK_CHOICES: [u64; 4] = [1, 4, 12, 24];
pub const SORT_CHOICES: [&str; 4] = ["type", "name", "size", "source"];

#[derive(Clone, Debug, PartialEq)]
pub struct Prefs {
    /// Top-bar icon: only when something needs you (false: always visible, like Linux Mint).
    pub icon_only_when_needed: bool,
    /// Notify after automatic updates were installed.
    pub notify_installed: bool,
    /// How often the top-bar icon looks for new updates, in hours.
    pub check_every: u64,
    /// Order of the list of updates: type, name, size or source.
    pub sort_by: String,
}

impl Default for Prefs {
    fn default() -> Prefs {
        Prefs { icon_only_when_needed: false, notify_installed: true, check_every: 4, sort_by: "type".into() }
    }
}

pub fn path() -> PathBuf {
    let folder = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(dir) => PathBuf::from(dir),
        None => PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config"),
    };
    folder.join("updates-app/settings.ini")
}

/// The "key = value" lines under [prefs].
fn entries(text: &str) -> Vec<(String, String)> {
    let mut inside = false;
    let mut found = Vec::new();
    for line in text.lines().map(str::trim) {
        if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            inside = name == "prefs";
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

fn parse(text: &str) -> Prefs {
    let mut prefs = Prefs::default();
    for (key, value) in entries(text) {
        match key.as_str() {
            "icon_only_when_needed" => prefs.icon_only_when_needed = truth(&value).unwrap_or(prefs.icon_only_when_needed),
            "notify_installed" => prefs.notify_installed = truth(&value).unwrap_or(prefs.notify_installed),
            "check_every" => prefs.check_every = value.parse().ok().filter(|hours| CHECK_CHOICES.contains(hours)).unwrap_or(prefs.check_every),
            "sort_by" if SORT_CHOICES.contains(&value.as_str()) => prefs.sort_by = value,
            _ => {}
        }
    }
    prefs
}

pub fn load() -> Prefs {
    parse(&std::fs::read_to_string(path()).unwrap_or_default())
}

fn with(text: &str, key: &str, value: &str) -> String {
    let mut all = entries(text);
    match all.iter_mut().find(|(known, _)| known == key) {
        Some(entry) => entry.1 = value.to_string(),
        None => all.push((key.to_string(), value.to_string())),
    }
    let mut out = String::from("[prefs]\n");
    for (key, value) in all {
        out += &format!("{key} = {value}\n");
    }
    out + "\n"
}

/// Sets one preference ("true" / "false" for a switch) and keeps the others.
pub fn save(key: &str, value: &str) {
    if crate::demo() {
        return; // (pictures and tests in demo mode never change your settings)
    }
    let path = path();
    let text = with(&std::fs::read_to_string(&path).unwrap_or_default(), key, value);
    if let Some(folder) = path.parent() {
        let _ = std::fs::create_dir_all(folder);
    }
    let draft = path.with_extension("ini.tmp");
    if std::fs::write(&draft, text).is_ok() {
        let _ = std::fs::rename(&draft, &path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_was_written_before() {
        let text = "[prefs]\nicon_only_when_needed = true\nnotify_installed = false\ncheck_every = 12\nsort_by = size\n\n";
        assert_eq!(parse(text), Prefs { icon_only_when_needed: true, notify_installed: false, check_every: 12, sort_by: "size".into() });
        assert_eq!(parse(""), Prefs::default());
        assert_eq!(parse("[prefs]\ncheck_every = 5\nsort_by = colour\nnotify_installed = maybe\n"), Prefs::default());
        assert_eq!(parse("[other]\ncheck_every = 24\n"), Prefs::default());
    }

    #[test]
    fn a_change_keeps_the_rest() {
        let text = with("[prefs]\ncheck_every = 12\nsort_by = size\n", "check_every", "24");
        assert_eq!(text, "[prefs]\ncheck_every = 24\nsort_by = size\n\n");
        let text = with(&text, "notify_installed", "false");
        assert_eq!(parse(&text), Prefs { notify_installed: false, check_every: 24, sort_by: "size".into(), ..Prefs::default() });
        assert_eq!(with("", "sort_by", "name"), "[prefs]\nsort_by = name\n\n");
    }
}
