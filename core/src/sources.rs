//! Software sources: Ubuntu's own, PPAs and other repositories, Flatpak remotes, download
//! mirrors and the signing keys downloads are checked against.

use std::collections::HashMap;
use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gio::prelude::*;

use crate::backend::{codename, run_helper, source_name};
use crate::dates::nice_day_of;
use crate::{demo, run};

const SOURCES_DIR: &str = "/etc/apt/sources.list.d";
pub const DEFAULT_MIRROR: &str = "http://archive.ubuntu.com/ubuntu/";

/// (name in the file, title, what it is)
pub const COMPONENTS: [(&str, &str, &str); 4] = [
    ("main", "Main", "Free software supported by Canonical"),
    ("restricted", "Restricted", "Proprietary drivers for devices"),
    ("universe", "Universe", "Free software maintained by the community"),
    ("multiverse", "Multiverse", "Software restricted by copyright or law"),
];
pub const POCKETS: [(&str, &str, &str); 4] = [
    ("security", "Security updates", "Fixes for security problems"),
    ("updates", "Recommended updates", "Bug fixes from Ubuntu"),
    ("backports", "Backports", "Newer versions of some apps"),
    ("proposed", "Pre-release updates", "Updates still being tested; can break things"),
];

/// Ubuntu's own sources, as /etc/apt/sources.list.d/ubuntu.sources has them.
#[derive(Clone, Debug, PartialEq)]
pub struct Official {
    pub codename: String,
    pub mirror: String,
    pub components: Vec<String>,
    pub pockets: Vec<String>,
    pub source_code: bool,
}

/// One file of other sources (a PPA or a publisher's repository).
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    /// The file's name in /etc/apt/sources.list.d.
    pub file: String,
    pub name: String,
    pub detail: String,
    pub enabled: bool,
    /// "user/name" for a Launchpad PPA, else empty.
    pub ppa: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Remote {
    pub name: String,
    pub title: String,
    pub url: String,
    pub enabled: bool,
}

/// The paragraphs of a .sources file, each as {field in lower case: value}.
pub fn parse_deb822(text: &str) -> Vec<HashMap<String, String>> {
    let mut stanzas = Vec::new();
    let mut current: HashMap<String, String> = HashMap::new();
    let mut last: Option<String> = None;
    for line in text.lines() {
        if line.starts_with('#') {
            continue;
        }
        if line.trim().is_empty() {
            if !current.is_empty() {
                stanzas.push(std::mem::take(&mut current));
            }
            last = None;
        } else if line.starts_with([' ', '\t']) && last.is_some() {
            if let Some(value) = last.as_ref().and_then(|key| current.get_mut(key)) {
                value.push('\n');
                value.push_str(line.trim());
            }
        } else if let Some((key, value)) = line.split_once(':') {
            let key = key.trim().to_lowercase();
            current.insert(key.clone(), value.trim().to_string());
            last = Some(key);
        }
    }
    if !current.is_empty() {
        stanzas.push(current);
    }
    stanzas
}

fn field<'a>(stanza: &'a HashMap<String, String>, name: &str) -> &'a str {
    stanza.get(name).map_or("", String::as_str)
}

fn enabled(stanza: &HashMap<String, String>) -> bool {
    !stanza.get("enabled").is_some_and(|value| value.to_lowercase() == "no")
}

fn with_slash(address: &str) -> String {
    if address.ends_with('/') { address.to_string() } else { format!("{address}/") }
}

pub fn official_sources() -> Official {
    let name = codename();
    if demo() {
        let all = |list: &[&str]| list.iter().map(|s| s.to_string()).collect();
        return Official { codename: name, mirror: DEFAULT_MIRROR.into(), components: all(&["main", "restricted", "universe", "multiverse"]), pockets: all(&["security", "updates", "backports"]), source_code: false };
    }
    official_from(&std::fs::read_to_string(format!("{SOURCES_DIR}/ubuntu.sources")).unwrap_or_default(), &name)
}

fn official_from(text: &str, name: &str) -> Official {
    let mut found = Official { codename: name.to_string(), mirror: DEFAULT_MIRROR.to_string(), components: Vec::new(), pockets: Vec::new(), source_code: false };
    for stanza in parse_deb822(text).iter().filter(|stanza| enabled(stanza)) {
        let suites: Vec<&str> = field(stanza, "suites").split_whitespace().collect();
        if suites.contains(&name) {
            found.mirror = field(stanza, "uris").split_whitespace().next().unwrap_or(DEFAULT_MIRROR).to_string();
        }
        for part in field(stanza, "components").split_whitespace() {
            if !found.components.iter().any(|known| known == part) {
                found.components.push(part.to_string());
            }
        }
        found.source_code |= field(stanza, "types").split_whitespace().any(|kind| kind == "deb-src");
        for suite in suites {
            if let Some(pocket) = suite.strip_prefix(name).and_then(|rest| rest.strip_prefix('-')) {
                if !found.pockets.iter().any(|known| known == pocket) {
                    found.pockets.push(pocket.to_string());
                }
            }
        }
    }
    if found.components.is_empty() {
        found.components.push("main".to_string());
    }
    found.mirror = with_slash(&found.mirror);
    found
}

/// One "deb" line of a .list file.
#[derive(Debug, PartialEq)]
pub struct Line {
    pub enabled: bool,
    /// What stands in square brackets, without them.
    pub options: String,
    pub uri: String,
    pub suite: String,
    pub components: Vec<String>,
}

/// The lines of a .list file that name a source (also the ones switched off with "#").
/// `with_source_code`: "deb-src" lines too.
pub fn one_line_entries(text: &str, with_source_code: bool) -> Vec<Line> {
    let mut found = Vec::new();
    for line in text.lines() {
        let mut rest = line.trim_start();
        let enabled = !rest.starts_with('#');
        rest = rest.trim_start_matches('#').trim_start();
        // (one "#" only switches a line off; more are a comment's own business)
        if !enabled && line.trim_start()[1..].trim_start().starts_with('#') {
            continue;
        }
        let Some(after) = rest.strip_prefix("deb-src").filter(|_| with_source_code).or_else(|| rest.strip_prefix("deb")) else { continue };
        if !after.starts_with(char::is_whitespace) {
            continue;
        }
        let mut after = after.trim_start();
        let mut options = String::new();
        if let Some(inside) = after.strip_prefix('[') {
            let Some((inner, behind)) = inside.split_once(']') else { continue };
            if !behind.starts_with(char::is_whitespace) {
                continue;
            }
            options = inner.to_string();
            after = behind.trim_start();
        }
        let mut words = after.split_whitespace();
        let (Some(uri), Some(suite)) = (words.next(), words.next()) else { continue };
        found.push(Line { enabled, options, uri: uri.to_string(), suite: suite.to_string(), components: words.map(str::to_string).collect() });
    }
    found
}

fn host(address: &str) -> &str {
    match address.split_once("://") {
        Some((scheme, rest)) if !scheme.is_empty() && scheme.chars().all(|c| c.is_alphanumeric() || c == '_') => rest.split('/').next().unwrap_or(rest),
        _ => address,
    }
}

