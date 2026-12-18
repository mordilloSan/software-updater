//! Update history: apt's log (/var/log/apt/history.log and its rotated .gz copies), plus what
//! Flatpak recorded in the system journal (the same records `flatpak history` shows).

use std::io::Read;
use std::path::PathBuf;

use crate::dates::Moment;

pub const AUTOMATIC: &str = "Automatic updates";
pub const BUTTON: &str = "Update button";
pub const TERMINAL: &str = "You, in a terminal";
/// Kernel removal and maintenance, run by the helper.
pub const TOOLS: &str = "This app's tools";
/// The app's Install button, its update button or the flatpak command.
pub const YOU_FLATPAK: &str = "You, with Flatpak";

/// Marks Flatpak's history records in the journal.
const FLATPAK_JOURNAL_ID: &str = "c7b39b1e006b464599465e105b361485";
/// This app's daily Flatpak updates.
const FLATPAK_AUTO_UNIT: &str = "flatpak-update.service";

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Change {
    pub name: String,
    pub old: String,
    pub new: String,
    /// Flatpak only: a runtime or add-on, not an app.
    pub runtime: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Run {
    pub when: Moment,
    /// AUTOMATIC, BUTTON, TERMINAL, TOOLS or YOU_FLATPAK.
    pub who: &'static str,
    pub command: String,
    pub upgraded: Vec<Change>,
    /// (old is empty)
    pub installed: Vec<Change>,
    /// (new is empty)
    pub removed: Vec<Change>,
    /// apt logged "Requested-By" (a person started it, not a timer).
    pub requested: bool,
    pub flatpak: bool,
}

enum Kind {
    Upgrade,
    Install,
    Remove,
}

/// "libc6:amd64 (2.44-1, 2.44-2), hello:amd64 (2.12)" -> the changes it lists.
fn items(text: &str, kind: Kind) -> Vec<Change> {
    let mut found = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find(" (") {
        let Some(close) = rest[open..].find(')') else { break };
        // The name is the last word before the bracket, without its ":architecture".
        let word = rest[..open].rsplit(|c: char| c.is_whitespace() || c == ',').next().unwrap_or_default();
        let name = match word.rsplit_once(':') {
            Some((name, arch)) if !name.is_empty() && !arch.is_empty() && arch.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()) => name,
            _ => word,
        };
        let mut versions = rest[open + 2..open + close].split(',').map(str::trim);
        let (first, second) = (versions.next().unwrap_or_default().to_string(), versions.next().unwrap_or_default().to_string());
        if !name.is_empty() {
            let name = name.to_string();
            found.push(match kind {
                Kind::Upgrade => Change { name, old: first, new: second, runtime: false },
                Kind::Install => Change { name, old: String::new(), new: first, runtime: false },
                Kind::Remove => Change { name, old: first, new: String::new(), runtime: false },
            });
        }
        rest = &rest[open + close + 1..];
    }
    found
}

fn who(command: &str, requested_by: bool) -> &'static str {
    // PackageKit = this app (live installs also carry "Requested-By").
    if command.starts_with("packagekit") {
        BUTTON
    } else if command.contains("Updates-App::Tools") {
        TOOLS
    } else if requested_by {
        TERMINAL
    } else if command.contains("unattended-upgrade") {
        AUTOMATIC
    } else {
        TERMINAL
    }
}

/// The runs in one log file's text, in its order.
pub fn parse(text: &str) -> Vec<Run> {
    let mut runs = Vec::new();
    let mut block: Vec<(&str, &str)> = Vec::new();
    let mut finish = |block: &mut Vec<(&str, &str)>| {
        let field = |name: &str| block.iter().rev().find(|(key, _)| *key == name).map(|(_, value)| *value);
        if let Some(when) = field("Start-Date").and_then(Moment::parse) {
            let command = field("Commandline").unwrap_or_default();
            let requested = field("Requested-By").is_some();
            let gone = format!("{}, {}", field("Remove").unwrap_or_default(), field("Purge").unwrap_or_default());
            let run = Run {
                when,
                who: who(command, requested),
                command: command.to_string(),
                upgraded: items(field("Upgrade").unwrap_or_default(), Kind::Upgrade),
                installed: items(field("Install").unwrap_or_default(), Kind::Install),
                removed: items(&gone, Kind::Remove),
                requested,
                flatpak: false,
            };
            if !(run.upgraded.is_empty() && run.installed.is_empty() && run.removed.is_empty()) {
                runs.push(run);
            }
        }
        block.clear();
    };
    for line in text.lines() {
        if line.trim().is_empty() {
            finish(&mut block);
        } else if let Some((key, value)) = line.split_once(": ") {
            block.push((key.trim(), value));
        }
    }
    finish(&mut block);
    runs
}

