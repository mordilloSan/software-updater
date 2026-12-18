//! The files the helper changes, and how: replaced in one step, after a copy was kept.

use std::ffi::OsString;
use std::io::Write;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{fail, Done, Stop};

pub const FLATPAK_TIMER: &str = "flatpak-update.timer";

/// Where everything is. Always the system's own places; tests use a folder of their own.
pub struct Paths {
    /// Sets automatic updates on or off.
    pub auto_file: PathBuf,
    /// Adds the non-security sources to the automatic updates.
    pub all_file: PathBuf,
    pub battery_file: PathBuf,
    pub sources_dir: PathBuf,
    pub sources_list: PathBuf,
    pub keyrings: PathBuf,
    pub backups: PathBuf,
    pub skip_file: PathBuf,
    pub os_release: PathBuf,
}

impl Paths {
    pub fn system() -> Paths {
        Paths::under(Path::new("/"))
    }

    pub fn under(root: &Path) -> Paths {
        Paths {
            auto_file: root.join("etc/apt/apt.conf.d/60updates-app"),
            all_file: root.join("etc/apt/apt.conf.d/51unattended-upgrades-all"),
            battery_file: root.join("etc/default/apt-power-ok"),
            sources_dir: root.join("etc/apt/sources.list.d"),
            sources_list: root.join("etc/apt/sources.list"),
            keyrings: root.join("etc/apt/keyrings"),
            backups: root.join("var/backups/updates-app"),
            skip_file: root.join("etc/apt/preferences.d/updates-app.pref"),
            os_release: root.join("etc/os-release"),
        }
    }

    pub fn ubuntu_sources(&self) -> PathBuf {
        self.sources_dir.join("ubuntu.sources")
    }
}

pub fn problem(path: &Path, e: std::io::Error) -> Stop {
    Stop::Because(format!("{}: {e}", path.display()))
}

pub fn read(path: &Path) -> Result<String, Stop> {
    std::fs::read_to_string(path).map_err(|e| problem(path, e))
}

fn with_ending(path: &Path, ending: &str) -> PathBuf {
    let mut name = OsString::from(path.as_os_str());
    name.push(ending);
    PathBuf::from(name)
}

/// Replaces a file in one step (never leaves a half-written one), readable by everybody.
pub fn write(path: &Path, content: &[u8]) -> Done {
    let folder = path.parent().unwrap_or(Path::new("/"));
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos());
    // (apt skips files ending in .disabled, should a draft ever be left behind)
    let draft = folder.join(format!(".updates-helper-{}-{nanos}.disabled", std::process::id()));
    let made = || -> std::io::Result<()> {
        // A new file of our own: never one that is already there, never through a link.
        let mut file = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&draft)?;
        file.write_all(content)?;
        file.set_permissions(std::fs::Permissions::from_mode(0o644))?;
        file.sync_all()?;
        std::fs::rename(&draft, path)
    };
    made().map_err(|e| {
        let _ = std::fs::remove_file(&draft);
        problem(path, e)
    })
}

/// "20261214-153000", by this computer's clock.
fn stamp() -> String {
    // SAFETY: time() and localtime_r() fill the values they are handed, which live on this
    // stack for the whole call; strftime writes at most the buffer's length.
    unsafe {
        let now = libc::time(std::ptr::null_mut());
        let mut parts: libc::tm = std::mem::zeroed();
        libc::localtime_r(&now, &mut parts);
        let mut text = [0u8; 32];
        let length = libc::strftime(text.as_mut_ptr().cast(), text.len(), c"%Y%m%d-%H%M%S".as_ptr(), &parts);
        String::from_utf8_lossy(&text[..length]).into_owned()
    }
}

/// Keeps a copy of a file (if it exists) before it is changed.
pub fn backup(paths: &Paths, path: &Path) -> Done {
    if !path.exists() {
        return Ok(());
    }
    std::fs::create_dir_all(&paths.backups).map_err(|e| problem(&paths.backups, e))?;
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let copy = paths.backups.join(format!("{name}.{}", stamp()));
    std::fs::copy(path, &copy).map(|_| ()).map_err(|e| problem(&copy, e))
}

pub fn remove(path: &Path) -> Done {
    std::fs::remove_file(path).map_err(|e| problem(path, e))
}

/// A real file, not a link to one.
pub fn plain_file(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|about| about.file_type().is_file())
}

/// The names of the files in a folder, in order.
pub fn names_in(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    names
}

// ---------------------------------------------------------------- automatic updates

pub fn unattended(paths: &Paths, on: bool) -> Done {
    let text = format!("// Set by the Updates app: install updates automatically (1) or not (0).\nAPT::Periodic::Unattended-Upgrade \"{}\";\n", u8::from(on));
    write(&paths.auto_file, text.as_bytes())
}