/// (enabled, address, suite, components) of every "deb" entry of a source file.
fn entries_of(file: &str, text: &str) -> Vec<(bool, String, String, Vec<String>)> {
    if file.ends_with(".sources") {
        parse_deb822(text)
            .iter()
            .filter(|stanza| field(stanza, "types").split_whitespace().any(|kind| kind == "deb"))
            .map(|stanza| {
                let first = |name: &str| field(stanza, name).split_whitespace().next().unwrap_or_default().to_string();
                (enabled(stanza), first("uris"), first("suites"), field(stanza, "components").split_whitespace().map(str::to_string).collect())
            })
            .collect()
    } else {
        one_line_entries(text, false).into_iter().map(|line| (line.enabled, line.uri, line.suite, line.components)).collect()
    }
}

fn source_from(file: &str, text: &str) -> Option<Source> {
    let entries = entries_of(file, text);
    let (_, uri, suite, parts) = entries.first()?;
    let site = host(uri);
    let ppa = if site == "ppa.launchpadcontent.net" { uri.split('/').skip(3).take(2).collect::<Vec<_>>().join("/") } else { String::new() };
    let name = if ppa.is_empty() { source_name(site).unwrap_or(site).to_string() } else { ppa.clone() };
    let detail = format!("{uri} {suite}{}", if parts.is_empty() { String::new() } else { format!(" · {}", parts.join(", ")) });
    Some(Source { file: file.to_string(), name, detail, enabled: entries.iter().any(|entry| entry.0), ppa })
}

/// The files of /etc/apt/sources.list.d (and sources.list before them): (path, name).
fn source_files(with_main_list: bool) -> Vec<(String, String)> {
    let mut names: Vec<String> = std::fs::read_dir(SOURCES_DIR).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).collect();
    names.sort();
    let mut files: Vec<(String, String)> = names.into_iter().map(|name| (format!("{SOURCES_DIR}/{name}"), name)).collect();
    if with_main_list {
        files.insert(0, ("/etc/apt/sources.list".to_string(), "sources.list".to_string()));
    }
    files
}

/// Other apt sources (PPAs and additional repositories): one entry per file.
pub fn get_sources() -> Vec<Source> {
    if demo() {
        let make = |file: &str, name: &str, detail: &str, enabled, ppa: &str| Source { file: file.into(), name: name.into(), detail: detail.into(), enabled, ppa: ppa.into() };
        return vec![
            make("git-core.sources", "git-core/ppa", "ppa.launchpadcontent.net · stonking", true, "git-core/ppa"),
            make("mozilla.sources", "Mozilla", "https://packages.mozilla.org/apt/ mozilla · main", true, ""),
            make("claude.list", "Anthropic", "https://downloads.claude.ai/claude-desktop/apt/stable stable · main", false, ""),
        ];
    }
    source_files(false)
        .into_iter()
        .filter(|(path, name)| name != "ubuntu.sources" && (name.ends_with(".sources") || name.ends_with(".list")) && Path::new(path).is_file())
        .filter_map(|(path, name)| source_from(&name, &std::fs::read_to_string(path).ok()?))
        .collect()
}

pub fn get_remotes() -> Vec<Remote> {
    if demo() {
        return vec![Remote { name: "flathub".into(), title: "Flathub".into(), url: "https://dl.flathub.org/repo/".into(), enabled: true }];
    }
    if !run::have("flatpak") {
        return Vec::new();
    }
    remotes_from(&run::text(&["flatpak", "remotes", "--system", "--show-disabled", "--columns=name,title,url,options"], 30))
}

fn remotes_from(listed: &str) -> Vec<Remote> {
    listed
        .lines()
        .filter_map(|line| {
            let mut parts = line.split('\t');
            let mut next = || parts.next().unwrap_or_default().to_string();
            let (name, title, url, options) = (next(), next(), next(), next());
            (!name.is_empty()).then(|| Remote { title: if title.is_empty() { name.clone() } else { title }, name, url, enabled: !options.contains("disabled") })
        })
        .collect()
}

pub fn set_official(official: &Official) -> Result<(), String> {
    let chosen = |all: &[(&str, &str, &str)], have: &[String]| all.iter().map(|(key, _, _)| *key).filter(|key| have.iter().any(|h| h == key)).collect::<Vec<_>>().join(",");
    let pockets = chosen(&POCKETS, &official.pockets);
    run_helper(&["official", &official.mirror, &chosen(&COMPONENTS, &official.components), if pockets.is_empty() { "none" } else { &pockets }, if official.source_code { "on" } else { "off" }])
}

// ---------------------------------------------------------------- fetching from the internet

/// Reads an address (at most `limit` bytes of it), giving up after `seconds`.
fn fetch(address: &str, limit: usize, seconds: u64) -> Result<Vec<u8>, String> {
    let stop = gio::Cancellable::new();
    let watch = stop.clone();
    let (done, finished) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if finished.recv_timeout(Duration::from_secs(seconds)).is_err() {
            watch.cancel();
        }
    });
    let read = || -> Result<Vec<u8>, glib::Error> {
        let stream = gio::File::for_uri(address).read(Some(&stop))?;
        let mut all = Vec::new();
        while all.len() <= limit {
            let bytes = stream.read_bytes(64 * 1024, Some(&stop))?;
            if bytes.is_empty() {
                break;
            }
            all.extend_from_slice(&bytes);
        }
        Ok(all)
    };
    let result = read().map_err(|e| e.message().to_string());
    let _ = done.send(());
    result
}

/// A repository's signing key from a https address or a file of yours (read as you, not as root).
fn fetch_key(place: &str) -> Result<Vec<u8>, String> {
    let key = if place.starts_with("https://") {
        fetch(place, 1_000_000, 20)?
    } else {
        let path = match place.strip_prefix("~/") {
            Some(rest) => Path::new(&std::env::var("HOME").unwrap_or_default()).join(rest),
            None => Path::new(place).to_path_buf(),
        };
        std::fs::read(path).map_err(|e| e.to_string())?
    };
    if key.len() > 1_000_000 { Err("it is too big to be a key".to_string()) } else { Ok(key) }
}

/// Bytes as text made of letters, digits, "+" and "/" (base64), to pass to the helper.
fn base64(bytes: &[u8]) -> String {
    const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let n = u32::from(chunk[0]) << 16 | u32::from(*chunk.get(1).unwrap_or(&0)) << 8 | u32::from(*chunk.get(2).unwrap_or(&0));
        for (at, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            out.push(if at <= chunk.len() { LETTERS[(n >> shift & 63) as usize] as char } else { '=' });
        }
    }
    out
}

pub fn add_repository(name: &str, uri: &str, suite: &str, components: &[&str], key_place: &str) -> Result<(), String> {
    let key = fetch_key(key_place).map_err(|why| format!("Could not get the signing key: {why}"))?;
    let parts = if components.is_empty() { "-".to_string() } else { components.join(",") };
    run_helper(&["repo-add", name, uri, suite, &parts, &base64(&key)])
}

// ---------------------------------------------------------------- mirrors

const ZONES: &str = "/usr/share/zoneinfo/zone1970.tab";
const COUNTRIES: &str = "/usr/share/zoneinfo/iso3166.tab";
/// How many mirrors are tested at most, from how many of the nearest countries, how many at a time.
const MIRRORS: usize = 50;
const NEIGHBOURS: usize = 12;
const AT_A_TIME: usize = 8;

