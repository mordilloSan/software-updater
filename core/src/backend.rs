//! Pending updates, installing them, what restarts are due, the automatic-update settings and
//! the packages you hold back.

use std::collections::HashMap;
use std::path::Path;

use crate::pk::{self, Progress};
use crate::{debver, demo, run};

/// Friendly names for the sources on this system (matched on the source's web site).
pub const SOURCE_NAMES: [(&str, &str); 4] = [
    ("packages.mozilla.org", "Mozilla"),
    ("packages.microsoft.com", "Microsoft"),
    ("downloads.claude.ai", "Anthropic"),
    ("ppa.launchpadcontent.net", "Launchpad PPA"),
];

pub fn source_name(site: &str) -> Option<&'static str> {
    SOURCE_NAMES.iter().find(|(known, _)| *known == site).map(|(_, name)| *name)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Group {
    Security,
    Kernel,
    Ubuntu,
    Apps,
    Flatpak,
}

impl Group {
    pub const ALL: [Group; 5] = [Group::Security, Group::Kernel, Group::Ubuntu, Group::Apps, Group::Flatpak];

    pub fn title(self) -> &'static str {
        match self {
            Group::Security => "Security updates",
            Group::Kernel => "Kernel updates",
            Group::Ubuntu => "Ubuntu updates",
            Group::Apps => "Apps from other sources",
            Group::Flatpak => "Flatpak apps",
        }
    }

    /// One word, for a list that is not in groups.
    pub fn word(self) -> &'static str {
        match self {
            Group::Security => "Security",
            Group::Kernel => "Kernel",
            Group::Ubuntu => "Ubuntu",
            Group::Apps => "App",
            Group::Flatpak => "Flatpak",
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Update {
    pub name: String,
    pub old_version: String,
    pub new_version: String,
    pub group: Group,
    /// "Ubuntu", "Mozilla", "Flathub"
    pub source: String,
    pub summary: String,
    /// PackageKit's id; for Flatpak the app's full name.
    pub package_id: String,
    pub needs_restart: bool,
    /// Bytes to download (0: not known); for Flatpak an upper limit.
    pub size: u64,
    /// Flatpak only: "org.gnome.Boxes".
    pub app_id: String,
    /// The Ubuntu source package it is built from ("vim" for vim-common and vim-tiny): packages
    /// from one source are one update and are shown together. Empty for Flatpak.
    pub source_package: String,
}

/// Packages that are (part of) a Linux kernel: a new one starts at the next restart.
fn is_kernel(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("linux-") else { return false };
    let digit_after = |start: &str| rest.strip_prefix(start).is_some_and(|more| more.starts_with(|c: char| c.is_ascii_digit()));
    if ["image", "headers", "modules", "main-modules"].iter().any(|part| rest.starts_with(part)) || digit_after("tools-") || digit_after("cloud-tools-") {
        return true;
    }
    ["generic", "lowlatency", "realtime", "virtual", "oem"].iter().any(|flavour| rest.strip_prefix(flavour).is_some_and(|more| more.is_empty() || more.starts_with('-')))
}

fn needs_restart(name: &str) -> bool {
    ["linux-image", "linux-modules", "dbus", "systemd", "libc6"].iter().any(|start| name.starts_with(start))
}

// ---------------------------------------------------------------- what apt knows

/// One place a version comes from, as `apt-cache policy` names it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Origin {
    /// "Ubuntu" (the o= of its release)
    pub origin: String,
    /// "stonking-security" (a=)
    pub archive: String,
    /// l=
    pub label: String,
    /// "security.ubuntu.com"
    pub site: String,
}

/// From `apt-cache policy` with no package: every source line ("https://… suite/part arch
/// Packages") and what its release says about itself.
pub fn origins(policy: &str) -> HashMap<String, Origin> {
    let mut found: HashMap<String, Origin> = HashMap::new();
    let mut current: Option<String> = None;
    for line in policy.lines() {
        let words = line.trim();
        if let Some(release) = words.strip_prefix("release ") {
            if let Some(origin) = current.as_ref().and_then(|key| found.get_mut(key)) {
                for field in release.split(',') {
                    match field.split_once('=') {
                        Some(("o", value)) => origin.origin = value.to_string(),
                        Some(("a", value)) => origin.archive = value.to_string(),
                        Some(("l", value)) => origin.label = value.to_string(),
                        _ => {}
                    }
                }
            }
        } else if let Some(site) = words.strip_prefix("origin ") {
            if let Some(origin) = current.as_ref().and_then(|key| found.get_mut(key)) {
                origin.site = site.to_string();
            }
        } else if let Some(key) = source_key(words) {
            found.insert(key.clone(), Origin::default());
            current = Some(key);
        }
    }
    found
}

/// " 500 http://… suite/part arch Packages" -> "http://… suite/part arch Packages";
/// None for what is not a source (a version, a heading, the installed-packages file).
fn source_key(line: &str) -> Option<String> {
    let (priority, rest) = line.trim().split_once(' ')?;
    let rest = rest.trim();
    let is_number = !priority.is_empty() && priority.trim_start_matches('-').bytes().all(|b| b.is_ascii_digit());
    (is_number && rest.contains("://") && rest.contains(' ')).then(|| rest.to_string())
}