/// apt skips files ending in .disabled, so renaming switches the extra sources off and on.
pub fn other_sources(paths: &Paths, on: bool) -> Done {
    let (file, disabled) = (&paths.all_file, with_ending(&paths.all_file, ".disabled"));
    if !on && file.exists() {
        std::fs::rename(file, &disabled).map_err(|e| problem(file, e))
    } else if on && disabled.exists() {
        std::fs::rename(&disabled, file).map_err(|e| problem(file, e))
    } else if on && !file.exists() {
        fail(format!("{} is missing: cannot turn on the other .deb updates", file.display()))
    } else {
        Ok(())
    }
}

pub fn battery(paths: &Paths, value: &str) -> Done {
    let percent = Some(value).filter(|v| !v.is_empty() && v.len() <= 3 && v.bytes().all(|b| b.is_ascii_digit())).and_then(|v| v.parse::<u32>().ok());
    let Some(percent) = percent.filter(|percent| *percent <= 101) else { return Err(Stop::Usage) };
    let text = format!("# Set by the Updates app. Minimum battery charge (%) for automatic updates\n# while on battery; 101 = only when plugged in. Read by /usr/local/bin/apt-power-ok.\nMIN={percent}\n");
    write(&paths.battery_file, text.as_bytes())
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A folder of its own for one test, laid out like the system.
    pub fn scratch(name: &str) -> (PathBuf, Paths) {
        let root = std::env::temp_dir().join(format!("updates-helper-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for folder in ["etc/apt/apt.conf.d", "etc/apt/sources.list.d", "etc/apt/keyrings", "etc/apt/preferences.d", "etc/default"] {
            std::fs::create_dir_all(root.join(folder)).unwrap();
        }
        std::fs::write(root.join("etc/os-release"), "NAME=\"Ubuntu\"\nVERSION_CODENAME=stonking\nID=ubuntu\n").unwrap();
        let paths = Paths::under(&root);
        (root, paths)
    }

    #[test]
    fn settings_files() {
        let (root, paths) = scratch("settings");
        unattended(&paths, true).ok().unwrap();
        assert!(std::fs::read_to_string(&paths.auto_file).unwrap().ends_with("APT::Periodic::Unattended-Upgrade \"1\";\n"));
        assert_eq!(std::fs::metadata(&paths.auto_file).unwrap().permissions().mode() & 0o777, 0o644);
        unattended(&paths, false).ok().unwrap();
        assert!(std::fs::read_to_string(&paths.auto_file).unwrap().ends_with("\"0\";\n"));
        // (no drafts are left behind)
        assert_eq!(names_in(&root.join("etc/apt/apt.conf.d")), ["60updates-app"]);

        assert!(other_sources(&paths, false).is_ok());
        assert!(matches!(other_sources(&paths, true), Err(Stop::Because(why)) if why.contains("is missing")));
        std::fs::write(&paths.all_file, "x").unwrap();
        other_sources(&paths, false).ok().unwrap();
        assert_eq!(names_in(&root.join("etc/apt/apt.conf.d")), ["51unattended-upgrades-all.disabled", "60updates-app"]);
        other_sources(&paths, true).ok().unwrap();
        other_sources(&paths, true).ok().unwrap();
        assert!(paths.all_file.exists());

        battery(&paths, "75").ok().unwrap();
        assert!(std::fs::read_to_string(&paths.battery_file).unwrap().ends_with("\nMIN=75\n"));
        battery(&paths, "007").ok().unwrap();
        assert!(std::fs::read_to_string(&paths.battery_file).unwrap().ends_with("\nMIN=7\n"));
        for bad in ["102", "-1", "", "5 ", "1e1", "0101", "+5"] {
            assert!(matches!(battery(&paths, bad), Err(Stop::Usage)), "{bad}");
        }
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn copies_and_links() {
        let (root, paths) = scratch("copies");
        let file = root.join("etc/default/thing");
        backup(&paths, &file).ok().unwrap();
        assert!(!paths.backups.exists());
        std::fs::write(&file, "before").unwrap();
        backup(&paths, &file).ok().unwrap();
        let kept = names_in(&paths.backups);
        assert_eq!(kept.len(), 1);
        assert!(kept[0].starts_with("thing.20") && kept[0].len() == "thing.20261214-153000".len());
        assert_eq!(std::fs::read_to_string(paths.backups.join(&kept[0])).unwrap(), "before");

        // Writing over a link replaces the link; what it pointed to stays as it was.
        let (target, link) = (root.join("etc/default/target"), root.join("etc/default/link"));
        std::fs::write(&target, "untouched").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert!(!plain_file(&link) && plain_file(&target));
        write(&link, b"new").ok().unwrap();
        assert_eq!((std::fs::read_to_string(&target).unwrap().as_str(), std::fs::read_to_string(&link).unwrap().as_str()), ("untouched", "new"));
        assert!(plain_file(&link));
        std::fs::remove_dir_all(root).unwrap();
    }
}