/// One server that carries Ubuntu's packages.
#[derive(Clone, Debug, PartialEq)]
pub struct Mirror {
    /// "https://mirrors.up.pt/ubuntu/"
    pub address: String,
    /// The country it is listed for ("Portugal"); empty for Ubuntu's main server.
    pub country: String,
}

/// This computer's time zone ("Europe/Lisbon").
fn zone() -> Option<String> {
    let zone = std::fs::canonicalize("/etc/localtime").ok()?;
    Some(zone.to_string_lossy().split_once("zoneinfo/")?.1.to_string())
}

/// "+3843-00908" or "+404251-0740023" (degrees, minutes and maybe seconds, north and east) -> radians.
fn place(text: &str) -> Option<(f64, f64)> {
    let split = text.char_indices().skip(1).find(|(_, c)| *c == '+' || *c == '-')?.0;
    let angle = |part: &str, degrees: usize| -> Option<f64> {
        let (sign, digits) = (if part.starts_with('-') { -1.0 } else { 1.0 }, part.get(1..)?);
        let number = |from: usize, to: usize| digits.get(from..to).and_then(|n| n.parse::<f64>().ok());
        let seconds = if digits.len() > degrees + 2 { number(degrees + 2, degrees + 4)? } else { 0.0 };
        Some(sign * (number(0, degrees)? + number(degrees, degrees + 2)? / 60.0 + seconds / 3600.0).to_radians())
    };
    Some((angle(&text[..split], 2)?, angle(&text[split..], 3)?))
}

/// The countries nearest to a time zone, its own first: their codes ("PT", "ES", "MA", ...).
/// `table` is zone1970.tab: lines of "codes<tab>place<tab>zone".
fn countries_near(table: &str, zone: &str, count: usize) -> Vec<String> {
    let lines: Vec<(&str, (f64, f64), &str)> = table
        .lines()
        .filter(|line| !line.starts_with('#'))
        .filter_map(|line| {
            let mut parts = line.split('\t');
            Some((parts.next()?, place(parts.next()?)?, parts.next()?.trim()))
        })
        .collect();
    let Some(&(_, here, _)) = lines.iter().find(|(_, _, name)| *name == zone) else { return Vec::new() };
    // (How far apart two places on the globe are: enough to tell near from far.)
    let apart = |a: (f64, f64), b: (f64, f64)| {
        let h = ((b.0 - a.0) / 2.0).sin().powi(2) + a.0.cos() * b.0.cos() * ((b.1 - a.1) / 2.0).sin().powi(2);
        2.0 * h.sqrt().min(1.0).asin()
    };
    let mut far: Vec<(f64, &str)> = Vec::new();
    for (codes, there, _) in &lines {
        for code in codes.split(',') {
            let distance = apart(here, *there);
            match far.iter_mut().find(|(_, known)| *known == code) {
                Some(known) => known.0 = known.0.min(distance),
                None => far.push((distance, code)),
            }
        }
    }
    far.sort_by(|a, b| a.0.total_cmp(&b.0));
    far.into_iter().take(count).map(|(_, code)| code.to_string()).collect()
}

/// "PT" -> "Portugal" (iso3166.tab: lines of "code<tab>name").
fn country_name(table: &str, code: &str) -> String {
    let named = table.lines().filter(|line| !line.starts_with('#')).filter_map(|line| line.split_once('\t')).find(|(known, _)| *known == code);
    named.map_or(code, |(_, name)| name.trim()).to_string()
}

fn addresses(fetched: &str) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for mirror in fetched.lines() {
        let mirror = with_slash(mirror.trim());
        if (mirror.starts_with("http://") || mirror.starts_with("https://")) && mirror.len() > 9 && !found.contains(&mirror) {
            found.push(mirror);
        }
    }
    found
}

/// Ubuntu's main server, the mirror in use, then each country's mirrors (nearest country
/// first), `limit` at most. Ubuntu answers for a country that has no mirrors with those of its
/// whole part of the world: such a list holds other countries' mirrors, and is passed over.
fn mirror_list(current: &str, lists: &[(String, Vec<String>)], limit: usize) -> Vec<Mirror> {
    let mut found: Vec<Mirror> = Vec::new();
    for address in [DEFAULT_MIRROR, current] {
        let address = with_slash(address.trim());
        if !found.iter().any(|known| known.address == address) {
            found.push(Mirror { address, country: String::new() });
        }
    }
    for (at, (country, list)) in lists.iter().enumerate() {
        // (A mirror is listed for one country only, but for the main server, which ends every list:
        // a list that shares one with a shorter or an equal list is no country's own.)
        let main = with_slash(DEFAULT_MIRROR);
        let regional = lists.iter().enumerate().any(|(other, (_, theirs))| other != at && theirs.len() <= list.len() && theirs.iter().any(|mirror| *mirror != main && list.contains(mirror)));
        if regional {
            continue;
        }
        for address in list {
            match found.iter().position(|known| &known.address == address) {
                // (The one in use learns which country it is in.)
                Some(at) if found[at].country.is_empty() && found[at].address != with_slash(DEFAULT_MIRROR) => found[at].country = country.clone(),
                Some(_) => {}
                None if found.len() < limit => found.push(Mirror { address: address.clone(), country: country.clone() }),
                None => {}
            }
        }
    }
    found
}

/// The mirrors to choose from: those of your country and of the countries around it (which
/// country that is, is told by the time zone), plus the main server and the one in use.
pub fn get_mirrors(current: &str) -> Vec<Mirror> {
    if crate::demo() {
        let made_up = |country: &str, hosts: &[&str]| (country.to_string(), hosts.iter().map(|host| format!("https://{host}/ubuntu/")).collect::<Vec<_>>());
        let lists = [
            made_up("Portugal", &["mirrors.example.pt", "ftp.example.pt", "ubuntu.uni.example.pt", "espelho.example.pt", "mirror.net.example.pt", "old.example.pt"]),
            made_up("Spain", &["ftp.example.es", "ubuntu.uni.example.es", "mirror.example.es", "softlibre.example.es", "espejo.example.es", "ftp.uni.example.es", "mirror.net.example.es"]),
            made_up("Morocco", &["mirror.example.ma", "ubuntu.example.ma"]),
            made_up("France", &["ftp.example.fr", "miroir.example.fr", "ubuntu.uni.example.fr", "mirror.net.example.fr", "ftp.lab.example.fr", "miroir.uni.example.fr", "mirrors.example.fr", "ubuntu.example.fr"]),
            made_up("Britain (UK)", &["mirror.example.uk", "ftp.example.uk", "ubuntu.uni.example.uk", "mirrors.net.example.uk", "mirror.lab.example.uk", "ftp.uni.example.uk"]),
        ];
        return mirror_list(current, &lists, MIRRORS);
    }
    let near = zone().map(|zone| countries_near(&std::fs::read_to_string(ZONES).unwrap_or_default(), &zone, NEIGHBOURS)).unwrap_or_default();
    // (No country known: Ubuntu's own guess of the mirrors near this connection.)
    let codes = if near.is_empty() { vec!["mirrors".to_string()] } else { near };
    let names = std::fs::read_to_string(COUNTRIES).unwrap_or_default();
    let asked: Vec<_> = codes
        .into_iter()
        .map(|code| {
            let name = if code == "mirrors" { String::new() } else { country_name(&names, &code) };
            std::thread::spawn(move || {
                let fetched = fetch(&format!("http://mirrors.ubuntu.com/{code}.txt"), 100_000, 6).unwrap_or_default();
                (name, addresses(&String::from_utf8_lossy(&fetched)))
            })
        })
        .collect();
    let lists: Vec<(String, Vec<String>)> = asked.into_iter().filter_map(|list| list.join().ok()).collect();
    mirror_list(current, &lists, MIRRORS)
}