/// What `apt-cache policy NAMES` says about one package.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Policy {
    pub installed: String,
    pub candidate: String,
    /// Every version on offer or installed, with the source lines it comes from.
    pub versions: Vec<(String, Vec<String>)>,
}

impl Policy {
    pub fn sources_of(&self, version: &str) -> &[String] {
        self.versions.iter().find(|(known, _)| known == version).map_or(&[], |(_, sources)| sources.as_slice())
    }

    /// True when some source offers any version of it.
    pub fn offered(&self) -> bool {
        self.versions.iter().any(|(_, sources)| !sources.is_empty())
    }
}

pub fn policies(text: &str) -> HashMap<String, Policy> {
    let mut found: HashMap<String, Policy> = HashMap::new();
    let mut name = String::new();
    for line in text.lines() {
        let words = line.trim();
        if !line.starts_with(' ') {
            if let Some(package) = words.strip_suffix(':') {
                name = package.to_string();
                found.insert(name.clone(), Policy::default());
            }
            continue;
        }
        let Some(policy) = found.get_mut(&name) else { continue };
        let value = |text: &str| Some(text.trim().to_string()).filter(|v| v != "(none)").unwrap_or_default();
        if let Some(version) = words.strip_prefix("Installed:") {
            policy.installed = value(version);
        } else if let Some(version) = words.strip_prefix("Candidate:") {
            policy.candidate = value(version);
        } else if let Some(key) = source_key(words) {
            if let Some((_, sources)) = policy.versions.last_mut() {
                sources.push(key);
            }
        } else if words != "Version table:" && !words.ends_with("/var/lib/dpkg/status") {
            // "*** 1.2-3 500" or "1.2-3 500": a version and its priority
            let mut parts = words.trim_start_matches("***").split_whitespace();
            if let (Some(version), Some(priority), None) = (parts.next(), parts.next(), parts.next()) {
                if priority.trim_start_matches('-').bytes().all(|b| b.is_ascii_digit()) {
                    policy.versions.push((version.to_string(), Vec::new()));
                }
            }
        }
    }
    found
}

/// Asks apt about packages, a few hundred names at a time.
pub fn ask_policies(names: &[String]) -> HashMap<String, Policy> {
    let mut found = HashMap::new();
    for some in names.chunks(400) {
        let mut command = vec!["apt-cache", "policy", "--"];
        command.extend(some.iter().map(String::as_str));
        found.extend(policies(&run::text(&command, 120)));
    }
    found
}

/// (source, group) of a version, from the sources it comes from.
fn where_from(sources: &[String], known: &HashMap<String, Origin>) -> (String, Group) {
    let found: Vec<&Origin> = sources.iter().filter_map(|key| known.get(key)).collect();
    let Some(first) = found.first() else { return (String::new(), Group::Apps) };
    if found.iter().any(|origin| origin.archive.ends_with("-security")) {
        return ("Ubuntu".to_string(), Group::Security);
    }
    if first.origin == "Ubuntu" {
        return ("Ubuntu".to_string(), Group::Ubuntu);
    }
    let name = source_name(&first.site).map(str::to_string);
    let named = name.or_else(|| [&first.label, &first.origin, &first.site].into_iter().find(|text| !text.is_empty()).cloned());
    (named.unwrap_or_default(), Group::Apps)
}

/// "Package: x … Size: 123" records -> each package's size in bytes.
/// From `apt-cache show`: each package's download size and the source package it is built from
/// (apt leaves "Source:" out when it has the package's own name, and may add a version).
fn shown_fields(shown: &str) -> (HashMap<String, u64>, HashMap<String, String>) {
    let (mut sizes, mut sources) = (HashMap::new(), HashMap::new());
    let mut name = "";
    for line in shown.lines() {
        if let Some(package) = line.strip_prefix("Package: ") {
            name = package.trim();
        } else if let Some(size) = line.strip_prefix("Size: ") {
            sizes.entry(name.to_string()).or_insert_with(|| size.trim().parse().unwrap_or(0));
        } else if let Some(source) = line.strip_prefix("Source: ") {
            sources.entry(name.to_string()).or_insert_with(|| source.split_whitespace().next().unwrap_or_default().to_string());
        }
    }
    (sizes, sources)
}

// ---------------------------------------------------------------- pending updates