fn log_dir() -> PathBuf {
    PathBuf::from(std::env::var("UPDATES_APT_LOG_DIR").unwrap_or_else(|_| "/var/log/apt".into()))
}

fn read_log(path: &std::path::Path) -> Option<String> {
    let mut bytes = Vec::new();
    let file = std::fs::File::open(path).ok()?;
    if path.extension().is_some_and(|ending| ending == "gz") {
        flate2::read::MultiGzDecoder::new(file).read_to_end(&mut bytes).ok()?;
    } else {
        std::io::BufReader::new(file).read_to_end(&mut bytes).ok()?;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The most recent runs, newest first.
pub fn load(limit: usize) -> Vec<Run> {
    let mut files: Vec<(std::time::SystemTime, PathBuf)> = std::fs::read_dir(log_dir())
        .into_iter()
        .flatten()
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with("history.log"))
        .filter_map(|entry| Some((entry.metadata().ok()?.modified().ok()?, entry.path())))
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let mut runs = Vec::new();
    for (_, path) in files {
        if let Some(text) = read_log(&path) {
            runs.extend(parse(&text));
        }
        if runs.len() >= limit {
            break;
        }
    }
    runs.sort_by_key(|run| run.when);
    let mut runs = merge_batches(runs);
    runs.extend(flatpak_runs(&flatpak_records()));
    runs.sort_by_key(|run| run.when);
    runs.reverse();
    runs.truncate(limit);
    runs
}

fn flatpak_records() -> Vec<String> {
    // (for tests: a file of journal lines)
    if let Ok(path) = std::env::var("UPDATES_FLATPAK_JOURNAL") {
        return std::fs::read_to_string(path).unwrap_or_default().lines().map(str::to_string).collect();
    }
    let id = format!("MESSAGE_ID={FLATPAK_JOURNAL_ID}");
    let fields = "--output-fields=OPERATION,REF,COMMIT,OLD_COMMIT,_SYSTEMD_UNIT";
    crate::run::text(&["journalctl", &id, "-o", "json", "--no-pager", "--since=-180 days", fields], 30).lines().map(str::to_string).collect()
}

/// Flatpak installs, updates and removals, oldest first; changes minutes apart are one run.
/// Flatpak records build ids ("commits"), not version numbers.
fn flatpak_runs(records: &[String]) -> Vec<Run> {
    let mut runs: Vec<Run> = Vec::new();
    for line in records {
        let Ok(record) = serde_json::from_str::<serde_json::Value>(line) else { continue };
        let word = |key: &str| record[key].as_str().unwrap_or_default().to_string();
        let Some(when) = word("__REALTIME_TIMESTAMP").parse::<i64>().ok().and_then(Moment::from_instant) else { continue };
        let (operation, name) = (word("OPERATION"), word("REF"));
        let parts: Vec<&str> = name.split('/').collect();
        if !matches!(operation.as_str(), "deploy install" | "deploy update" | "uninstall") || parts.len() < 4 || !matches!(parts[0], "app" | "runtime") {
            continue;
        }
        let who = if word("_SYSTEMD_UNIT") == FLATPAK_AUTO_UNIT { AUTOMATIC } else { YOU_FLATPAK };
        let short = |commit: String| commit.chars().take(12).collect::<String>();
        let (old, new) = (short(word("OLD_COMMIT")), short(word("COMMIT")));
        let joins = runs.last().is_some_and(|run| run.who == who && when.since(run.when) < 600.0);
        if !joins {
            runs.push(Run { when, who, command: "flatpak".into(), upgraded: vec![], installed: vec![], removed: vec![], requested: false, flatpak: true });
        }
        let run = runs.last_mut().expect("a run was just made");
        let (name, runtime) = (parts[1].to_string(), parts[0] == "runtime");
        match operation.as_str() {
            "deploy update" => run.upgraded.push(Change { name, old, new, runtime }),
            "deploy install" => run.installed.push(Change { name, old: String::new(), new, runtime }),
            _ => run.removed.push(Change { name, old: if old.is_empty() { new } else { old }, new: String::new(), runtime }),
        }
    }
    runs
}

/// unattended-upgrades installs in several batches a few seconds apart: show them as one run.
fn merge_batches(runs: Vec<Run>) -> Vec<Run> {
    let mut merged: Vec<Run> = Vec::new();
    for mut run in runs {
        match merged.last_mut() {
            Some(last) if last.who == AUTOMATIC && run.who == AUTOMATIC && run.when.since(last.when) < 600.0 => {
                last.upgraded.append(&mut run.upgraded);
                last.installed.append(&mut run.installed);
                last.removed.append(&mut run.removed);
            }
            _ => merged.push(run),
        }
    }
    merged
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "\nStart-Date: 2026-12-14  06:01:02\nCommandline: /usr/bin/unattended-upgrade\nUpgrade: libc6:amd64 (2.44-1, 2.44-2), firefox:amd64 (162.0~build1, 162.0.1~build1)\nEnd-Date: 2026-12-14  06:01:40\n\nStart-Date: 2026-12-14  06:02:10\nCommandline: /usr/bin/unattended-upgrade\nInstall: linux-image-7.3.0-16-generic:amd64 (7.3.0-16.16, automatic)\nEnd-Date: 2026-12-14  06:03:00\n\nStart-Date: 2026-12-14  14:53:34\nCommandline: packagekit role='install-files'\nRequested-By: someone (1000)\nInstall: sm-test-hello:amd64 (1.0-1)\nEnd-Date: 2026-12-14  14:53:34\n\nStart-Date: 2026-12-14  15:00:00\nCommandline: apt-get -o Updates-App::Tools=1 -y purge linux-image-7.3.0-9-generic\nPurge: linux-image-7.3.0-9-generic:amd64 (7.3.0-9.9)\nRemove: old-thing:amd64 (1.0)\nEnd-Date: 2026-12-14  15:00:20\n\nStart-Date: 2026-12-14  16:00:00\nCommandline: apt install hello\nRequested-By: someone (1000)\nEnd-Date: 2026-12-14  16:00:01\n";

    #[test]
    fn reads_apts_log() {
        let runs = parse(LOG);
        assert_eq!(runs.len(), 4); // (the last one changed nothing)
        assert_eq!((runs[0].who, runs[0].requested, runs[0].when.iso().as_str()), (AUTOMATIC, false, "2026-12-14T06:01:02"));
        assert_eq!(runs[0].upgraded[1], Change { name: "firefox".into(), old: "162.0~build1".into(), new: "162.0.1~build1".into(), runtime: false });
        assert_eq!(runs[1].installed[0], Change { name: "linux-image-7.3.0-16-generic".into(), old: String::new(), new: "7.3.0-16.16".into(), runtime: false });
        assert_eq!((runs[2].who, runs[2].requested), (BUTTON, true));
        assert_eq!(runs[3].who, TOOLS);
        let gone: Vec<&str> = runs[3].removed.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(gone, ["old-thing", "linux-image-7.3.0-9-generic"]);
        assert_eq!(runs[3].removed[1].old, "7.3.0-9.9");
        assert_eq!(who("apt upgrade", true), TERMINAL);
        assert_eq!(who("apt upgrade", false), TERMINAL);
    }

    #[test]
    fn batches_of_one_automatic_run_are_one() {
        let merged = merge_batches(parse(LOG));
        assert_eq!(merged.len(), 3);
        assert_eq!((merged[0].upgraded.len(), merged[0].installed.len()), (2, 1));
    }

    #[test]
    fn reads_flatpaks_records() {
        let line = |micros: i64, operation: &str, name: &str, unit: &str| {
            format!(r#"{{"__REALTIME_TIMESTAMP":"{micros}","OPERATION":"{operation}","REF":"{name}","COMMIT":"abcdef0123456789","OLD_COMMIT":"0123456789abcdef","_SYSTEMD_UNIT":"{unit}"}}"#)
        };
        let start = 1_797_000_000_000_000;
        let records = vec![
            line(start, "deploy update", "app/org.gnome.Boxes/x86_64/stable", "flatpak-update.service"),
            line(start + 5_000_000, "deploy update", "runtime/org.gnome.Platform/x86_64/51", "flatpak-update.service"),
            line(start + 3_600_000_000, "deploy install", "app/org.mozilla.Thunderbird/x86_64/stable", "session.scope"),
            line(start + 3_601_000_000, "uninstall", "app/org.example.Old/x86_64/stable", "session.scope"),
            line(start + 3_602_000_000, "pull", "app/org.example.Other/x86_64/stable", "session.scope"),
            "not json".to_string(),
        ];
        let runs = flatpak_runs(&records);
        assert_eq!(runs.len(), 2);
        assert_eq!((runs[0].who, runs[0].flatpak, runs[0].upgraded.len()), (AUTOMATIC, true, 2));
        assert_eq!(runs[0].upgraded[0], Change { name: "org.gnome.Boxes".into(), old: "0123456789ab".into(), new: "abcdef012345".into(), runtime: false });
        assert!(runs[0].upgraded[1].runtime);
        assert_eq!((runs[1].who, runs[1].installed.len(), runs[1].removed.len()), (YOU_FLATPAK, 1, 1));
        assert_eq!(runs[1].removed[0].old, "0123456789ab");
    }
}