/// apt's own downloader: what it gets from a mirror is what an update will get.
const APT_HELPER: &str = "/usr/lib/apt/apt-helper";

/// Whether apt itself can fetch this Ubuntu version's signed index from the mirror, the first
/// file every check for updates asks for (None: no answer in time, worth a second try).
/// A mirror may answer a browser and still turn apt away: some sit behind a firewall that
/// blocks apt's name on plain http and only lets it through on https, so asking any other
/// way than apt does calls such a mirror good when no update can come from it.
fn apt_fetches(mirror: &str, codename: &str) -> Option<bool> {
    static COUNT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let count = COUNT.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let kept = std::env::temp_dir().join(format!("updates-mirror-{}-{count}", std::process::id()));
    let (address, file) = (format!("{mirror}dists/{codename}/InRelease"), kept.to_string_lossy().into_owned());
    let began = Instant::now();
    let done = crate::run::command(&[APT_HELPER, "-o", "Acquire::http::Timeout=5", "-o", "Acquire::https::Timeout=5", "-o", "Acquire::Retries=0", "download-file", &address, &file], 12);
    let arrived = std::fs::metadata(&kept).map(|file| file.len() > 0).unwrap_or(false);
    let _ = std::fs::remove_file(&kept);
    match done.code {
        Some(0) => Some(arrived),
        // (Turned away at once: believed. Given up on after a wait: the line may have dropped.)
        Some(_) if began.elapsed() < Duration::from_secs(4) => Some(false),
        _ => None,
    }
}

/// True when the mirror answers apt and has this Ubuntu version.
pub fn mirror_answers(mirror: &str, codename: &str) -> bool {
    if crate::demo() {
        // (Made up, but always the same for a mirror; a few do not answer.)
        let sum: u32 = mirror.bytes().map(u32::from).sum();
        std::thread::sleep(Duration::from_millis(u64::from(200 + sum % 900)));
        return sum % 9 != 0;
    }
    if std::path::Path::new(APT_HELPER).exists() {
        let ask = || apt_fetches(mirror, codename);
        return ask().or_else(ask).unwrap_or(false);
    }
    // (No apt-helper: a quick look at a small file instead.)
    // (One that plainly says it has no such file is believed; one that is slow to answer or
    // drops the line gets a second chance.)
    let ask = || {
        let stop = gio::Cancellable::new();
        let watch = stop.clone();
        let (done, finished) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            if finished.recv_timeout(Duration::from_secs(5)).is_err() {
                watch.cancel();
            }
        });
        let found = gio::File::for_uri(&format!("{mirror}dists/{codename}/Release")).read(Some(&stop)).and_then(|stream| stream.read_bytes(4096, Some(&stop)));
        let _ = done.send(());
        match found {
            Ok(start) => Some(!start.is_empty()),
            Err(why) if why.matches(gio::IOErrorEnum::NotFound) || why.matches(gio::IOErrorEnum::PermissionDenied) => Some(false),
            Err(_) => None,
        }
    };
    ask().or_else(ask).unwrap_or(false)
}

/// How long a mirror's speed is measured for, after the time a download takes to get going.
const WARM_UP: Duration = Duration::from_millis(400);
const MEASURED: Duration = Duration::from_millis(1600);
/// A mirror that sends nothing for this long is given up on.
const PATIENCE: Duration = Duration::from_secs(6);
/// No more than this is downloaded from one mirror (a fast line gets there before the time is up).
const ENOUGH: usize = 20_000_000;

/// Bytes a second, from how much had arrived at which moments since the first byte:
/// what came after the warm-up, over the time it took (None: too little to tell).
fn speed_of(arrived: &[(Duration, usize)]) -> Option<f64> {
    let &(end, all) = arrived.last()?;
    // (A download that was over before the warm-up was: all of it counts.)
    let (start, before) = arrived.iter().rev().find(|(at, _)| *at <= WARM_UP).copied().filter(|_| end > WARM_UP).unwrap_or((Duration::ZERO, 0));
    let seconds = (end - start).as_secs_f64();
    (all > before && seconds > 0.0).then(|| (all - before) as f64 / seconds)
}

/// Download speed in bytes a second: a big file is downloaded for about two seconds, and what
/// arrives once the download is going is counted (None: it fails, or has no such file).
pub fn mirror_speed(mirror: &str, codename: &str) -> Option<f64> {
    if crate::demo() {
        let sum: u32 = mirror.bytes().map(u32::from).sum();
        std::thread::sleep(Duration::from_millis(250));
        return Some(f64::from(4_000_000 + sum.wrapping_mul(2_654_435_761) % 38_000_000));
    }
    let arch = if cfg!(target_arch = "aarch64") { "arm64" } else { "amd64" };
    let address = format!("{mirror}dists/{codename}/Contents-{arch}.gz");
    let stop = gio::Cancellable::new();
    let watch = stop.clone();
    let (done, finished) = std::sync::mpsc::channel::<()>();
    std::thread::spawn(move || {
        if finished.recv_timeout(PATIENCE).is_err() {
            watch.cancel();
        }
    });
    let mut arrived: Vec<(Duration, usize)> = Vec::new();
    let mut read = || -> Result<(), glib::Error> {
        let stream = gio::File::for_uri(&address).read(Some(&stop))?;
        let (mut all, mut first) = (0, None);
        loop {
            let bytes = stream.read_bytes(256 * 1024, Some(&stop))?;
            let since = first.get_or_insert_with(Instant::now).elapsed();
            if bytes.is_empty() {
                return Ok(());
            }
            all += bytes.len();
            arrived.push((since, all));
            if since >= WARM_UP + MEASURED || all >= ENOUGH {
                return Ok(());
            }
        }
    };
    // (One that stalls half-way still has a speed: what it managed.)
    let _ = read();
    let _ = done.send(());
    speed_of(&arrived)
}

/// What the test of the mirrors has found out, by the mirror's place in the list.
pub enum Tested {
    /// It turns apt away at its listed http address and answers at this https one, which is
    /// its address from here on (told just before its `Answers`).
    Moved(usize, String),
    /// Whether it answers at all (every mirror gets one of these first).
    Answers(usize, bool),
    /// How fast it is (those that answer, one after the other).
    Speed(usize, Option<f64>),
    /// Its speed measured once more, because the first time it was far slower than the others
    /// (a mirror may stall for a moment): the better of the two.
    Again(usize, Option<f64>),
}

/// A mirror this many times slower than the middle one is measured once more.
const FAR_SLOWER: f64 = 5.0;

/// The mirrors to measure once more: places of those far slower than the middle one.
fn odd_ones(speeds: &[(usize, Option<f64>)]) -> Vec<usize> {
    let mut known: Vec<f64> = speeds.iter().filter_map(|(_, speed)| *speed).collect();
    known.sort_by(f64::total_cmp);
    let Some(&middle) = known.get(known.len() / 2) else { return Vec::new() };
    speeds.iter().filter(|(_, speed)| speed.unwrap_or(0.0) < middle / FAR_SLOWER).map(|(at, _)| *at).collect()
}