/// The updates on offer (Ubuntu packages and Flatpak apps). `refresh`: fetch fresh lists first.
pub fn get_updates(refresh: bool, mut progress: impl FnMut(Progress)) -> Result<Vec<Update>, String> {
    if demo() {
        return Ok(demo_updates());
    }
    if refresh {
        pk::refresh_lists(&mut progress)?;
    }
    let never: Vec<String> = get_held().into_iter().filter(|held| held.version.is_empty() && !held.flatpak).map(|held| held.name).collect();
    let packages: Vec<pk::Package> = pk::updates(&mut progress)?.into_iter().filter(|p| !never.iter().any(|n| n == p.name()) && p.info != pk::INFO_BLOCKED).collect();
    let mut names: Vec<String> = packages.iter().map(|p| p.name().to_string()).collect();
    names.sort();
    names.dedup();
    let (known, about, (size, built_from)) = if names.is_empty() {
        (HashMap::new(), HashMap::new(), (HashMap::new(), HashMap::new()))
    } else {
        let mut show = vec!["apt-cache", "show", "--no-all-versions", "--"];
        show.extend(names.iter().map(String::as_str));
        (origins(&run::text(&["apt-cache", "policy"], 60)), ask_policies(&names), shown_fields(&run::text(&show, 120)))
    };
    let mut updates: Vec<Update> = packages
        .iter()
        .map(|package| {
            let name = package.name();
            let policy = about.get(name);
            let (source, mut group) = policy.map_or((String::new(), Group::Apps), |policy| where_from(policy.sources_of(&policy.candidate), &known));
            if package.info == pk::INFO_SECURITY {
                group = Group::Security;
            }
            if is_kernel(name) {
                group = Group::Kernel;
            }
            Update {
                name: name.to_string(),
                old_version: policy.map(|policy| policy.installed.clone()).unwrap_or_default(),
                new_version: package.version().to_string(),
                group,
                source: if source.is_empty() { "Unknown".to_string() } else { source },
                summary: package.summary.clone(),
                package_id: package.id.clone(),
                needs_restart: needs_restart(name),
                size: size.get(name).copied().unwrap_or(0),
                app_id: String::new(),
                source_package: built_from.get(name).cloned().unwrap_or_else(|| name.to_string()),
            }
        })
        .collect();
    updates.extend(get_flatpak_updates());
    updates.sort_by(|a, b| (a.group, &a.name).cmp(&(b.group, &b.name)));
    Ok(updates)
}

fn get_flatpak_updates() -> Vec<Update> {
    let listed = run::text(&["flatpak", "remote-ls", "--updates", "--columns=application,name,version,origin,ref,download-size"], 120);
    flatpak_updates_from(&listed, &flatpak_masks())
}

fn flatpak_updates_from(listed: &str, masks: &[String]) -> Vec<Update> {
    let mut updates = Vec::new();
    for line in listed.lines() {
        let parts: Vec<&str> = line.split('\t').collect();
        if parts.len() < 5 {
            continue;
        }
        let (app, name, version, origin, full) = (parts[0], parts[1], parts[2], parts[3], parts[4]);
        if masked(app, full, masks) {
            continue; // held back with "Never Update"
        }
        updates.push(Update {
            name: if name.is_empty() { app } else { name }.to_string(),
            old_version: String::new(),
            new_version: if version.is_empty() { "newer build" } else { version }.to_string(),
            group: Group::Flatpak,
            source: capital(origin),
            summary: String::new(),
            package_id: full.to_string(),
            needs_restart: false,
            size: size_from_text(parts.get(5).copied().unwrap_or_default()),
            app_id: app.to_string(),
            source_package: String::new(),
        });
    }
    updates
}

/// "flathub" -> "Flathub"
pub fn capital(word: &str) -> String {
    let mut letters = word.chars();
    match letters.next() {
        Some(first) => first.to_uppercase().chain(letters.flat_map(char::to_lowercase)).collect(),
        None => String::new(),
    }
}

/// Flatpak apps that are held back (flatpak mask, system installation), as Flatpak's patterns.
pub fn flatpak_masks() -> Vec<String> {
    if demo() {
        return vec!["org.gimp.GIMP".to_string()];
    }
    if !run::have("flatpak") {
        return Vec::new();
    }
    run::text(&["flatpak", "mask", "--system"], 30).lines().map(str::trim).filter(|line| !line.is_empty() && !line.contains(' ')).map(str::to_string).collect()
}