/// The address the mirror answers apt at: its own or, for a http one that does not answer,
/// the same over https when that does and is not a mirror of the list already (None: neither).
fn working_address(mirror: &str, codename: &str, list: &[String], answers: &dyn Fn(&str, &str) -> bool) -> Option<String> {
    if answers(mirror, codename) {
        return Some(mirror.to_string());
    }
    let secure = format!("https://{}", mirror.strip_prefix("http://")?);
    (!list.contains(&secure) && answers(&secure, codename)).then_some(secure)
}

/// Tests the mirrors and tells what it finds as it goes: first whether each one answers
/// (several at a time; a http one that does not is tried over https), then the speed of those that do, one at a time so that they do not
/// take the line from each other, then once more the speed of those that came out far slower
/// than the rest. `stop` ends it early.
pub fn test_mirrors(mirrors: &[Mirror], codename: &str, stop: &std::sync::atomic::AtomicBool, tell: &mut dyn FnMut(Tested)) {
    use std::sync::atomic::Ordering;
    let next = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let list: std::sync::Arc<Vec<String>> = std::sync::Arc::new(mirrors.iter().map(|mirror| mirror.address.clone()).collect());
    let (found, results) = std::sync::mpsc::channel();
    for _ in 0..AT_A_TIME.min(list.len()) {
        let (next, list, found, codename) = (next.clone(), list.clone(), found.clone(), codename.to_string());
        std::thread::spawn(move || loop {
            let at = next.fetch_add(1, Ordering::SeqCst);
            let Some(mirror) = list.get(at) else { break };
            if found.send((at, working_address(mirror, &codename, &list, &mirror_answers))).is_err() {
                break;
            }
        });
    }
    drop(found);
    let mut answering = Vec::new();
    let mut list: Vec<String> = list.to_vec();
    for (at, address) in results {
        let answers = address.is_some();
        if let Some(address) = address.filter(|address| *address != list[at]) {
            list[at] = address.clone();
            tell(Tested::Moved(at, address));
        }
        tell(Tested::Answers(at, answers));
        if answers {
            answering.push(at);
        }
    }
    answering.sort_unstable();
    let mut speeds: Vec<(usize, Option<f64>)> = Vec::new();
    for at in answering {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let speed = mirror_speed(&list[at], codename);
        speeds.push((at, speed));
        tell(Tested::Speed(at, speed));
    }
    for at in odd_ones(&speeds) {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let first = speeds.iter().find(|(place, _)| *place == at).and_then(|(_, speed)| *speed);
        let again = mirror_speed(&list[at], codename);
        tell(Tested::Again(at, if again.unwrap_or(0.0) > first.unwrap_or(0.0) { again } else { first }));
    }
}

/// The order to show tested mirrors in: fastest first, those that do not work last; places in the list.
pub fn fastest_first(speeds: &[Option<f64>]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..speeds.len()).collect();
    order.sort_by(|&a, &b| speeds[b].unwrap_or(0.0).total_cmp(&speeds[a].unwrap_or(0.0))); // (stable: ties stay nearest first)
    order
}

// ---------------------------------------------------------------- signing keys

const KEY_DIRS: [&str; 2] = ["/etc/apt/keyrings", "/etc/apt/trusted.gpg.d"];
pub const KEY_WARN_DAYS: f64 = 30.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Key {
    /// The key's file; empty when the key is written inside the source's own file.
    pub path: String,
    /// Who the key says it belongs to.
    pub owner: String,
    /// Seconds since 1970; 0: never.
    pub expires: f64,
    /// The sources signed with it.
    pub used_by: Vec<String>,
    /// Ours to remove: in /etc/apt/keyrings and used by no source.
    pub removable: bool,
    /// Empty when it is fine.
    pub problem: String,
}

impl Key {
    /// True for a key that sources without one of their own fall back on.
    pub fn shared(&self) -> bool {
        self.path.starts_with(&format!("{}/", KEY_DIRS[1]))
    }
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())
}

/// For every apt source entry: (file, its key files, a key written inside the file).
fn signed_by(files: &[(String, String)]) -> Vec<(String, Vec<String>, String)> {
    let mut found = Vec::new();
    let paths = |text: &str| text.split(|c: char| c.is_whitespace() || c == ',').filter(|p| p.starts_with('/')).map(str::to_string).collect::<Vec<_>>();
    for (name, text) in files {
        if name.ends_with(".sources") {
            for stanza in parse_deb822(text).iter().filter(|stanza| !field(stanza, "uris").is_empty()) {
                let value = field(stanza, "signed-by");
                if value.contains("BEGIN PGP") {
                    let key = value.lines().map(|line| if line == "." { "" } else { line }).collect::<Vec<_>>().join("\n");
                    found.push((name.clone(), Vec::new(), key.trim().to_string()));
                } else {
                    found.push((name.clone(), paths(value), String::new()));
                }
            }
        } else if name.ends_with(".list") {
            for line in one_line_entries(text, true).into_iter().filter(|line| line.uri.contains("://")) {
                let keys = line.options.split_whitespace().find_map(|option| option.strip_prefix("signed-by=")).unwrap_or_default();
                found.push((name.clone(), paths(keys), String::new()));
            }
        }
    }
    found
}

/// gpg writes odd characters of a name as "\x3a".
fn unescaped(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.find("\\x") {
        out.push_str(&rest[..at]);
        match rest.get(at + 2..at + 4).and_then(|hex| u8::from_str_radix(hex, 16).ok()) {
            Some(byte) => {
                out.push(byte as char);
                rest = &rest[at + 4..];
            }
            None => {
                out.push_str("\\x");
                rest = &rest[at + 2..];
            }
        }
    }
    out + rest
}

/// (owner, expires, problem) from gpg's --with-colons listing of one key file.
fn key_facts(colons: &str, now: f64) -> (String, f64, String) {
    struct Block {
        owner: String,
        until: f64,
        bad: bool,
        signers: Vec<f64>,
    }
    let mut blocks: Vec<Block> = Vec::new();
    for line in colons.lines() {
        let f: Vec<&str> = line.split(':').chain(std::iter::repeat("").take(12)).collect();
        let Ok(until) = (if f[6].is_empty() { Ok(0.0) } else { f[6].parse::<f64>() }) else { continue };
        match f[0] {
            "pub" => blocks.push(Block { owner: String::new(), until, bad: matches!(f[1], "r" | "d"), signers: if f[11].contains('s') { vec![until] } else { vec![] } }),
            "sub" if f[11].contains('s') && f[1] != "r" => {
                if let Some(block) = blocks.last_mut() {
                    block.signers.push(until);
                }
            }
            "uid" if f[1] != "r" => {
                if let Some(block) = blocks.last_mut().filter(|block| block.owner.is_empty()) {
                    block.owner = unescaped(f[9]);
                }
            }
            _ => {}
        }
    }
    let Some(first) = blocks.first() else { return (String::new(), 0.0, "Not a signing key".to_string()) };
    // ("Some Name <someone@example.org>": the name is enough)
    let name = match first.owner.rfind('<') {
        Some(at) if first.owner.trim_end().ends_with('>') => first.owner[..at].trim_end(),
        _ => first.owner.trim(),
    };
    let mut owner = if name.is_empty() { "Unnamed key".to_string() } else { name.to_string() };
    if blocks.len() > 1 {
        owner += &format!(" and {} more", blocks.len() - 1);
    }
    let forever = f64::INFINITY;
    let or_forever = |when: f64| if when == 0.0 { forever } else { when };
    let good: Vec<&Block> = blocks.iter().filter(|block| !block.bad).collect();
    if good.is_empty() {
        return (owner, 0.0, "Revoked by its owner".to_string());
    }
    // A key is good for as long as it and one of its signing parts are; the file as long as its best key.
    let until = good.iter().map(|block| or_forever(block.until).min(block.signers.iter().map(|s| or_forever(*s)).fold(f64::NEG_INFINITY, f64::max).max(if block.signers.is_empty() { forever } else { f64::NEG_INFINITY }))).fold(f64::NEG_INFINITY, f64::max);
    if until < now {
        return (owner, until, format!("Expired on {}", nice_day_of(until)));
    }
    (owner, if until == forever { 0.0 } else { until }, String::new())
}

/// The signing keys of your software sources (apt checks every download against them).
pub fn get_keys() -> Vec<Key> {
    if demo() {
        let make = |path: &str, owner: &str, expires: f64, used_by: &[&str], removable, problem: String| Key { path: path.into(), owner: owner.into(), expires, used_by: used_by.iter().map(|s| s.to_string()).collect(), removable, problem };
        let gone = now() - 40.0 * 86_400.0;
        return vec![
            make("/usr/share/keyrings/ubuntu-archive-keyring.gpg", "Ubuntu Archive Automatic Signing Key (2012) and 1 more", 0.0, &["Ubuntu"], false, String::new()),
            make("/etc/apt/keyrings/packages.mozilla.org.asc", "Artifact Registry Repository Signer", 0.0, &["Mozilla"], false, String::new()),
            make("", "Launchpad PPA for Ubuntu Git Maintainers", 0.0, &["git-core/ppa"], false, String::new()),
            make("/usr/share/keyrings/claude-desktop-archive-keyring.asc", "Anthropic", now() + 20.0 * 86_400.0, &["Anthropic"], false, String::new()),
            make("/etc/apt/keyrings/spotify.gpg", "Spotify Public Repository Signing Key", gone, &[], true, format!("Expired on {}", nice_day_of(gone))),
        ];
    }
    let mut names: HashMap<String, String> = get_sources().into_iter().map(|source| (source.file, source.name)).collect();
    names.insert("ubuntu.sources".to_string(), "Ubuntu".to_string());
    let files: Vec<(String, String)> = source_files(true).into_iter().filter_map(|(path, name)| Some((name, std::fs::read_to_string(path).ok()?))).collect();
    // key file, or the key's own text -> the sources that use it (in the order they were found)
    let mut uses: Vec<(String, Vec<String>)> = Vec::new();
    let mut note = |key: String, user: Option<&String>| {
        let at = uses.iter().position(|(known, _)| *known == key).unwrap_or_else(|| {
            uses.push((key, Vec::new()));
            uses.len() - 1
        });
        if let Some(user) = user.filter(|user| !uses[at].1.contains(user)) {
            uses[at].1.push(user.clone());
        }
    };
    for (file, paths, inline) in signed_by(&files) {
        let user = names.get(&file).cloned().unwrap_or(file);
        for key in paths.into_iter().chain(Some(inline).filter(|text| !text.is_empty())) {
            note(key, Some(&user));
        }
    }
    for folder in KEY_DIRS {
        let mut found: Vec<String> = std::fs::read_dir(folder).into_iter().flatten().flatten().map(|entry| entry.file_name().to_string_lossy().into_owned()).filter(|name| name.ends_with(".gpg") || name.ends_with(".asc")).collect();
        found.sort();
        for name in found {
            note(format!("{folder}/{name}"), None);
        }
    }
    // gpg's own files go into a folder made for this, not into your home.
    let scratch = std::env::temp_dir().join(format!("updates-keys-{}-{}", std::process::id(), now() as u64));
    let _ = std::fs::create_dir_all(&scratch);
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&scratch, std::fs::Permissions::from_mode(0o700));
    }
    let home = scratch.to_string_lossy().into_owned();
    let mut keys = Vec::new();
    for (key, users) in uses {
        let inline = key.contains("BEGIN PGP");
        let base = Path::new(&key).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
        if !inline && !Path::new(&key).is_file() {
            keys.push(Key { owner: base, path: key, expires: 0.0, used_by: users, removable: false, problem: "The key file is missing".to_string() });
            continue;
        }
        let file = if inline {
            let file = format!("{home}/inline.asc");
            let _ = std::fs::write(&file, format!("{key}\n"));
            file
        } else {
            key.clone()
        };
        let listed = run::text(&["gpg", "--batch", "--no-options", "--homedir", &home, "--show-keys", "--with-colons", &file], 30);
        let (owner, expires, problem) = key_facts(&listed, now());
        let removable = !inline && users.is_empty() && Path::new(&key).parent() == Some(Path::new(KEY_DIRS[0]));
        keys.push(Key { path: if inline { String::new() } else { key }, owner: if owner.is_empty() { base } else { owner }, expires, used_by: users, removable, problem });
    }
    let _ = std::fs::remove_dir_all(&scratch);
    keys.sort_by(|a, b| (a.used_by.is_empty(), a.used_by.join(", ").to_lowercase(), &a.path).cmp(&(b.used_by.is_empty(), b.used_by.join(", ").to_lowercase(), &b.path)));
    keys
}

/// What is wrong with the keys your sources use, in words (also: about to expire).
pub fn key_problems(keys: &[Key]) -> Vec<String> {
    let soon = now() + KEY_WARN_DAYS * 86_400.0;
    let mut found = Vec::new();
    for key in keys.iter().filter(|key| !key.used_by.is_empty()) {
        let who = key.used_by.join(", ");
        if !key.problem.is_empty() {
            let mut letters = key.problem.chars();
            let first: String = letters.next().map(|c| c.to_lowercase().collect()).unwrap_or_default();
            found.push(format!("{who}: {first}{}", letters.as_str()));
        } else if key.expires > 0.0 && key.expires < soon {
            found.push(format!("{who}: the key expires on {}", nice_day_of(key.expires)));
        }
    }
    found
}

pub fn remove_key(key: &Key) -> Result<(), String> {
    let name = Path::new(&key.path).file_name().map(|name| name.to_string_lossy().into_owned()).unwrap_or_default();
    run_helper(&["key-remove", &name])
}

/// Every enabled apt source line: (file, address, suite, part).
fn source_entries(files: &[(String, String)]) -> Vec<(String, String, String, String)> {
    let mut found = Vec::new();
    let mut add = |file: &str, uris: &[&str], suites: &[&str], parts: &[&str]| {
        for uri in uris {
            for suite in suites {
                for part in if parts.is_empty() { &[""][..] } else { parts } {
                    found.push((file.to_string(), uri.trim_end_matches('/').to_string(), suite.to_string(), part.to_string()));
                }
            }
        }
    };
    for (name, text) in files {
        if name.ends_with(".sources") {
            for stanza in parse_deb822(text).iter().filter(|stanza| enabled(stanza) && field(stanza, "types").split_whitespace().any(|kind| kind == "deb")) {
                let words = |name: &str| field(stanza, name).split_whitespace().collect::<Vec<_>>();
                add(name, &words("uris"), &words("suites"), &words("components"));
            }
        } else if name.ends_with(".list") {
            for line in one_line_entries(text, false).into_iter().filter(|line| line.enabled) {
                let parts: Vec<&str> = line.components.iter().map(String::as_str).collect();
                add(name, &[&line.uri], &[&line.suite], &parts);
            }
        }
    }
    found
}