/// A pattern with "*" (any stretch) and "?" (any one character) against a whole text.
fn matches(pattern: &str, text: &str) -> bool {
    let (pattern, text): (Vec<char>, Vec<char>) = (pattern.chars().collect(), text.chars().collect());
    let (mut p, mut t, mut star, mut mark) = (0, 0, None, 0);
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            star = Some(p);
            mark = t;
            p += 1;
        } else if let Some(at) = star {
            p = at + 1;
            mark += 1;
            t = mark;
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

fn masked(app_id: &str, full: &str, masks: &[String]) -> bool {
    masks.iter().any(|mask| matches(mask, app_id) || matches(mask, full) || matches(&format!("*/{mask}/*"), full))
}

/// Seconds since the lists of available packages were last downloaded, by this app or anything else.
pub fn lists_age() -> f64 {
    if demo() {
        return 0.0;
    }
    let stamps = ["/var/lib/apt/periodic/update-success-stamp", "/var/lib/apt/lists/partial", "/var/lib/apt/lists"];
    let newest = stamps.iter().filter_map(|stamp| std::fs::metadata(stamp).ok()?.modified().ok()).max();
    match newest {
        Some(when) => when.elapsed().map_or(0.0, |age| age.as_secs_f64()),
        None => f64::INFINITY,
    }
}

/// "685.2 MB" (as Flatpak prints sizes) -> bytes; 0 if it is not a size.
pub fn size_from_text(text: &str) -> u64 {
    let text = text.replace('\u{a0}', " ");
    let text = text.trim_start();
    let end = text.find(|c: char| !(c.is_ascii_digit() || c == '.' || c == ',')).unwrap_or(text.len());
    let Ok(number) = text[..end].replace(',', ".").parse::<f64>() else { return 0 };
    let unit = text[end..].trim_start();
    let (power, rest) = match unit.chars().next() {
        Some('k') => (1, &unit[1..]),
        Some('M') => (2, &unit[1..]),
        Some('G') => (3, &unit[1..]),
        Some('T') => (4, &unit[1..]),
        _ => (0, unit),
    };
    if !rest.strip_prefix('i').unwrap_or(rest).starts_with('B') {
        return 0;
    }
    (number * 1000f64.powi(power)) as u64
}

/// The changelog of one update (may take a few seconds: it is downloaded when asked for).
pub fn get_changelog(update: &Update) -> String {
    if demo() {
        return format!(
            "{} ({}) stonking-security; urgency=medium\n\n  * SECURITY UPDATE: Example fix for the demo\n    - debian/patches/CVE-2026-150246-1.patch: stop parsing after \"--\".\n    - CVE-2026-150246\n  * Fix a crash on start (LP: #2141234)\n\n -- Example Maintainer <maintainer@example.com>  Thu, 17 Dec 2026 10:00:00 +0000\n",
            if update.source_package.is_empty() { &update.name } else { &update.source_package },
            update.new_version
        );
    }
    if update.group == Group::Flatpak {
        return "Flatpak apps do not publish changelogs here. Search for the app to see its page.".to_string();
    }
    match pk::changelog(&update.package_id) {
        Ok(text) if text.is_empty() => "No changelog was published for this update.".to_string(),
        Ok(text) => text,
        Err(why) => format!("Could not get the changelog: {why}"),
    }
}

// ---------------------------------------------------------------- installing

#[derive(Debug, Default, PartialEq)]
pub struct Installed {
    /// None: all went well.
    pub error: Option<String>,
    /// The names of what did get installed.
    pub done: Vec<String>,
}

/// Installs the given updates now (no restart needed to install).
pub fn install(updates: &[Update], mut progress: impl FnMut(Progress)) -> Installed {
    if demo() {
        for (n, update) in updates.iter().enumerate() {
            progress(Progress { percent: Some((100 * n / updates.len()) as u32), text: format!("Installing {}", update.name) });
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
        return Installed { error: None, done: updates.iter().map(|u| u.name.clone()).collect() };
    }
    let mut done = Vec::new();
    let packages: Vec<&Update> = updates.iter().filter(|u| u.group != Group::Flatpak).collect();
    if !packages.is_empty() {
        if let Err(why) = pk::install_updates(packages.iter().map(|u| u.package_id.clone()).collect(), &mut progress) {
            return Installed { error: Some(why), done };
        }
        done.extend(packages.iter().map(|u| u.name.clone()));
    }
    for update in updates.iter().filter(|u| u.group == Group::Flatpak) {
        progress(Progress { percent: None, text: format!("Updating {}", update.name) });
        let said = run::command(&["flatpak", "update", "--noninteractive", "--assumeyes", &update.package_id], 3600);
        if !said.ok() {
            let why = Some(said.err.trim().to_string()).filter(|text| !text.is_empty());
            return Installed { error: Some(why.unwrap_or_else(|| "Flatpak update failed".to_string())), done };
        }
        done.push(update.name.clone());
    }
    Installed { error: None, done }
}

// ---------------------------------------------------------------- system status

/// None if no restart is needed, else the packages that asked for one.
pub fn restart_needed() -> Option<Vec<String>> {
    if demo() {
        return Some(vec!["dbus-broker".to_string()]);
    }
    if !Path::new("/run/reboot-required").exists() {
        return None;
    }
    let mut names: Vec<String> = std::fs::read_to_string("/run/reboot-required.pkgs").unwrap_or_default().lines().map(str::trim).filter(|l| !l.is_empty()).map(str::to_string).collect();
    names.sort();
    names.dedup();
    Some(names)
}

/// The version of a newer Ubuntu release you can upgrade to, if there is one.
pub fn new_ubuntu_release() -> Option<String> {
    if demo() {
        return Some("27.04".to_string());
    }
    release_in(&run::text(&["do-release-upgrade", "-c"], 120))
}

fn release_in(said: &str) -> Option<String> {
    let rest = said.split_once("New release '")?.1;
    let (version, after) = rest.split_once('\'')?;
    after.trim_start().starts_with("available").then(|| version.to_string())
}

fn os_release(key: &str) -> String {
    let text = std::fs::read_to_string("/etc/os-release").unwrap_or_default();
    let found = text.lines().find_map(|line| line.strip_prefix(key)?.strip_prefix('='));
    found.unwrap_or_default().trim().trim_matches('"').to_string()
}

pub fn codename() -> String {
    os_release("VERSION_CODENAME")
}

/// (version, the day its support ends "YYYY-MM-DD") for the running Ubuntu, if known.
pub fn ubuntu_support_end() -> Option<(String, String)> {
    let table = std::fs::read_to_string("/usr/share/distro-info/ubuntu.csv").ok()?;
    let code = codename();
    table.lines().map(|line| line.split(',').collect::<Vec<_>>()).find(|f| f.len() > 5 && f[2] == code).map(|f| (os_release("VERSION_ID"), f[5].to_string()))
}

// ---------------------------------------------------------------- the helper

pub const HELPER: &str = "/usr/local/libexec/updates-app/updates-helper";

/// Runs one command of the root helper: a service on the system bus, which the bus starts when
/// called and which has polkit ask for the password.
pub fn run_helper(args: &[&str]) -> Result<(), String> {
    use glib::variant::ToVariant;
    const SERVICE: &str = "local.Updates.Helper";
    // (kernels and repairs take their time, and so may the password)
    const AN_HOUR_MS: i32 = 3_600_000;
    if demo() {
        return Ok(());
    }
    let call = || -> Result<(), glib::Error> {
        let none = gio::Cancellable::NONE;
        let bus = gio::bus_get_sync(gio::BusType::System, none)?;
        bus.call_sync(Some(SERVICE), "/local/Updates/Helper", SERVICE, "Run", Some(&(args.to_vec(),).to_variant()), None, gio::DBusCallFlags::NONE, AN_HOUR_MS, none)?;
        Ok(())
    };
    call().map_err(|error| helper_error(gio::DBusError::remote_error(&error).as_deref(), error.message()))
}

/// What to tell the person when the helper did not do it: `name` is the error's name on the
/// bus (None: the call itself failed), `said` what came with it.
fn helper_error(name: Option<&str>, said: &str) -> String {
    match name {
        Some("org.freedesktop.DBus.Error.ServiceUnknown" | "org.freedesktop.DBus.Error.Spawn.ServiceNotFound") => "The Software Updater's helper is not installed.".to_string(),
        // (GLib puts "GDBus.Error:the.error.Name: " before what the helper said)
        Some(name) => said.strip_prefix("GDBus.Error:").and_then(|rest| rest.strip_prefix(name)).and_then(|rest| rest.strip_prefix(": ")).unwrap_or(said).to_string(),
        None => format!("The helper could not be reached: {said}"),
    }
}

pub fn run_flatpak(args: &[&str]) -> Result<(), String> {
    if demo() {
        return Ok(());
    }
    let mut command = vec!["flatpak"];
    command.extend(args);
    let said = run::command(&command, 600);
    if said.ok() { Ok(()) } else { Err(said.last_error_line().unwrap_or_else(|| "Flatpak could not do it.".to_string())) }
}

// ---------------------------------------------------------------- automatic-update settings

/// The non-security .deb sources of the automatic updates.
const ALL_SOURCES_FILE: &str = "/etc/apt/apt.conf.d/51unattended-upgrades-all";
const FLATPAK_TIMER: &str = "flatpak-update.timer";
const BATTERY_FILE: &str = "/etc/default/apt-power-ok";
pub const BATTERY_DEFAULT: u32 = 50;
pub const PLUGGED_ONLY: u32 = 101;

#[derive(Clone, Debug, PartialEq)]
pub struct AutoSettings {
    /// Automatic updates are on (Ubuntu security updates).
    pub security: bool,
    /// … and also every other .deb source.
    pub deb: bool,
    /// Daily Flatpak updates.
    pub flatpak: bool,
    /// Minimum % on battery; PLUGGED_ONLY: only when plugged in.
    pub battery: u32,
    /// "Sun 2026-12-13 06:01:48 WET", empty if unknown.
    pub next_run: String,
    pub helper_installed: bool,
    pub flatpak_installed: bool,
}

fn systemctl(args: &[&str]) -> String {
    let mut command = vec!["systemctl"];
    command.extend(args);
    run::text(&command, 20).trim().to_string()
}

/// apt-config's "V='1'" -> on, "V='0'" or nothing -> off.
fn periodic_on(said: &str) -> bool {
    let digits: String = said.split_once("V=").map_or("", |(_, rest)| rest).trim_start_matches('\'').chars().take_while(char::is_ascii_digit).collect();
    !digits.is_empty() && digits != "0"
}

fn battery_in(text: &str) -> u32 {
    let found = text.lines().find_map(|line| line.strip_prefix("MIN=").filter(|v| !v.is_empty() && v.bytes().all(|b| b.is_ascii_digit())));
    found.and_then(|value| value.parse().ok()).unwrap_or(BATTERY_DEFAULT)
}

pub fn auto_settings() -> AutoSettings {
    let security = periodic_on(&run::text(&["apt-config", "shell", "V", "APT::Periodic::Unattended-Upgrade"], 20));
    let battery = battery_in(&std::fs::read_to_string(BATTERY_FILE).unwrap_or_default());
    let flatpak = systemctl(&["is-enabled", FLATPAK_TIMER]) == "enabled";
    let timer = if security || !flatpak { "apt-daily-upgrade.timer" } else { FLATPAK_TIMER };
    AutoSettings {
        security,
        deb: security && Path::new(ALL_SOURCES_FILE).exists(),
        flatpak,
        battery,
        next_run: systemctl(&["show", timer, "-p", "NextElapseUSecRealtime", "--value"]),
        helper_installed: is_executable(HELPER),
        flatpak_installed: run::have("flatpak"),
    }
}

fn is_executable(path: &str) -> bool {
    use std::os::unix::fs::PermissionsExt;
    std::fs::metadata(path).is_ok_and(|file| file.is_file() && file.permissions().mode() & 0o111 != 0)
}

// ---------------------------------------------------------------- held-back packages

/// Written by the helper.
const SKIP_FILE: &str = "/etc/apt/preferences.d/updates-app.pref";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Held {
    /// The package's name, or the Flatpak app's id.
    pub name: String,
    /// Empty: never update it; else only this version is skipped.
    pub version: String,
    pub flatpak: bool,
    /// Flatpak: the app's name ("Boxes").
    pub title: String,
}

/// One row of what dpkg knows: its state ("ii " installed, "rc " leftovers, "hi " held), the
/// package, its version and its size on disk in bytes.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub status: String,
    pub name: String,
    pub version: String,
    pub size: u64,
}

impl Row {
    /// Fully or partly on disk as a program (not just leftover settings).
    pub fn installed(&self) -> bool {
        self.status.chars().nth(1) == Some('i')
    }
}

pub fn dpkg_list(pattern: Option<&str>) -> Vec<Row> {
    let mut command = vec!["dpkg-query", "-W", "-f=${db:Status-Abbrev}\\t${Package}\\t${Version}\\t${Installed-Size}\\n"];
    command.extend(pattern);
    dpkg_rows(&run::text(&command, 120))
}

fn dpkg_rows(listed: &str) -> Vec<Row> {
    listed
        .lines()
        .map(|line| {
            let mut parts = line.split('\t');
            let mut next = || parts.next().unwrap_or_default().to_string();
            let (status, name, version, size) = (next(), next(), next(), next());
            Row { status, name, version, size: size.parse::<u64>().map_or(0, |kib| kib * 1024) }
        })
        .collect()
}

/// (package, version) pairs of the helper's file of skipped versions.
pub fn skips_in(text: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = text.lines().collect();
    let mut found = Vec::new();
    for at in 0..lines.len().saturating_sub(2) {
        let name = lines[at].strip_prefix("Package: ").filter(|name| !name.is_empty() && !name.contains(char::is_whitespace));
        let version = lines[at + 1].strip_prefix("Pin: version ").filter(|v| !v.is_empty() && !v.contains(char::is_whitespace));
        if let (Some(name), Some(version), "Pin-Priority: -1") = (name, version, lines[at + 2]) {
            found.push((name.to_string(), version.to_string()));
        }
    }
    found
}

fn held_from(rows: &[Row], skip_file: &str) -> Vec<Held> {
    let mut held: Vec<Held> = rows.iter().filter(|row| row.status.starts_with('h')).map(|row| Held { name: row.name.clone(), ..Default::default() }).collect();
    for (name, version) in skips_in(skip_file) {
        let bare = name.split(':').next().unwrap_or_default();
        let current = rows.iter().find(|row| row.installed() && row.name == bare).map(|row| row.version.as_str());
        // (a skipped version that is installed or behind us by now no longer counts)
        if current.is_some_and(|current| !current.is_empty() && debver::compare(current, &version).is_ge()) {
            continue;
        }
        held.push(Held { name, version, ..Default::default() });
    }
    held
}

/// Packages you chose not to update: held back for good, or with one version skipped.
pub fn get_held() -> Vec<Held> {
    if demo() {
        return vec![
            Held { name: "libreoffice-core".into(), ..Default::default() },
            Held { name: "thunderbird".into(), version: "140.2.0+build1".into(), ..Default::default() },
            Held { name: "org.gimp.GIMP".into(), flatpak: true, title: "GNU Image Manipulation Program".into(), ..Default::default() },
        ];
    }
    let mut held = held_from(&dpkg_list(None), &std::fs::read_to_string(SKIP_FILE).unwrap_or_default());
    let masks = flatpak_masks();
    if !masks.is_empty() {
        let listed = run::text(&["flatpak", "list", "--system", "--app", "--columns=application,name"], 30);
        let titles: HashMap<&str, &str> = listed.lines().filter_map(|line| line.split_once('\t')).collect();
        held.extend(masks.into_iter().map(|mask| Held { title: titles.get(mask.as_str()).unwrap_or(&"").to_string(), name: mask, flatpak: true, ..Default::default() }));
    }
    held.sort_by_key(|h| if h.title.is_empty() { h.name.to_lowercase() } else { h.title.to_lowercase() });
    held
}

pub fn hold(name: &str) -> Result<(), String> {
    run_helper(&["hold", name])
}

pub fn skip_version(name: &str, version: &str) -> Result<(), String> {
    run_helper(&["skip", name, version])
}

pub fn hold_flatpak(app_id: &str) -> Result<(), String> {
    run_helper(&["flatpak-hold", app_id])
}

pub fn release(held: &Held) -> Result<(), String> {
    if held.flatpak {
        run_helper(&["flatpak-release", &held.name])
    } else {
        run_helper(&[if held.version.is_empty() { "unhold" } else { "unskip" }, &held.name])
    }
}

fn demo_updates() -> Vec<Update> {
    let make = |name: &str, old: &str, new: &str, group, source: &str, summary: &str, restart, size| Update {
        name: name.into(),
        old_version: old.into(),
        new_version: new.into(),
        group,
        source: source.into(),
        summary: summary.into(),
        package_id: String::new(),
        needs_restart: restart,
        size,
        app_id: String::new(),
        source_package: name.into(),
    };
    let from = |source: &str, update: Update| Update { source_package: source.into(), ..update };
    vec![
        make("openssl", "3.5.3-1ubuntu1", "3.5.3-1ubuntu1.1", Group::Security, "Ubuntu", "Secure Sockets Layer toolkit", false, 1_420_000),
        from("shadow", make("libsubid5", "1:4.19.3-2ubuntu2.1", "1:4.19.3-2ubuntu2.2", Group::Security, "Ubuntu", "subordinate id handling library -- shared library", false, 25_000)),
        from("shadow", make("passwd", "1:4.19.3-2ubuntu2.1", "1:4.19.3-2ubuntu2.2", Group::Security, "Ubuntu", "change and administer password and group data", false, 1_100_000)),
        from("vim", make("vim-common", "2:9.2.0-1ubuntu1", "2:9.2.0-1ubuntu1.1", Group::Ubuntu, "Ubuntu", "Vi IMproved - Common files", false, 500_000)),
        from("vim", make("vim-tiny", "2:9.2.0-1ubuntu1", "2:9.2.0-1ubuntu1.1", Group::Ubuntu, "Ubuntu", "Vi IMproved - enhanced vi editor - compact version", false, 884_000)),
        make("linux-image-7.3.0-16-generic", "", "7.3.0-16.16", Group::Kernel, "Ubuntu", "Signed kernel image generic", true, 15_900_000),
        make("dbus-broker", "37-5ubuntu5", "37-5ubuntu5.1", Group::Ubuntu, "Ubuntu", "Linux D-Bus Message Broker", true, 212_000),
        make("pipewire", "1.6.8-1ubuntu4", "1.6.8-1ubuntu4.26.10.1", Group::Ubuntu, "Ubuntu", "audio and video processing engine", false, 96_300),
        make("code", "1.150.0-1796795979", "1.150.1-1797059361", Group::Apps, "Microsoft", "Code editing. Redefined.", false, 112_400_000),
        make("firefox", "162.0~build1", "162.0.1~build1", Group::Apps, "Mozilla", "Mozilla Firefox", false, 78_600_000),
        Update { package_id: "app/org.gnome.Boxes/x86_64/stable".into(), app_id: "org.gnome.Boxes".into(), ..make("Boxes", "", "49.1", Group::Flatpak, "Flathub", "", false, 49_100_000) },
    ]
}

#[cfg(test)]
mod tests {
    #[test]
    fn helper_errors_in_plain_words() {
        use super::helper_error;
        let failed = "local.Updates.Helper.Error.Failed";
        assert_eq!(helper_error(Some(failed), "GDBus.Error:local.Updates.Helper.Error.Failed: E: Unable to locate package x"), "E: Unable to locate package x");
        assert_eq!(helper_error(Some(failed), "no prefix"), "no prefix");
        assert_eq!(helper_error(Some("org.freedesktop.DBus.Error.ServiceUnknown"), "GDBus.Error:…"), "The Software Updater's helper is not installed.");
        assert_eq!(helper_error(None, "Timeout was reached"), "The helper could not be reached: Timeout was reached");
    }

    use super::*;

    const GLOBAL: &str = "Package files:\n 100 /var/lib/dpkg/status\n     release a=now\n 500 https://packages.microsoft.com/repos/code stable/main amd64 Packages\n     release o=code stable,a=stable,n=stable,l=code stable,c=main,b=amd64\n     origin packages.microsoft.com\n 500 http://security.ubuntu.com/ubuntu stonking-security/main amd64 Packages\n     release v=26.10,o=Ubuntu,a=stonking-security,n=stonking,l=Ubuntu,c=main,b=amd64\n     origin security.ubuntu.com\n 500 https://mirrors.example.pt/ubuntu stonking-updates/main amd64 Packages\n     release v=26.10,o=Ubuntu,a=stonking-updates,n=stonking,l=Ubuntu,c=main,b=amd64\n     origin mirrors.example.pt\n 500 https://example.org/apt ./ Packages\n     release o=,a=,l=\n     origin example.org\nPinned packages:\n";
    const SOME: &str = "code:\n  Installed: 1.150.0\n  Candidate: 1.150.1\n  Version table:\n     1.150.1 500\n        500 https://packages.microsoft.com/repos/code stable/main amd64 Packages\n *** 1.150.0 100\n        100 /var/lib/dpkg/status\nlibc6:\n  Installed: 2.44-1\n  Candidate: 2.44-2\n  Version table:\n     2.44-2 500\n        500 https://mirrors.example.pt/ubuntu stonking-updates/main amd64 Packages\n        500 http://security.ubuntu.com/ubuntu stonking-security/main amd64 Packages\n *** 2.44-1 100\n        100 /var/lib/dpkg/status\nhello:\n  Installed: (none)\n  Candidate: 2.12\n  Version table:\n     2.12 500\n        500 https://mirrors.example.pt/ubuntu stonking-updates/main amd64 Packages\nlocal-thing:\n  Installed: 1.0\n  Candidate: 1.0\n  Version table:\n *** 1.0 100\n        100 /var/lib/dpkg/status\nodd:\n  Installed: (none)\n  Candidate: 3\n  Version table:\n     3 500\n        500 https://example.org/apt ./ Packages\n";

    #[test]
    fn reads_what_apt_says() {
        let known = origins(GLOBAL);
        assert_eq!(known.len(), 4);
        assert_eq!(known["https://packages.microsoft.com/repos/code stable/main amd64 Packages"], Origin { origin: "code stable".into(), archive: "stable".into(), label: "code stable".into(), site: "packages.microsoft.com".into() });
        let about = policies(SOME);
        assert_eq!((about["code"].installed.as_str(), about["code"].candidate.as_str(), about["code"].versions.len()), ("1.150.0", "1.150.1", 2));
        assert_eq!(about["hello"].installed, "");
        assert!(about["hello"].offered() && !about["local-thing"].offered());
        let from = |name: &str| where_from(about[name].sources_of(&about[name].candidate), &known);
        assert_eq!(from("code"), ("Microsoft".to_string(), Group::Apps));
        assert_eq!(from("libc6"), ("Ubuntu".to_string(), Group::Security));
        assert_eq!(from("hello"), ("Ubuntu".to_string(), Group::Ubuntu));
        assert_eq!(from("local-thing"), (String::new(), Group::Apps));
        assert_eq!(from("odd"), ("example.org".to_string(), Group::Apps));
        let (sizes, sources) = shown_fields("Package: a\nVersion: 1\nSize: 120\n\nPackage: b\nSource: glibc (2.44-1)\nSize: 7\n");
        assert_eq!(sizes["b"], 7);
        assert_eq!(sources["b"], "glibc");
        assert!(!sources.contains_key("a"));
    }

    #[test]
    fn knows_kernels_and_restarts() {
        for name in ["linux-image-7.3.0-16-generic", "linux-headers-generic", "linux-modules-extra-7.3.0-16-generic", "linux-tools-7.3.0-16", "linux-generic", "linux-generic-hwe-26.10", "linux-oem"] {
            assert!(is_kernel(name), "{name}");
        }
        for name in ["linux-firmware", "linux-tools-common", "linux-base", "linuxdoc", "linux-libc-dev", "linux-genericx"] {
            assert!(!is_kernel(name), "{name}");
        }
        assert!(needs_restart("libc6") && needs_restart("systemd-sysv") && !needs_restart("firefox"));
    }

    #[test]
    fn flatpak_updates_and_holds() {
        let listed = "org.gnome.Boxes\tBoxes\t49.1\tflathub\tapp/org.gnome.Boxes/x86_64/stable\t49.1\u{a0}MB\norg.gimp.GIMP\tGIMP\t3.0\tflathub\tapp/org.gimp.GIMP/x86_64/stable\t1 MB\norg.x.Platform\t\t\tflathub\truntime/org.x.Platform/x86_64/1\t\nshort\tline\n";
        let updates = flatpak_updates_from(listed, &["org.gimp.GIMP".to_string()]);
        assert_eq!(updates.len(), 2);
        assert_eq!((updates[0].name.as_str(), updates[0].source.as_str(), updates[0].size, updates[0].app_id.as_str()), ("Boxes", "Flathub", 49_100_000, "org.gnome.Boxes"));
        assert_eq!((updates[1].name.as_str(), updates[1].new_version.as_str(), updates[1].size), ("org.x.Platform", "newer build", 0));
        assert!(matches("org.gimp.*", "org.gimp.GIMP") && matches("*", "x") && matches("a?c", "abc") && !matches("org.gimp", "org.gimp.GIMP"));
        assert!(masked("org.a.B", "app/org.a.B/x86_64/stable", &["org.a.B".to_string()]) && !masked("org.a.B", "app/org.a.B/x86_64/stable", &["org.a".to_string()]));
        assert_eq!((size_from_text("685.2 MB"), size_from_text("1,5 GiB"), size_from_text("12 kB"), size_from_text("soon"), size_from_text("3 bytes")), (685_200_000, 1_500_000_000, 12_000, 0, 0));
        assert_eq!(capital("flatHUB"), "Flathub");
    }

    #[test]
    fn settings_and_small_readings() {
        assert!(periodic_on("V='1'\n") && !periodic_on("V='0'\n") && !periodic_on("") && periodic_on("V=2"));
        assert_eq!((battery_in("# note\nMIN=75\n"), battery_in("MIN=x\n"), battery_in("")), (75, 50, 50));
        assert_eq!(release_in("Checking…\nNew release '27.04' available.\nRun 'do-release-upgrade'").as_deref(), Some("27.04"));
        assert_eq!(release_in("No new release found.\n"), None);
    }

    #[test]
    fn held_back_packages() {
        let rows = dpkg_rows("ii \tfirefox\t162.0\t300\nhi \tlibreoffice-core\t25.8\t1000\nrc \told\t1\t\nii \tthunderbird\t140.1\t5\nii \tvlc\t3.1\t5\n");
        assert_eq!((rows[0].size, rows[2].size, rows[2].installed(), rows[1].installed()), (307_200, 0, false, true));
        let file = "# Versions skipped\n\nPackage: thunderbird\nPin: version 140.2.0+build1\nPin-Priority: -1\n\nPackage: vlc\nPin: version 3.0\nPin-Priority: -1\n\nPackage: gone\nPin: version 2\nPin-Priority: -1\n";
        assert_eq!(skips_in(file).len(), 3);
        let held = held_from(&rows, file);
        let names: Vec<(&str, &str)> = held.iter().map(|h| (h.name.as_str(), h.version.as_str())).collect();
        // (vlc 3.0 is behind the installed 3.1; "gone" is not installed, so its skip still stands)
        assert_eq!(names, [("libreoffice-core", ""), ("thunderbird", "140.2.0+build1"), ("gone", "2")]);
    }
}