fn duplicates_in(files: &[(String, String)]) -> Vec<String> {
    let mut seen: Vec<((String, String, String), String)> = Vec::new();
    let mut found = Vec::new();
    for (file, uri, suite, part) in source_entries(files) {
        let key = (uri.clone(), suite.clone(), part.clone());
        match seen.iter().find(|(known, _)| *known == key) {
            Some((_, first)) => {
                let place = if *first == file { file.clone() } else { format!("{first} and {file}") };
                found.push(format!("{} (in {place})", format!("{uri} {suite} {part}").trim()));
            }
            None => seen.push((key, file)),
        }
    }
    found
}

/// Sources that are listed twice, in words.
pub fn duplicate_sources() -> Vec<String> {
    let files: Vec<(String, String)> = source_files(true).into_iter().filter_map(|(path, name)| Some((name, std::fs::read_to_string(path).ok()?))).collect();
    duplicates_in(&files)
}

#[cfg(test)]
mod tests {
    use super::*;

    const UBUNTU: &str = "# Ubuntu's own\nTypes: deb\nURIs: https://mirrors.example.pt/ubuntu\nSuites: stonking stonking-updates stonking-backports\nComponents: main restricted universe\nSigned-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n\nTypes: deb\nURIs: http://security.ubuntu.com/ubuntu/\nSuites: stonking-security\nComponents: main restricted universe\nSigned-By: /usr/share/keyrings/ubuntu-archive-keyring.gpg\n";

    #[test]
    fn http_mirrors_that_only_answer_over_https() {
        let list = vec!["http://a.pt/ubuntu/".to_string(), "http://b.pt/ubuntu/".to_string(), "https://b.pt/ubuntu/".to_string(), "https://c.pt/ubuntu/".to_string()];
        let only_secure = |mirror: &str, _: &str| mirror.starts_with("https://");
        assert_eq!(working_address(&list[0], "stonking", &list, &only_secure), Some("https://a.pt/ubuntu/".to_string()));
        // (Its https address is a mirror of the list in its own right: not twice.)
        assert_eq!(working_address(&list[1], "stonking", &list, &only_secure), None);
        assert_eq!(working_address(&list[3], "stonking", &list, &only_secure), Some(list[3].clone()));
        assert_eq!(working_address(&list[0], "stonking", &list, &|_, _| true), Some(list[0].clone()));
        assert_eq!(working_address(&list[0], "stonking", &list, &|_, _| false), None);
        assert_eq!(working_address(&list[3], "stonking", &list, &|_, _| false), None);
    }

    #[test]
    fn ubuntus_own_sources() {
        let found = official_from(UBUNTU, "stonking");
        assert_eq!(found.mirror, "https://mirrors.example.pt/ubuntu/");
        assert_eq!(found.components, ["main", "restricted", "universe"]);
        assert_eq!(found.pockets, ["updates", "backports", "security"]);
        assert!(!found.source_code);
        let off = official_from(&UBUNTU.replace("stonking-security\n", "stonking-security\nEnabled: no\n").replace("Types: deb\nURIs: https", "Types: deb deb-src\nURIs: https"), "stonking");
        assert_eq!((off.pockets, off.source_code), (vec!["updates".to_string(), "backports".to_string()], true));
        assert_eq!(official_from("", "stonking").components, ["main"]);
    }

    #[test]
    fn other_sources() {
        let ppa = source_from("git-core.sources", "Types: deb\nURIs: https://ppa.launchpadcontent.net/git-core/ppa/ubuntu/\nSuites: stonking\nComponents: main\nSigned-By:\n -----BEGIN PGP PUBLIC KEY BLOCK-----\n .\n abc\n -----END PGP PUBLIC KEY BLOCK-----\n").unwrap();
        assert_eq!((ppa.name.as_str(), ppa.ppa.as_str(), ppa.enabled), ("git-core/ppa", "git-core/ppa", true));
        assert_eq!(ppa.detail, "https://ppa.launchpadcontent.net/git-core/ppa/ubuntu/ stonking · main");
        let list = source_from("claude.list", "# Anthropic\n# deb [arch=amd64 signed-by=/usr/share/keyrings/claude.asc] https://downloads.claude.ai/claude-desktop/apt/stable stable main\n").unwrap();
        assert_eq!((list.name.as_str(), list.enabled, list.ppa.as_str()), ("Anthropic", false, ""));
        assert_eq!(source_from("x.list", "# only a comment\n## deb http://x.org/a b c\n"), None);
        let lines = one_line_entries("deb http://a.org/x s main extra\ndeb-src http://a.org/x s main\n#deb [trusted=yes] http://b.org ./\ndebian is nice\n", true);
        assert_eq!(lines.len(), 3);
        assert_eq!((lines[0].components.len(), lines[2].enabled, lines[2].options.as_str(), lines[2].suite.as_str()), (2, false, "trusted=yes", "./"));
        assert_eq!(remotes_from("flathub\tFlathub\thttps://dl.flathub.org/repo/\t\nbeta\t\thttps://x.org/\tdisabled,filtered\n"), vec![
            Remote { name: "flathub".into(), title: "Flathub".into(), url: "https://dl.flathub.org/repo/".into(), enabled: true },
            Remote { name: "beta".into(), title: "beta".into(), url: "https://x.org/".into(), enabled: false },
        ]);
    }

    #[test]
    fn keys_of_sources() {
        let files = vec![
            ("sources.list".to_string(), "deb [arch=amd64 signed-by=/k/a.gpg,/k/b.gpg] http://a.org/x s main\n".to_string()),
            ("ppa.sources".to_string(), "Types: deb\nURIs: https://p.org/\nSuites: s\nSigned-By:\n -----BEGIN PGP PUBLIC KEY BLOCK-----\n .\n abc\n -----END PGP PUBLIC KEY BLOCK-----\n".to_string()),
            ("moz.sources".to_string(), "Types: deb\nURIs: https://m.org/\nSuites: s\nSigned-By: /etc/apt/keyrings/m.asc\n".to_string()),
        ];
        let found = signed_by(&files);
        assert_eq!(found[0].1, ["/k/a.gpg", "/k/b.gpg"]);
        assert_eq!(found[1].2, "-----BEGIN PGP PUBLIC KEY BLOCK-----\n\nabc\n-----END PGP PUBLIC KEY BLOCK-----");
        assert_eq!(found[2].1, ["/etc/apt/keyrings/m.asc"]);

        let now = 1_800_000_000.0;
        let fine = "pub:-:4096:1:AAAA:1500000000:::-:::scESC::::::23::0:\nfpr:::::::::FFFF:\nuid:-::::1500000000::HASH::Ubuntu Archive Key (2012) <ftp@ubuntu.com>::::::::::0:\nsub:-:4096:1:BBBB:1500000000::::::s::::::23:\n";
        assert_eq!(key_facts(fine, now), ("Ubuntu Archive Key (2012)".to_string(), 0.0, String::new()));
        let expiring = fine.replace("1500000000:::-", "1500000000:1810000000::-");
        assert_eq!(key_facts(&expiring, now), ("Ubuntu Archive Key (2012)".to_string(), 1_810_000_000.0, String::new()));
        let (_, when, problem) = key_facts(&fine.replace("1500000000:::-", "1500000000:1700000000::-"), now);
        assert!(when == 1_700_000_000.0 && problem.starts_with("Expired on "));
        assert_eq!(key_facts(&fine.replace("pub:-", "pub:r"), now).2, "Revoked by its owner");
        assert_eq!(key_facts("", now).2, "Not a signing key");
        assert_eq!(key_facts(&format!("{fine}{}", fine.replace("Ubuntu", "Other")), now).0, "Ubuntu Archive Key (2012) and 1 more");
        assert_eq!(unescaped("A\\x3aB"), "A:B");
    }

    #[test]
    fn twice_listed_sources_and_small_things() {
        let files = vec![
            ("a.list".to_string(), "deb http://a.org/x/ s main\ndeb http://a.org/x s main\n".to_string()),
            ("b.sources".to_string(), "Types: deb\nURIs: http://a.org/x\nSuites: s\nComponents: main other\n".to_string()),
        ];
        assert_eq!(duplicates_in(&files), ["http://a.org/x s main (in a.list)", "http://a.org/x s main (in a.list and b.sources)"]);
        assert_eq!((base64(b""), base64(b"f"), base64(b"fo"), base64(b"foo"), base64(b"foob")), (String::new(), "Zg==".into(), "Zm8=".into(), "Zm9v".into(), "Zm9vYg==".into()));
        assert_eq!(addresses("http://a.pt/ubuntu/\nhttps://m.pt/ubuntu\nftp://old/\n\nhttp://a.pt/ubuntu\n"), ["http://a.pt/ubuntu/", "https://m.pt/ubuntu/"]);
        // (Every list Ubuntu gives ends with the main server.)
        let list = |country: &str, hosts: &[&str]| (country.to_string(), hosts.iter().map(|host| format!("https://{host}/ubuntu/")).chain([DEFAULT_MIRROR.to_string()]).collect::<Vec<_>>());
        let lists = [
            list("Portugal", &["m.pt", "a.pt"]),
            list("Gibraltar", &["a.pt", "a.es", "a.fr", "x.de", "y.de"]), // no mirrors of its own: some of Europe's
            list("Spain", &["a.es", "b.es"]),
            list("Andorra", &["a.pt", "a.es", "a.fr", "x.de", "y.de"]),
            list("Nowhere", &[]),
            list("France", &["a.fr", "b.fr", "c.fr"]),
        ];
        let found = mirror_list("https://m.pt/ubuntu", &lists, 7);
        let shown: Vec<(&str, &str)> = found.iter().map(|mirror| (mirror.address.as_str(), mirror.country.as_str())).collect();
        // The main server and the one in use first (which learns its country), nearest countries first, seven at most.
        assert_eq!(
            shown,
            [
                ("http://archive.ubuntu.com/ubuntu/", ""),
                ("https://m.pt/ubuntu/", "Portugal"),
                ("https://a.pt/ubuntu/", "Portugal"),
                ("https://a.es/ubuntu/", "Spain"),
                ("https://b.es/ubuntu/", "Spain"),
                ("https://a.fr/ubuntu/", "France"),
                ("https://b.fr/ubuntu/", "France"),
            ]
        );
        assert_eq!(mirror_list(DEFAULT_MIRROR, &[], 50).len(), 1);
        // Where no country around has its own (they all get the same answer), there is nothing to go by.
        assert_eq!(mirror_list(DEFAULT_MIRROR, &[list("Tonga", &["a.nz", "a.au"]), list("Niue", &["a.nz", "a.au"])], 50).len(), 1);
    }

    #[test]
    fn countries_around() {
        let table = "# comment\nPT\t+3843-00908\tEurope/Lisbon\tPortugal (mainland)\nPT\t+3238-01654\tAtlantic/Madeira\tMadeira Islands\nES\t+4024-00341\tEurope/Madrid\tSpain (mainland)\nES,MA\t+3553-00519\tAfrica/Ceuta\tCeuta, Melilla\nMA\t+3339-00735\tAfrica/Casablanca\nFR,MC\t+4852+00220\tEurope/Paris\nGB,GG\t+513030-0000731\tEurope/London\nNZ\t-3652+17446\tPacific/Auckland\tmost of New Zealand\nUS\t+404251-0740023\tAmerica/New_York\tEastern (most areas)\n";
        assert_eq!(countries_near(table, "Europe/Lisbon", 6), ["PT", "ES", "MA", "FR", "MC", "GB"]);
        assert_eq!(countries_near(table, "Pacific/Auckland", 2), ["NZ", "US"]);
        assert_eq!(countries_near(table, "Etc/UTC", 5), Vec::<String>::new());
        let (north, east) = place("+404251-0740023").unwrap();
        assert!((north.to_degrees() - 40.714).abs() < 0.01 && (east.to_degrees() + 74.006).abs() < 0.01);
        assert_eq!((place("+3843"), place("x")), (None, None));
        let names = "#code\tname\nPT\tPortugal\nGB\tBritain (UK)\n";
        assert_eq!((country_name(names, "PT"), country_name(names, "GB"), country_name(names, "ZZ")), ("Portugal".to_string(), "Britain (UK)".to_string(), "ZZ".to_string()));
        // Speed: what arrived after the warm-up, over the time that took.
        let at = |ms: u64, bytes: usize| (Duration::from_millis(ms), bytes);
        assert_eq!(speed_of(&[at(0, 100), at(400, 1_000), at(900, 3_000), at(1400, 6_000)]), Some(5_000.0));
        assert_eq!(speed_of(&[at(0, 100), at(300, 1_000), at(500, 2_000), at(1300, 10_000)]), Some(9_000.0));
        // Over before the warm-up was (a small file, a very fast line): all of it counts.
        assert_eq!(speed_of(&[at(0, 100), at(200, 4_000)]), Some(20_000.0));
        // Nothing came, or nothing came after the warm-up.
        assert_eq!((speed_of(&[]), speed_of(&[at(0, 100)]), speed_of(&[at(100, 500), at(2000, 500)])), (None, None, None));
        // Far slower than the middle one (30 here), or no speed at all: measured once more.
        let speeds = [(0, Some(30e6)), (2, Some(5e6)), (3, Some(40e6)), (5, None), (6, Some(6.1e6)), (8, Some(55e6)), (9, Some(0.2e6))];
        assert_eq!(odd_ones(&speeds), [2, 5, 9]);
        assert_eq!((odd_ones(&[]), odd_ones(&[(1, None)]), odd_ones(&[(4, Some(1e6))])), (vec![], vec![], vec![]));
        // Fastest first, the broken ones last, ties as they were.
        assert_eq!(fastest_first(&[Some(3.0), None, Some(9.0), Some(3.0), Some(0.0)]), [2, 0, 3, 1, 4]);
        assert_eq!((host("https://ppa.launchpadcontent.net/a/b"), host("file:/x")), ("ppa.launchpadcontent.net", "file:/x"));
    }
}
